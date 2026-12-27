//! Audio engine for ACPX engine

use anyhow::Result;
use crate::config::EngineConfig;
use std::collections::HashMap;
use std::path::Path;

/// Audio handle
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SoundId(pub u32);

/// Audio channel types
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AudioChannel {
    Bgm,
    Se,
    Voice,
    VoiceEx,
    Movie,
    Ambient,
    /// Backing vocals (`proc_bgv_*`); they draw their files from `voc_dat[]`.
    Bgv,
    System,
}

/// Audio engine trait
pub trait AudioBackend: Send + Sync {
    fn initialize(&mut self, config: &EngineConfig) -> Result<()>;
    fn load_sound(&mut self, data: &[u8], loop_: bool) -> Result<SoundId>;
    fn load_sound_from_file(&mut self, path: &Path, loop_: bool) -> Result<SoundId>;
    fn unload_sound(&mut self, id: SoundId) -> Result<()>;
    fn play(&mut self, id: SoundId, channel: AudioChannel, volume: f32) -> Result<()>;
    /// Play `id` on one of the channel's numbered slots, so several effects or
    /// voices can sound at once (`SND_SE_MAX` / `SND_VOC_MAX` tracks).
    /// Backends that cannot mix fall back to the single-slot behaviour.
    fn play_slot(
        &mut self,
        id: SoundId,
        channel: AudioChannel,
        slot: u32,
        volume: f32,
    ) -> Result<()> {
        let _ = slot;
        self.play(id, channel, volume)
    }
    /// Play slot `slot` starting `begin_ms` into the file (`snd_setpos`).
    fn play_slot_at(
        &mut self,
        id: SoundId,
        channel: AudioChannel,
        slot: u32,
        volume: f32,
        begin_ms: u32,
    ) -> Result<()> {
        let _ = begin_ms;
        self.play_slot(id, channel, slot, volume)
    }
    /// Change the volume of a running slot (`snd_setvol`); the scene fades call
    /// this once per frame.
    fn set_slot_volume(&mut self, channel: AudioChannel, slot: u32, volume: f32) -> Result<()> {
        let _ = (channel, slot, volume);
        Ok(())
    }
    /// Stop one numbered slot of `channel`.
    fn stop_slot(&mut self, channel: AudioChannel, slot: u32) -> Result<()> {
        let _ = (channel, slot);
        Ok(())
    }
    fn stop(&mut self, channel: AudioChannel) -> Result<()>;
    fn stop_sound(&mut self, id: SoundId) -> Result<()>;
    fn pause(&mut self, channel: AudioChannel) -> Result<()>;
    fn resume(&mut self, channel: AudioChannel) -> Result<()>;
    fn set_volume(&mut self, channel: AudioChannel, volume: f32) -> Result<()>;
    fn set_sound_volume(&mut self, id: SoundId, volume: f32) -> Result<()>;
    fn set_pan(&mut self, id: SoundId, pan: f32) -> Result<()>;
    fn set_pitch(&mut self, id: SoundId, pitch: f32) -> Result<()>;
    fn is_playing(&self, channel: AudioChannel) -> bool;
    /// Whether the sound on one numbered slot is still playing
    /// (`is_play_voc(track)` of `adv/sound.inc`).
    fn slot_playing(&self, channel: AudioChannel, slot: u32) -> bool;
    /// Playback position of one numbered slot in seconds
    /// (`snd_getpos`), `None` when the slot is idle.
    fn slot_position(&self, channel: AudioChannel, slot: u32) -> Option<f32>;
    /// Total duration of one numbered slot in seconds (`snd_getlen`). Silent
    /// or decoder-only backends may not know it.
    fn slot_duration(&self, channel: AudioChannel, slot: u32) -> Option<f32> {
        let _ = (channel, slot);
        None
    }
    /// Jump one numbered slot to `position` seconds (`snd_setpos`).
    fn seek_slot(&mut self, channel: AudioChannel, slot: u32, position: f32) -> Result<()>;
    fn get_position(&self, id: SoundId) -> Option<f32>;
    fn set_position(&mut self, id: SoundId, position: f32) -> Result<()>;
    fn update(&mut self);
}

/// Kira audio backend
#[cfg(feature = "audio-kira")]
pub mod kira_backend {
    use super::*;
    use kira::{
        AudioManager, AudioManagerSettings, Decibels, DefaultBackend, Tween,
        sound::PlaybackState,
        sound::static_sound::{StaticSoundData, StaticSoundHandle},
        track::{TrackBuilder, TrackHandle},
    };

