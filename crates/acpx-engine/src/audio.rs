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
    System,
}

/// Audio engine trait
pub trait AudioBackend: Send + Sync {
    fn initialize(&mut self, config: &EngineConfig) -> Result<()>;
    fn load_sound(&mut self, data: &[u8], loop_: bool) -> Result<SoundId>;
    fn load_sound_from_file(&mut self, path: &Path, loop_: bool) -> Result<SoundId>;
    fn unload_sound(&mut self, id: SoundId) -> Result<()>;
    fn play(&mut self, id: SoundId, channel: AudioChannel, volume: f32) -> Result<()>;
    fn stop(&mut self, channel: AudioChannel) -> Result<()>;
    fn stop_sound(&mut self, id: SoundId) -> Result<()>;
    fn pause(&mut self, channel: AudioChannel) -> Result<()>;
    fn resume(&mut self, channel: AudioChannel) -> Result<()>;
    fn set_volume(&mut self, channel: AudioChannel, volume: f32) -> Result<()>;
    fn set_sound_volume(&mut self, id: SoundId, volume: f32) -> Result<()>;
    fn set_pan(&mut self, id: SoundId, pan: f32) -> Result<()>;
    fn set_pitch(&mut self, id: SoundId, pitch: f32) -> Result<()>;
    fn is_playing(&self, channel: AudioChannel) -> bool;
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
        sound_handles: HashMap<AudioChannel, StaticSoundHandle>,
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
                sounds: HashMap::new(),
                next_sound_id: 1,
                channel_volumes: HashMap::from([
                    (AudioChannel::Bgm, 1.0),
                    (AudioChannel::Se, 1.0),
                    (AudioChannel::Voice, 1.0),
                    (AudioChannel::VoiceEx, 1.0),
                    (AudioChannel::Movie, 1.0),
                    (AudioChannel::Ambient, 1.0),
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
            let track = self
                .tracks
                .get_mut(&channel)
                .ok_or_else(|| anyhow::anyhow!("Channel not found"))?;
            // Stop the previous sound playing on this channel, if any.
            if let Some(mut prev) = self.sound_handles.remove(&channel) {
                prev.stop(Tween::default());
            }
            let Some(sound) = self.sounds.get(&id) else {
                return Ok(());
            };
            let channel_volume = self.channel_volumes.get(&channel).copied().unwrap_or(1.0);
            let sound = sound.clone();
            let handle = track
                .play(sound)
                .map_err(|e| anyhow::anyhow!("play sound: {e}"))?;
            track.set_volume(amplitude_to_db(volume * channel_volume), Tween::default());
            self.sound_handles.insert(channel, handle);
            Ok(())
        }

        fn stop(&mut self, channel: AudioChannel) -> Result<()> {
            if let Some(mut handle) = self.sound_handles.remove(&channel) {
                handle.stop(Tween::default());
            }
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
                .get(&channel)
                .map(|h| matches!(h.state(), PlaybackState::Playing))
                .unwrap_or(false)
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

/// Main audio engine
pub struct AudioEngine {
    backend: Box<dyn AudioBackend>,
    channel_volumes: HashMap<AudioChannel, f32>,
}

impl AudioEngine {
    /// Create a new audio engine
    pub async fn new(config: &EngineConfig) -> Result<Self> {
        #[cfg(feature = "audio-kira")]
        let backend = Box::new(kira_backend::KiraBackend::new()?) as Box<dyn AudioBackend>;

        #[cfg(feature = "audio-symphonia")]
        let backend = Box::new(symphonia_backend::SymphoniaBackend::new()?) as Box<dyn AudioBackend>;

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

    /// Play a sound on a channel
    pub fn play(&mut self, id: SoundId, channel: AudioChannel, volume: f32) -> Result<()> {
        let channel_volume = self.channel_volumes.get(&channel).copied().unwrap_or(1.0);
        self.backend.play(id, channel, volume * channel_volume)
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
    fn get_position(&self, _id: SoundId) -> Option<f32> { None }
    fn set_position(&mut self, _id: SoundId, _position: f32) -> Result<()> { Ok(()) }
    fn update(&mut self) {}
}