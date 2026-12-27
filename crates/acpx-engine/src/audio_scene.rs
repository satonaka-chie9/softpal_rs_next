//! Playback bridge between the scene's sound channels and the audio backend.
//!
//! The ADV interpreter records what should be sounding (`scene.bgm`,
//! `scene.amb`, the `scene.se` / `scene.voc` / `scene.bgv` track banks in
//! `crates/acpx-engine/src/scene.rs`) but the native engine plays it through
//! its own mixer, so the portable port needs this adapter: every frame it
//! compares the wanted channel with the sound already started and starts or
//! stops the backend to match.
//!
//! Effects, voices and backing vocals use one backend slot per native track
//! (`SND_SE_MAX` / `SND_VOC_MAX` / `SND_BGV_MAX`), so they mix instead of
//! replacing each other.
//!
//! Volume and position follow `global.c`:
//!
//! * `volume_fade(track, volume0, volume1, time)` ramps the track's fade gain
//!   from `volume0` to `volume1` over `time` ms; a play call starts it at 0 and
//!   ramps to 100, a stop call ramps the current gain to 0 (`volume1 < 0`) and
//!   then frees the slot. `time == 0` jumps straight to the end value.
//! * The fade endpoints are premultiplied by the sound sheet's `音量` for
//!   BGM/ambient/SE, so the static part of the amplitude is
//!   `sheet_volume * script_volume` and the fade is a 0..1 multiplier on top.
//! * `snd_setpos(track, begin_time)` starts playback `begin_time` ms into the
//!   file.

use std::collections::HashMap;

use crate::audio::{AudioChannel, AudioEngine, SoundId};
use crate::config_screen::CHAR_MAX;
use crate::scene::Channel;
use crate::vm::VM;

/// Assets `proc_bgm*`, `proc_amb*` and `proc_se*` name live in `snd.bin`.
const SND_ARCHIVE: &str = "snd.bin";
/// `proc_voc*` and `proc_bgv*` name their files through `voc_dat[]`, which
/// points into `voc.bin`.
const VOC_ARCHIVE: &str = "voc.bin";

/// What one backend slot is currently playing. `sequence` distinguishes two
/// plays of the same file (a repeated click must sound twice).
#[derive(Debug, Clone, PartialEq, Eq)]
struct TrackKey {
    sequence: u64,
    file: String,
    looped: bool,
}

/// One `volume_fade` ramp of `global.c`, driven one frame at a time.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Fade {
    from: f32,
    to: f32,
    elapsed_ms: f32,
    duration_ms: f32,
    /// `volume1 < 0` of `volume_fade`: free the slot when the ramp ends.
    dispose: bool,
}

impl Fade {
    fn new(from: f32, to: f32, duration_ms: u32, dispose: bool) -> Self {
        Self {
            from,
            to,
            elapsed_ms: 0.0,
            duration_ms: duration_ms as f32,
            dispose,
        }
    }

    fn value(&self) -> f32 {
        if self.duration_ms <= 0.0 {
            return self.to;
        }
        let t = (self.elapsed_ms / self.duration_ms).clamp(0.0, 1.0);
        self.from + (self.to - self.from) * t
    }

    fn done(&self) -> bool {
        self.elapsed_ms >= self.duration_ms
    }

    fn advance(&mut self, dt_ms: f32) {
        if self.duration_ms > 0.0 {
            self.elapsed_ms = (self.elapsed_ms + dt_ms.max(0.0)).min(self.duration_ms);
        }
    }
}

/// A sound started on one backend slot, with its fade and static amplitude.
struct Playing {
    key: TrackKey,
    /// `sheet_volume * script_volume` (and the character volume for voices).
    base: f32,
    fade: Fade,
    /// Live ramp of a `proc_*_vol` volume change
    /// (`user_volume_fade(track, user_volume[track], volume, fade_time)`).
    /// The value IS the amplitude; `None` means `base * fade.value()`.
    volume_ramp: Option<Fade>,
    /// Last volume pushed to the backend, so unchanged frames cost nothing.
    applied: Option<f32>,
    /// The fade-in completion line was already printed.
    announced: bool,
}