    /// Converts a linear amplitude (0.0-1.0) to decibels.
    fn amplitude_to_db(amplitude: f32) -> Decibels {
        if amplitude <= 0.0 {
            Decibels::SILENCE
        } else {
            Decibels(20.0 * amplitude.max(1e-7_f32).log10())
        }
    }

    pub struct KiraBackend {
        manager: AudioManager<DefaultBackend>,
        tracks: HashMap<AudioChannel, TrackHandle>,
        /// One handle per `(channel, slot)`, so the SE, voice and BGV banks can
        /// mix their tracks instead of replacing each other.
        sound_handles: HashMap<(AudioChannel, u32), StaticSoundHandle>,
        /// Sound asset behind each live handle, used for `snd_getlen`.
        sound_slots: HashMap<(AudioChannel, u32), SoundId>,
        sounds: HashMap<SoundId, StaticSoundData>,
        next_sound_id: u32,
        channel_volumes: HashMap<AudioChannel, f32>,
    }

    impl KiraBackend {
        pub fn new() -> Result<Self> {
            let mut manager =
                AudioManager::<DefaultBackend>::new(AudioManagerSettings::default())
                    .map_err(|e| anyhow::anyhow!("audio init: {e}"))?;

            let mut tracks = HashMap::new();
            for channel in [
                AudioChannel::Bgm,
                AudioChannel::Se,
                AudioChannel::Voice,
                AudioChannel::VoiceEx,
                AudioChannel::Movie,
                AudioChannel::Ambient,
                AudioChannel::Bgv,
                AudioChannel::System,
            ] {
                let track = manager
                    .add_sub_track(TrackBuilder::new())
                    .map_err(|e| anyhow::anyhow!("add sub track: {e}"))?;
                tracks.insert(channel, track);
            }

            Ok(Self {
                manager,
                tracks,
                sound_handles: HashMap::new(),
                sound_slots: HashMap::new(),
                sounds: HashMap::new(),
                next_sound_id: 1,
                channel_volumes: HashMap::from([
                    (AudioChannel::Bgm, 1.0),
                    (AudioChannel::Se, 1.0),
                    (AudioChannel::Voice, 1.0),
                    (AudioChannel::VoiceEx, 1.0),
                    (AudioChannel::Movie, 1.0),
                    (AudioChannel::Ambient, 1.0),
                    (AudioChannel::Bgv, 1.0),
                    (AudioChannel::System, 1.0),
                ]),
            })
        }
    }

    impl AudioBackend for KiraBackend {
        fn initialize(&mut self, _config: &EngineConfig) -> Result<()> {
            Ok(())
        }

        fn load_sound(&mut self, data: &[u8], loop_: bool) -> Result<SoundId> {
            let mut sound =
                StaticSoundData::from_cursor(std::io::Cursor::new(data.to_vec()))
                    .map_err(|e| anyhow::anyhow!("decode sound: {e}"))?;
            if loop_ {
                sound = sound.loop_region(0.0..);
            }
            let id = SoundId(self.next_sound_id);
            self.next_sound_id += 1;
            self.sounds.insert(id, sound);
            Ok(id)
        }

        fn load_sound_from_file(&mut self, path: &Path, loop_: bool) -> Result<SoundId> {
            let data = std::fs::read(path)?;
            self.load_sound(&data, loop_)
        }

        fn unload_sound(&mut self, id: SoundId) -> Result<()> {
            self.sounds.remove(&id);
            Ok(())
        }

        fn play(&mut self, id: SoundId, channel: AudioChannel, volume: f32) -> Result<()> {
            self.play_slot(id, channel, 0, volume)
        }

        fn play_slot(
            &mut self,
            id: SoundId,
            channel: AudioChannel,
            slot: u32,
            volume: f32,
        ) -> Result<()> {
            self.play_slot_at(id, channel, slot, volume, 0)
        }

        fn play_slot_at(
            &mut self,
            id: SoundId,
            channel: AudioChannel,
            slot: u32,
            volume: f32,
            begin_ms: u32,
        ) -> Result<()> {
            let track = self
                .tracks
                .get_mut(&channel)
                .ok_or_else(|| anyhow::anyhow!("Channel not found"))?;
            // Stop the previous sound playing on this slot, if any.
            if let Some(mut prev) = self.sound_handles.remove(&(channel, slot)) {
                prev.stop(Tween::default());
            }
            self.sound_slots.remove(&(channel, slot));
            let Some(sound) = self.sounds.get(&id) else {
                return Ok(());
            };
            // The per-sound volume carries the script/database volume; the
            // track volume is the group gain set by `set_volume`. `begin_ms`
            // is `snd_setpos`: the position playback starts at.
            let mut sound = sound.clone().volume(amplitude_to_db(volume));
            if begin_ms > 0 {
                sound = sound.start_position(begin_ms as f64 / 1000.0);
            }
            let handle = track
                .play(sound)
                .map_err(|e| anyhow::anyhow!("play sound: {e}"))?;
            self.sound_handles.insert((channel, slot), handle);
            self.sound_slots.insert((channel, slot), id);
            Ok(())
        }

        fn set_slot_volume(&mut self, channel: AudioChannel, slot: u32, volume: f32) -> Result<()> {
            if let Some(handle) = self.sound_handles.get_mut(&(channel, slot)) {
                handle.set_volume(amplitude_to_db(volume), Tween::default());
            }
            Ok(())
        }

        fn stop(&mut self, channel: AudioChannel) -> Result<()> {
            let keys: Vec<(AudioChannel, u32)> = self
                .sound_handles
                .keys()
                .filter(|(handle_channel, _)| *handle_channel == channel)
                .copied()
                .collect();
            for key in keys {
                if let Some(mut handle) = self.sound_handles.remove(&key) {
                    handle.stop(Tween::default());
                }
                self.sound_slots.remove(&key);
            }
            Ok(())
        }

        fn stop_slot(&mut self, channel: AudioChannel, slot: u32) -> Result<()> {
            if let Some(mut handle) = self.sound_handles.remove(&(channel, slot)) {
                handle.stop(Tween::default());
            }
            self.sound_slots.remove(&(channel, slot));
            Ok(())
        }

        fn stop_sound(&mut self, _id: SoundId) -> Result<()> {
            // Individual sound stops are tracked per channel in this
            // backend; per-id stop is not supported.
            Ok(())
        }

        fn pause(&mut self, channel: AudioChannel) -> Result<()> {
            if let Some(track) = self.tracks.get_mut(&channel) {
                track.pause(Tween::default());
            }
            Ok(())
        }

        fn resume(&mut self, channel: AudioChannel) -> Result<()> {
            if let Some(track) = self.tracks.get_mut(&channel) {
                track.resume(Tween::default());
            }
            Ok(())
        }

        fn set_volume(&mut self, channel: AudioChannel, volume: f32) -> Result<()> {
            let vol = volume.clamp(0.0, 1.0);
            self.channel_volumes.insert(channel, vol);
            if let Some(track) = self.tracks.get_mut(&channel) {
                track.set_volume(amplitude_to_db(vol), Tween::default());
            }
            Ok(())
        }

        fn set_sound_volume(&mut self, _id: SoundId, _volume: f32) -> Result<()> {
            Ok(())
        }

        fn set_pan(&mut self, _id: SoundId, _pan: f32) -> Result<()> {
            Ok(())
        }

        fn set_pitch(&mut self, _id: SoundId, _pitch: f32) -> Result<()> {
            Ok(())
        }

        fn is_playing(&self, channel: AudioChannel) -> bool {
            self.sound_handles
                .iter()
                .filter(|((handle_channel, _), _)| *handle_channel == channel)
                .any(|(_, handle)| matches!(handle.state(), PlaybackState::Playing))
        }

        fn slot_playing(&self, channel: AudioChannel, slot: u32) -> bool {
            self.sound_handles
                .get(&(channel, slot))
                .map(|handle| matches!(handle.state(), PlaybackState::Playing))
                .unwrap_or(false)
        }

        fn slot_position(&self, channel: AudioChannel, slot: u32) -> Option<f32> {
            self.sound_handles
                .get(&(channel, slot))
                .map(|handle| handle.position() as f32)
        }

        fn slot_duration(&self, channel: AudioChannel, slot: u32) -> Option<f32> {
            let id = self.sound_slots.get(&(channel, slot))?;
            self.sounds
                .get(id)
                .map(|sound| sound.duration().as_secs_f32())
        }

        fn seek_slot(&mut self, channel: AudioChannel, slot: u32, position: f32) -> Result<()> {
            if let Some(handle) = self.sound_handles.get_mut(&(channel, slot)) {
                handle.seek_to(position as f64);
            }
            Ok(())
        }