impl Playing {
    fn user_amplitude(&self) -> f32 {
        self.volume_ramp
            .as_ref()
            .map(Fade::value)
            .unwrap_or(self.base)
    }

    fn amplitude(&self) -> f32 {
        // `user_volume_fade` (the script volume) and `volume_fade` (the
        // play/stop envelope) are separate native multipliers. In particular,
        // changing the script volume must not cancel an active fade-in/out.
        self.user_amplitude() * self.fade.value()
    }
}

/// Audio state the engine keeps between frames.
pub struct SceneAudio {
    /// Decoded sounds by `(archive, asset stem, looped)`, so replaying a track
    /// does not decode it again.
    cache: HashMap<(String, String, bool), SoundId>,
    /// BGM and ambient banks are single-track in the native engine.
    bgm: Option<Playing>,
    amb: Option<Playing>,
    /// One playback per track of the mixing banks.
    se: Vec<Option<Playing>>,
    voc: Vec<Option<Playing>>,
    bgv: Vec<Option<Playing>>,
    /// Per-character voice gain (`system->snd_voice[group].volume`).
    voice_gain: [f32; CHAR_MAX],
    /// Per-character voice enable (`system->snd_voice[group].enable`).
    voice_enabled: [bool; CHAR_MAX],
}

impl Default for SceneAudio {
    fn default() -> Self {
        Self {
            cache: HashMap::new(),
            bgm: None,
            amb: None,
            se: Vec::new(),
            voc: Vec::new(),
            bgv: Vec::new(),
            voice_gain: [1.0; CHAR_MAX],
            voice_enabled: [true; CHAR_MAX],
        }
    }
}

impl SceneAudio {
    /// Copy the CONFIG screen's per-character voice volume and mute latches.
    /// `gains` are the `system->snd_voice[group].volume` percentages.
    pub fn set_voice_mix(&mut self, enabled: [bool; CHAR_MAX], gains: [f32; CHAR_MAX]) {
        self.voice_enabled = enabled;
        self.voice_gain = gains;
    }

    /// True while any slot is still ramping a `volume_fade`.
    pub fn fading(&self) -> bool {
        let single = [self.bgm.as_ref(), self.amb.as_ref()];
        single
            .into_iter()
            .flatten()
            .chain(self.se.iter().flatten())
            .chain(self.voc.iter().flatten())
            .chain(self.bgv.iter().flatten())
            .any(|playing| !playing.fade.done() || playing.volume_ramp.is_some())
    }

    /// Stop everything (the host is closing or the title took over).
    pub fn stop_all(&mut self, audio: &mut AudioEngine) {
        for channel in [
            AudioChannel::Bgm,
            AudioChannel::Ambient,
            AudioChannel::Se,
            AudioChannel::Voice,
            AudioChannel::Bgv,
        ] {
            if let Err(err) = audio.stop(channel) {
                log::warn!("audio: cannot stop {channel:?}: {err:#}");
            }
        }
        self.bgm = None;
        self.amb = None;
        self.se.clear();
        self.voc.clear();
        self.bgv.clear();
    }

    /// Mirror the scene's channels onto the backend and advance their fades by
    /// `dt_ms`. `vm` reads the members of `snd.bin` and `voc.bin`.
    #[allow(clippy::too_many_arguments)]
    pub fn sync(
        &mut self,
        audio: &mut AudioEngine,
        vm: &mut VM,
        dt_ms: f32,
        bgm: &Channel,
        amb: &Channel,
        se: &[Channel],
        voc: &[Channel],
        bgv: &[Channel],
    ) {
        self.sync_bank(audio, vm, AudioChannel::Bgm, bgm, dt_ms);
        self.sync_bank(audio, vm, AudioChannel::Ambient, amb, dt_ms);
        self.sync_tracks(audio, vm, AudioChannel::Se, SND_ARCHIVE, se, dt_ms);
        self.sync_tracks(audio, vm, AudioChannel::Voice, VOC_ARCHIVE, voc, dt_ms);
        self.sync_tracks(audio, vm, AudioChannel::Bgv, VOC_ARCHIVE, bgv, dt_ms);
    }