        fn get_position(&self, _id: SoundId) -> Option<f32> {
            None
        }

        fn set_position(&mut self, _id: SoundId, _position: f32) -> Result<()> {
            Ok(())
        }

        fn update(&mut self) {
            // Kira drives playback internally on its own audio
            // thread; keeping the manager alive is all that is
            // needed here.
            let _ = &self.manager;
        }
    }
}

/// Symphonia audio backend
#[cfg(feature = "audio-symphonia")]
pub mod symphonia_backend {
    use super::*;
    use symphonia::core::{
        audio::SampleBuffer,
        codecs::CODEC_TYPE_NULL,
        formats::FormatOptions,
        io::MediaSourceStream,
        meta::MetadataOptions,
        probe::Hint,
    };
    use std::sync::{Arc, Mutex};
    use std::thread;

    // Simplified symphonia backend - would need full implementation
    pub struct SymphoniaBackend {
        sounds: HashMap<SoundId, Arc<Vec<f32>>>,
        next_sound_id: u32,
    }

    impl SymphoniaBackend {
        pub fn new() -> Result<Self> {
            Ok(Self {
                sounds: HashMap::new(),
                next_sound_id: 1,
            })
        }
    }

    impl AudioBackend for SymphoniaBackend {
        fn initialize(&mut self, _config: &EngineConfig) -> Result<()> {
            Ok(())
        }

        fn load_sound(&mut self, data: &[u8], _loop: bool) -> Result<SoundId> {
            // Decode with symphonia
            let cursor = std::io::Cursor::new(data);
            let mss = MediaSourceStream::new(Box::new(cursor), Default::default());
            let hint = Hint::new();
            let format_opts = FormatOptions::default();
            let metadata_opts = MetadataOptions::default();
            let probed = symphonia::default::get_probe().format(&hint, mss, &format_opts, &metadata_opts)?;
            let mut format = probed.format;

            let track = format.default_track().ok_or_else(|| anyhow::anyhow!("No default track"))?;
            let codec_params = track.codec_params.clone();

            let decoder = symphonia::default::get_codecs().make(&codec_params, &Default::default())?;
            let mut samples = Vec::new();

            loop {
                let packet = match format.next_packet() {
                    Ok(p) => p,
                    Err(_) => break,
                };
                let decoded = decoder.decode(&packet)?;
                let spec = *decoded.spec();
                let mut buf = SampleBuffer::<f32>::new(decoded.capacity() as u64, spec);
                buf.copy_interleaved_ref(decoded);
                samples.extend_from_slice(buf.samples());
            }

            let id = SoundId(self.next_sound_id);
            self.next_sound_id += 1;
            self.sounds.insert(id, Arc::new(samples));
            Ok(id)
        }

        fn load_sound_from_file(&mut self, path: &Path, loop_: bool) -> Result<SoundId> {
            let data = std::fs::read(path)?;
            self.load_sound(&data, loop_)
        }

        fn unload_sound(&mut self, id: SoundId) -> Result<()> {
            self.sounds.remove(&id);
            Ok(())
        }

        fn play(&mut self, _id: SoundId, _channel: AudioChannel, _volume: f32) -> Result<()> {
            // Would need audio output device (cpal/rodio)
            Ok(())
        }

        fn stop(&mut self, _channel: AudioChannel) -> Result<()> { Ok(()) }
        fn stop_sound(&mut self, _id: SoundId) -> Result<()> { Ok(()) }
        fn pause(&mut self, _channel: AudioChannel) -> Result<()> { Ok(()) }
        fn resume(&mut self, _channel: AudioChannel) -> Result<()> { Ok(()) }
        fn set_volume(&mut self, _channel: AudioChannel, _volume: f32) -> Result<()> { Ok(()) }
        fn set_sound_volume(&mut self, _id: SoundId, _volume: f32) -> Result<()> { Ok(()) }
        fn set_pan(&mut self, _id: SoundId, _pan: f32) -> Result<()> { Ok(()) }
        fn set_pitch(&mut self, _id: SoundId, _pitch: f32) -> Result<()> { Ok(()) }
        fn is_playing(&self, _channel: AudioChannel) -> bool { false }
        fn get_position(&self, _id: SoundId) -> Option<f32> { None }
        fn set_position(&mut self, _id: SoundId, _position: f32) -> Result<()> { Ok(()) }
        fn update(&mut self) {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// Backend that records what the engine asked it to play.
    struct RecordingBackend {
        plays: Arc<Mutex<Vec<(AudioChannel, u32, f32, u32)>>>,
    }

    impl AudioBackend for RecordingBackend {
        fn initialize(&mut self, _config: &EngineConfig) -> Result<()> {
            Ok(())
        }
        fn load_sound(&mut self, _data: &[u8], _loop: bool) -> Result<SoundId> {
            Ok(SoundId(1))
        }
        fn load_sound_from_file(&mut self, _path: &Path, _loop: bool) -> Result<SoundId> {
            Ok(SoundId(1))
        }
        fn unload_sound(&mut self, _id: SoundId) -> Result<()> {
            Ok(())
        }
        fn play(&mut self, id: SoundId, channel: AudioChannel, volume: f32) -> Result<()> {
            self.play_slot_at(id, channel, 0, volume, 0)
        }
        fn play_slot_at(
            &mut self,
            _id: SoundId,
            channel: AudioChannel,
            slot: u32,
            volume: f32,
            begin_ms: u32,
        ) -> Result<()> {
            self.plays
                .lock()
                .unwrap()
                .push((channel, slot, volume, begin_ms));
            Ok(())
        }
        fn stop(&mut self, _channel: AudioChannel) -> Result<()> {
            Ok(())
        }
        fn stop_sound(&mut self, _id: SoundId) -> Result<()> {
            Ok(())
        }
        fn pause(&mut self, _channel: AudioChannel) -> Result<()> {
            Ok(())
        }
        fn resume(&mut self, _channel: AudioChannel) -> Result<()> {
            Ok(())
        }
        fn set_volume(&mut self, _channel: AudioChannel, _volume: f32) -> Result<()> {
            Ok(())
        }
        fn set_sound_volume(&mut self, _id: SoundId, _volume: f32) -> Result<()> {
            Ok(())
        }
        fn set_pan(&mut self, _id: SoundId, _pan: f32) -> Result<()> {
            Ok(())
        }
        fn set_pitch(&mut self, _id: SoundId, _pitch: f32) -> Result<()> {
            Ok(())
        }
        fn is_playing(&self, _channel: AudioChannel) -> bool {
            false
        }
        fn slot_playing(&self, _channel: AudioChannel, _slot: u32) -> bool {
            false
        }
        fn slot_position(&self, _channel: AudioChannel, _slot: u32) -> Option<f32> {
            None
        }
        fn seek_slot(&mut self, _channel: AudioChannel, _slot: u32, _position: f32) -> Result<()> {
            Ok(())
        }
        fn get_position(&self, _id: SoundId) -> Option<f32> {
            None
        }
        fn set_position(&mut self, _id: SoundId, _position: f32) -> Result<()> {
            Ok(())
        }
        fn update(&mut self) {}
    }

    #[test]
    fn a_play_forwards_its_start_offset_and_volume() {
        let plays = Arc::new(Mutex::new(Vec::new()));
        let mut engine = AudioEngine::with_backend(Box::new(RecordingBackend {
            plays: plays.clone(),
        }));
        engine
            .play_slot_at(SoundId(7), AudioChannel::Se, 2, 0.6, 1500)
            .unwrap();
        let calls = plays.lock().unwrap();
        assert_eq!(calls.len(), 1);
        let (channel, slot, volume, begin_ms) = calls[0];
        assert_eq!(channel, AudioChannel::Se);
        assert_eq!(slot, 2);
        assert!((volume - 0.6).abs() < 1e-6);
        assert_eq!(begin_ms, 1500);
    }
}

/// Main audio engine
pub struct AudioEngine {
    backend: Box<dyn AudioBackend>,
    channel_volumes: HashMap<AudioChannel, f32>,
}

impl AudioEngine {
    /// Create a new audio engine
    pub async fn new(config: &EngineConfig) -> Result<Self> {
        // A host without a working output device must still run the engine, so a
        // backend that cannot open its device falls back to the silent one.
        #[cfg(feature = "audio-kira")]
        let backend = if !config.audio_enabled {
            log::info!("audio: disabled by configuration");
            Box::new(DummyAudioBackend::new()) as Box<dyn AudioBackend>
        } else {
            match kira_backend::KiraBackend::new() {
                Ok(backend) => Box::new(backend) as Box<dyn AudioBackend>,
                Err(err) => {
                    log::warn!("audio: kira backend unavailable ({err:#}); continuing without sound");
                    Box::new(DummyAudioBackend::new()) as Box<dyn AudioBackend>
                }
            }
        };

        #[cfg(all(feature = "audio-symphonia", not(feature = "audio-kira")))]
        let backend = if !config.audio_enabled {
            log::info!("audio: disabled by configuration");
            Box::new(DummyAudioBackend::new()) as Box<dyn AudioBackend>
        } else {
            match symphonia_backend::SymphoniaBackend::new() {
                Ok(backend) => Box::new(backend) as Box<dyn AudioBackend>,
                Err(err) => {
                    log::warn!("audio: symphonia backend unavailable ({err:#}); continuing without sound");
                    Box::new(DummyAudioBackend::new()) as Box<dyn AudioBackend>
                }
            }
        };

        #[cfg(not(any(feature = "audio-kira", feature = "audio-symphonia")))]
        let backend = Box::new(DummyAudioBackend::new()) as Box<dyn AudioBackend>;

        let mut engine = Self {
            backend,
            channel_volumes: HashMap::from([
                (AudioChannel::Bgm, 1.0),
                (AudioChannel::Se, 1.0),
                (AudioChannel::Voice, 1.0),
                (AudioChannel::VoiceEx, 1.0),
                (AudioChannel::Movie, 1.0),
                (AudioChannel::Ambient, 1.0),
                (AudioChannel::Bgv, 1.0),
                (AudioChannel::System, 1.0),
            ]),
        };

        engine.backend.initialize(config)?;
        Ok(engine)
    }