    fn sync_bank(
        &mut self,
        audio: &mut AudioEngine,
        vm: &mut VM,
        channel: AudioChannel,
        bank: &Channel,
        dt_ms: f32,
    ) {
        let current = if channel == AudioChannel::Bgm {
            &mut self.bgm
        } else {
            &mut self.amb
        };
        match bank.file.as_deref().filter(|_| bank.playing) {
            Some(file) => {
                let same = current
                    .as_ref()
                    .map(|playing| playing.key.file == file && !playing.fade.dispose)
                    .unwrap_or(false);
                if !same {
                    // `play_bgm_file` replaces the outgoing stream.
                    if current.is_some() {
                        if let Err(err) = audio.stop(channel) {
                            log::warn!("audio: cannot stop {channel:?}: {err:#}");
                        }
                        *current = None;
                    }
                    let Some(id) =
                        cached_sound(audio, vm, &mut self.cache, SND_ARCHIVE, file, bank.looped)
                    else {
                        return;
                    };
                    let base = effective_volume(bank.volume, bank.db_volume);
                    let fade = Fade::new(0.0, 1.0, bank.fade_ms, false);
                    let volume = base * fade.value();
                    let begin = bank.begin_ms.max(0) as u32;
                    match audio.play_slot_at(id, channel, 0, volume, begin) {
                        Ok(()) => log_start(channel, None, file, base, bank.fade_ms, begin),
                        Err(err) => {
                            log::warn!("audio: cannot play {file}: {err:#}");
                            return;
                        }
                    }
                    *current = Some(Playing {
                        key: TrackKey {
                            sequence: bank.play_sequence,
                            file: file.to_string(),
                            looped: bank.looped,
                        },
                        base,
                        fade,
                        volume_ramp: None,
                        applied: Some(volume),
                        announced: bank.fade_ms == 0,
                    });
                } else if let Some(playing) = current.as_mut() {
                    // A play call with the same file keeps the running stream,
                    // like the native `play_bgm_file` early return, but the
                    // script volume may have changed (`proc_bgm_vol`).
                    let target = effective_volume(bank.volume, bank.db_volume);
                    if bank.volume_fade_ms > 0 && (target - playing.base).abs() > f32::EPSILON {
                        log::info!(
                            "audio: {channel:?} {} fading to {:.0}% over {}ms from {:.0}%",
                            playing.key.file,
                            target * 100.0,
                            bank.volume_fade_ms,
                            playing.amplitude() * 100.0
                        );
                        playing.volume_ramp = Some(Fade::new(
                            playing.user_amplitude(),
                            target,
                            bank.volume_fade_ms,
                            false,
                        ));
                        playing.announced = false;
                    } else if bank.volume_fade_ms == 0 {
                        // A zero-time `user_volume_fade` cancels any older
                        // ramp and applies the requested volume immediately.
                        playing.volume_ramp = None;
                    }
                    playing.base = target;
                }
            }
            None => {
                let Some(playing) = current.as_mut() else {
                    return;
                };
                if !playing.fade.dispose {
                    if bank.stop_fade_ms == 0 {
                        if let Err(err) = audio.stop(channel) {
                            log::warn!("audio: cannot stop {channel:?}: {err:#}");
                        }
                        log::info!("audio: {channel:?} {} stopped", playing.key.file);
                        *current = None;
                        return;
                    }
                    log::info!(
                        "audio: {channel:?} {} fading out over {}ms from {:.0}%",
                        playing.key.file,
                        bank.stop_fade_ms,
                        playing.amplitude() * 100.0
                    );
                    playing.fade = Fade::new(
                        playing.fade.value(),
                        0.0,
                        bank.stop_fade_ms,
                        true,
                    );
                    playing.announced = false;
                }
            }
        }

        if let Some(playing) = current.as_mut() {
            if !tick(audio, channel, 0, None, playing, dt_ms) {
                *current = None;
            }
        }
    }