    /// Load a sound
    pub fn load_sound(&mut self, data: &[u8], loop_: bool) -> Result<SoundId> {
        self.backend.load_sound(data, loop_)
    }

    /// Load a sound from file
    pub fn load_sound_from_file(&mut self, path: &Path, loop_: bool) -> Result<SoundId> {
        self.backend.load_sound_from_file(path, loop_)
    }

    /// Play a sound on a channel. `volume` is the per-sound amplitude; the
    /// channel gain is applied once by the backend's track volume.
    pub fn play(&mut self, id: SoundId, channel: AudioChannel, volume: f32) -> Result<()> {
        self.backend.play(id, channel, volume.clamp(0.0, 1.0))
    }

    /// Play a sound on one numbered slot of a channel, so the effect and voice
    /// banks can mix their tracks instead of replacing one another.
    pub fn play_slot(
        &mut self,
        id: SoundId,
        channel: AudioChannel,
        slot: u32,
        volume: f32,
    ) -> Result<()> {
        self.backend
            .play_slot(id, channel, slot, volume.clamp(0.0, 1.0))
    }

    /// Play a sound on a numbered slot, starting `begin_ms` into the file.
    pub fn play_slot_at(
        &mut self,
        id: SoundId,
        channel: AudioChannel,
        slot: u32,
        volume: f32,
        begin_ms: u32,
    ) -> Result<()> {
        self.backend
            .play_slot_at(id, channel, slot, volume.clamp(0.0, 1.0), begin_ms)
    }

    /// Set the volume of a running slot (`snd_setvol`).
    pub fn set_slot_volume(
        &mut self,
        channel: AudioChannel,
        slot: u32,
        volume: f32,
    ) -> Result<()> {
        self.backend
            .set_slot_volume(channel, slot, volume.clamp(0.0, 1.0))
    }

    /// Stop one numbered slot of a channel.
    pub fn stop_slot(&mut self, channel: AudioChannel, slot: u32) -> Result<()> {
        self.backend.stop_slot(channel, slot)
    }

    /// Whether any sound of the channel is still playing (`is_play_voc` of
    /// `adv/backlog.inc`, which the voice replay queue waits on).
    pub fn is_playing(&self, channel: AudioChannel) -> bool {
        self.backend.is_playing(channel)
    }

    /// Whether the sound on one numbered slot is still playing
    /// (`is_play_voc(track)` of `adv/sound.inc`).
    pub fn slot_playing(&self, channel: AudioChannel, slot: u32) -> bool {
        self.backend.slot_playing(channel, slot)
    }

    /// Playback position of one numbered slot in seconds (`snd_getpos`).
    pub fn slot_position(&self, channel: AudioChannel, slot: u32) -> Option<f32> {
        self.backend.slot_position(channel, slot)
    }