    /// Mirror one multi-track bank (effects, voice, backing vocals). Each
    /// native track owns its own backend slot, so the tracks mix.
    fn sync_tracks(
        &mut self,
        audio: &mut AudioEngine,
        vm: &mut VM,
        channel: AudioChannel,
        archive: &str,
        tracks: &[Channel],
        dt_ms: f32,
    ) {
        // Copy the character mix so the mutable borrow of the track bank below
        // does not overlap with it.
        let voice_gain = self.voice_gain;
        let voice_enabled = self.voice_enabled;
        let previous = match channel {
            AudioChannel::Se => &mut self.se,
            AudioChannel::Voice => &mut self.voc,
            _ => &mut self.bgv,
        };
        // Tracks the script dropped are stopped as well.
        if previous.len() > tracks.len() {
            for slot in tracks.len()..previous.len() {
                if previous[slot].take().is_some() {
                    if let Err(err) = audio.stop_slot(channel, slot as u32) {
                        log::warn!("audio: cannot stop {channel:?} track {slot}: {err:#}");
                    }
                }
            }
        }
        previous.resize_with(tracks.len(), || None);

        for (slot, track) in tracks.iter().enumerate() {
            let wanted = track_wanted(track);
            let base = track_volume(channel, track, &voice_gain, &voice_enabled);
            let current = &mut previous[slot];
            match wanted {
                Some(key) => {
                    let same = current
                        .as_ref()
                        .map(|playing| playing.key == key && !playing.fade.dispose)
                        .unwrap_or(false);
                    if !same {
                        if current.take().is_some() {
                            if let Err(err) = audio.stop_slot(channel, slot as u32) {
                                log::warn!(
                                    "audio: cannot stop {channel:?} track {slot}: {err:#}"
                                );
                            }
                        }
                        let fade = Fade::new(0.0, 1.0, track.fade_ms, false);
                        let volume = base * fade.value();
                        let begin = track.begin_ms.max(0) as u32;
                        let Some(id) =
                            cached_sound(audio, vm, &mut self.cache, archive, &key.file, key.looped)
                        else {
                            continue;
                        };
                        match audio.play_slot_at(id, channel, slot as u32, volume, begin) {
                            Ok(()) => log_start(
                                channel,
                                Some(slot + 1),
                                &key.file,
                                base,
                                track.fade_ms,
                                begin,
                            ),
                            Err(err) => {
                                log::warn!("audio: cannot play {}: {err:#}", key.file);
                                continue;
                            }
                        }
                        *current = Some(Playing {
                            base,
                            fade,
                            volume_ramp: None,
                            applied: Some(volume),
                            announced: track.fade_ms == 0,
                            key,
                        });
                    } else if let Some(playing) = current.as_mut() {
                        // `user_volume_fade` / the character volume can change
                        // while the sound keeps running. A `proc_*_vol` fade
                        // ramps to the new amplitude; the CONFIG gains jump.
                        if track.volume_fade_ms > 0 && (base - playing.base).abs() > f32::EPSILON {
                            log::info!(
                                "audio: {channel:?} track {} {} fading to {:.0}% over {}ms from {:.0}%",
                                slot + 1,
                                playing.key.file,
                                base * 100.0,
                                track.volume_fade_ms,
                                playing.amplitude() * 100.0
                            );
                            playing.volume_ramp = Some(Fade::new(
                                playing.user_amplitude(),
                                base,
                                track.volume_fade_ms,
                                false,
                            ));
                            playing.announced = false;
                        } else if track.volume_fade_ms == 0 {
                            playing.volume_ramp = None;
                        }
                        playing.base = base;
                    }
                }
                None => {
                    let Some(playing) = current.as_mut() else {
                        continue;
                    };
                    if !playing.fade.dispose {
                        if track.stop_fade_ms == 0 {
                            if let Err(err) = audio.stop_slot(channel, slot as u32) {
                                log::warn!("audio: cannot stop {channel:?} track {slot}: {err:#}");
                            }
                            log::info!(
                                "audio: {channel:?} track {} {} stopped",
                                slot + 1,
                                playing.key.file
                            );
                            *current = None;
                            continue;
                        }
                        log::info!(
                            "audio: {channel:?} track {} {} fading out over {}ms from {:.0}%",
                            slot + 1,
                            playing.key.file,
                            track.stop_fade_ms,
                            playing.amplitude() * 100.0
                        );
                        playing.fade =
                            Fade::new(playing.fade.value(), 0.0, track.stop_fade_ms, true);
                        playing.announced = false;
                    }
                }
            }

            if let Some(playing) = current.as_mut() {
                if !tick(audio, channel, slot as u32, Some(slot + 1), playing, dt_ms) {
                    *current = None;
                }
            }
        }
    }
}

/// Advance one slot's fade and push the resulting `snd_setvol`. Returns `false`
/// when the slot was disposed and must be forgotten.
fn tick(
    audio: &mut AudioEngine,
    channel: AudioChannel,
    slot: u32,
    track: Option<usize>,
    playing: &mut Playing,
    dt_ms: f32,
) -> bool {
    if let Some(ramp) = playing.volume_ramp.as_mut() {
        ramp.advance(dt_ms);
        if ramp.done() {
            playing.volume_ramp = None;
        }
    }
    if !playing.fade.done() {
        playing.fade.advance(dt_ms);
        log::trace!(
            "audio fade {channel:?}{} {} {:.0}% ({:.0}/{:.0}ms, dt={dt_ms:.1})",
            track_suffix(track),
            playing.key.file,
            playing.amplitude() * 100.0,
            playing.fade.elapsed_ms,
            playing.fade.duration_ms
        );
    }
    let volume = playing.amplitude();
    if playing.applied != Some(volume) {
        if let Err(err) = audio.set_slot_volume(channel, slot, volume) {
            log::warn!("audio: cannot set {channel:?} volume: {err:#}");
        }
        playing.applied = Some(volume);
    }
    if !playing.fade.done() {
        return true;
    }
    if playing.fade.dispose {
        if let Err(err) = audio.stop_slot(channel, slot) {
            log::warn!("audio: cannot stop {channel:?}: {err:#}");
        }
        log::info!(
            "audio: {channel:?}{} {} stopped after {}ms",
            track_suffix(track),
            playing.key.file,
            playing.fade.duration_ms
        );
        return false;
    }
    if !playing.announced {
        log::info!(
            "audio: {channel:?}{} {} fade-in complete at {:.0}% after {}ms",
            track_suffix(track),
            playing.key.file,
            volume * 100.0,
            playing.fade.duration_ms
        );
        playing.announced = true;
    }
    true
}

/// ` track N` for the mixing banks, empty for the single-track ones.
fn track_suffix(track: Option<usize>) -> String {
    track
        .map(|track| format!(" track {track}"))
        .unwrap_or_default()
}

fn log_start(
    channel: AudioChannel,
    track: Option<usize>,
    file: &str,
    base: f32,
    fade_ms: u32,
    begin_ms: u32,
) {
    let track = track
        .map(|track| format!(" track {track}"))
        .unwrap_or_default();
    log::info!(
        "audio: {channel:?}{track} {file} at {:.0}% fade={fade_ms}ms begin={begin_ms}ms",
        base * 100.0
    );
}

/// The sound a track wants, or `None` when it is idle or unresolved.
fn track_wanted(track: &Channel) -> Option<TrackKey> {
    if !track.playing || track.id <= 0 {
        return None;
    }
    Some(TrackKey {
        sequence: track.play_sequence,
        file: track.file.clone()?,
        looped: track.looped,
    })
}

/// Static part of the amplitude: script volume scaled by the sheet volume and,
/// for voice and backing vocals, by the character's own volume. `None` means
/// the character's voice is switched off in the CONFIG screen.
fn track_volume(
    channel: AudioChannel,
    track: &Channel,
    voice_gain: &[f32; CHAR_MAX],
    voice_enabled: &[bool; CHAR_MAX],
) -> f32 {
    if matches!(channel, AudioChannel::Voice | AudioChannel::Bgv) {
        return match voice_multiplier(track, voice_gain, voice_enabled) {
            Some(character) => track.volume as f32 / 100.0 * character,
            None => 0.0,
        };
    }
    effective_volume(track.volume, track.db_volume)
}