    /// Total duration of one numbered slot in seconds (`snd_getlen`).
    pub fn slot_duration(&self, channel: AudioChannel, slot: u32) -> Option<f32> {
        self.backend.slot_duration(channel, slot)
    }

    /// Jump one numbered slot to `position_ms` milliseconds (`snd_setpos`).
    pub fn seek_slot(&mut self, channel: AudioChannel, slot: u32, position_ms: u32) -> Result<()> {
        self.backend
            .seek_slot(channel, slot, position_ms as f32 / 1000.0)
    }

    /// Stop a channel
    pub fn stop(&mut self, channel: AudioChannel) -> Result<()> {
        self.backend.stop(channel)
    }

    /// Set channel volume
    pub fn set_channel_volume(&mut self, channel: AudioChannel, volume: f32) -> Result<()> {
        let volume = volume.clamp(0.0, 1.0);
        self.channel_volumes.insert(channel, volume);
        self.backend.set_volume(channel, volume)
    }

    /// Get channel volume
    pub fn get_channel_volume(&self, channel: AudioChannel) -> f32 {
        self.channel_volumes.get(&channel).copied().unwrap_or(1.0)
    }

    /// Update audio engine
    pub fn update(&mut self, _game_state: &crate::game::GameState) {
        self.backend.update();
    }
}

#[cfg(test)]
impl AudioEngine {
    /// Build an engine over a test backend, so the forwarding of the play
    /// parameters can be checked without an output device.
    pub(crate) fn with_backend(backend: Box<dyn AudioBackend>) -> Self {
        Self {
            backend,
            channel_volumes: HashMap::from([
                (AudioChannel::Bgm, 1.0),
                (AudioChannel::Se, 1.0),
                (AudioChannel::Voice, 1.0),
                (AudioChannel::VoiceEx, 1.0),
                (AudioChannel::Movie, 1.0),
                (AudioChannel::Ambient, 1.0),
                (AudioChannel::Bgv, 1.0),
                (AudioChannel::System, 1.0),
            ]),
        }
    }
}

/// Dummy audio backend
struct DummyAudioBackend;

impl DummyAudioBackend {
    fn new() -> Self {
        Self
    }
}

impl AudioBackend for DummyAudioBackend {
    fn initialize(&mut self, _config: &EngineConfig) -> Result<()> {
        log::warn!("Using dummy audio backend - no audio feature enabled");
        Ok(())
    }
    fn load_sound(&mut self, _data: &[u8], _loop: bool) -> Result<SoundId> { Ok(SoundId(0)) }
    fn load_sound_from_file(&mut self, _path: &Path, _loop: bool) -> Result<SoundId> { Ok(SoundId(0)) }
    fn unload_sound(&mut self, _id: SoundId) -> Result<()> { Ok(()) }
    fn play(&mut self, _id: SoundId, _channel: AudioChannel, _volume: f32) -> Result<()> { Ok(()) }
    fn stop(&mut self, _channel: AudioChannel) -> Result<()> { Ok(()) }
    fn stop_sound(&mut self, _id: SoundId) -> Result<()> { Ok(()) }
    fn pause(&mut self, _channel: AudioChannel) -> Result<()> { Ok(()) }
    fn resume(&mut self, _channel: AudioChannel) -> Result<()> { Ok(()) }
    fn set_volume(&mut self, _channel: AudioChannel, _volume: f32) -> Result<()> { Ok(()) }
    fn set_sound_volume(&mut self, _id: SoundId, _volume: f32) -> Result<()> { Ok(()) }
    fn set_pan(&mut self, _id: SoundId, _pan: f32) -> Result<()> { Ok(()) }
    fn set_pitch(&mut self, _id: SoundId, _pitch: f32) -> Result<()> { Ok(()) }
    fn is_playing(&self, _channel: AudioChannel) -> bool { false }
    fn slot_playing(&self, _channel: AudioChannel, _slot: u32) -> bool { false }
    fn slot_position(&self, _channel: AudioChannel, _slot: u32) -> Option<f32> { None }
    fn seek_slot(&mut self, _channel: AudioChannel, _slot: u32, _position: f32) -> Result<()> { Ok(()) }
    fn get_position(&self, _id: SoundId) -> Option<f32> { None }
    fn set_position(&mut self, _id: SoundId, _position: f32) -> Result<()> { Ok(()) }
    fn update(&mut self) {}
}