fn voice_multiplier(
    track: &Channel,
    voice_gain: &[f32; CHAR_MAX],
    voice_enabled: &[bool; CHAR_MAX],
) -> Option<f32> {
    let group = track.voice_group.unwrap_or(0) as usize;
    if group < CHAR_MAX && !voice_enabled[group] {
        return None;
    }
    Some(voice_gain.get(group).copied().unwrap_or(1.0).clamp(0.0, 1.0))
}

/// `volume_fade` of `global.c`: the script volume scaled by the sheet's base
/// volume, where a base of `0` means 100.
fn effective_volume(volume: u8, db_volume: u8) -> f32 {
    let base = if db_volume == 0 { 100 } else { db_volume as u32 };
    (volume as u32 * base / 100) as f32 / 100.0
}

#[cfg(test)]
mod tests {
    use super::{effective_volume, Fade, Playing, TrackKey};

    #[test]
    fn the_sheet_volume_scales_the_script_volume() {
        assert!((effective_volume(100, 70) - 0.7).abs() < 1e-6);
        assert!((effective_volume(50, 70) - 0.35).abs() < 1e-6);
        assert!(effective_volume(100, 0) > 0.999);
        assert!(effective_volume(0, 70).abs() < 1e-6);
    }

    #[test]
    fn a_zero_length_fade_jumps_to_its_end_value() {
        let fade = Fade::new(0.0, 1.0, 0, false);
        assert!(fade.done());
        assert!((fade.value() - 1.0).abs() < 1e-6);
    }

    #[test]
    fn a_fade_ramps_linearly_and_clamps_at_its_duration() {
        let mut fade = Fade::new(0.0, 1.0, 1000, false);
        fade.advance(250.0);
        assert!((fade.value() - 0.25).abs() < 1e-6);
        fade.advance(250.0);
        assert!((fade.value() - 0.5).abs() < 1e-6);
        fade.advance(10_000.0);
        assert!(fade.done());
        assert!((fade.value() - 1.0).abs() < 1e-6);
    }

    #[test]
    fn script_and_playback_fades_remain_independent_multipliers() {
        let mut playing = Playing {
            key: TrackKey {
                sequence: 1,
                file: "voice".into(),
                looped: false,
            },
            base: 0.8,
            fade: Fade::new(0.0, 1.0, 1000, false),
            volume_ramp: Some(Fade::new(0.4, 0.8, 1000, false)),
            applied: None,
            announced: false,
        };
        playing.fade.advance(500.0);
        playing.volume_ramp.as_mut().unwrap().advance(500.0);
        assert!((playing.user_amplitude() - 0.6).abs() < 1e-6);
        assert!((playing.amplitude() - 0.3).abs() < 1e-6);
        playing.fade.advance(500.0);
        playing.volume_ramp = None;
        assert!((playing.amplitude() - 0.8).abs() < 1e-6);
    }

    #[test]
    fn a_dispose_fade_runs_from_the_current_value_to_silence() {
        let mut fade = Fade::new(0.8, 0.0, 500, true);
        assert!(fade.dispose);
        assert!((fade.value() - 0.8).abs() < 1e-6);
        fade.advance(500.0);
        assert!(fade.done());
        assert!(fade.value().abs() < 1e-6);
    }
}

/// Decode an archive member `<file>.ogg` once per `(archive, stem, looped)`.
fn cached_sound(
    audio: &mut AudioEngine,
    vm: &mut VM,
    cache: &mut HashMap<(String, String, bool), SoundId>,
    archive: &str,
    file: &str,
    looped: bool,
) -> Option<SoundId> {
    let key = (archive.to_string(), file.to_string(), looped);
    if let Some(id) = cache.get(&key) {
        return Some(*id);
    }
    let member = vm.resolve_member(archive, &format!("{file}.ogg"))?;
    let data = vm.read_archive_member(archive, &member)?;
    match audio.load_sound(&data, looped) {
        Ok(id) => {
            cache.insert(key, id);
            Some(id)
        }
        Err(err) => {
            log::warn!("audio: {file} could not be decoded: {err:#}");
            None
        }
    }
}
