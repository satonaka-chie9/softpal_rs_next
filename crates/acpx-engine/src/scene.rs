//! Scene state written by the ADV built-ins.
//!
//! The native built-ins of `adv/proc_sys.inc`, `adv/proc_snd.inc` and
//! `adv/proc_gfx.inc` do two things: they update the persistent scene state
//! (`save_temp` in the engine) and they push work to the presentation tasks
//! (text frame animation, sound playback, sprite tweens). This module models
//! the state half, which is everything a script can observe back through
//! built-ins such as `proc_get_param`, and which a renderer or audio layer can
//! consume once it exists.
//!
//! Indices follow the native argument convention: tracks are 1-based in the
//! bytecode (`proc_se_play` uses `scr_arg_int(0) - 1`), so the model stores the
//! converted, zero-based track that the engine uses internally.

use std::collections::HashSet;

use crate::menu::MenuState;

/// One audio channel (`adv/sound.inc` track state).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Channel {
    /// Asset id (`-1`/`0` when the track is idle).
    pub id: i32,
    /// Asset stem resolved through `db_sounds.bin`, when the id names one.
    pub file: Option<String>,
    pub playing: bool,
    pub looped: bool,
    /// Volume the script asked for (`0..=100`).
    pub volume: u8,
    /// Base volume of the sound sheet row (`音量`); `volume_fade` scales by it
    /// and treats `0` as 100.
    pub db_volume: u8,
    /// Start offset in milliseconds (`snd_setpos`).
    pub begin_ms: i32,
    /// Fade-in time of the play call (`fade_time` of `proc_*_play`).
    pub fade_ms: u32,
    /// Fade-out time the last stop asked for (`fade_time` of `proc_*_stop`).
    pub stop_fade_ms: u32,
    /// Fade time the last `proc_*_vol` asked for (`fade_time` of
    /// `adv_*_volume`); 0 changes the amplitude at once.
    pub volume_fade_ms: u32,
    /// Voice group of a `proc_voc_*` / `proc_bgv_*` id (`voc_dat[].group`),
    /// which selects the per-character volume and mute of the CONFIG screen.
    pub voice_group: Option<u8>,
    /// Monotonic counter bumped on every start, so the audio bridge can tell a
    /// repeated play of the same file from the still-running previous one.
    pub play_sequence: u64,
}

/// Source of [`Channel::play_sequence`].
fn next_play_sequence() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

impl Default for Channel {
    /// `init_save_data` of `lithium.c`: every track starts at 100%.
    fn default() -> Self {
        Self {
            id: 0,
            file: None,
            playing: false,
            looped: false,
            volume: 100,
            db_volume: 100,
            begin_ms: 0,
            fade_ms: 0,
            stop_fade_ms: 0,
            volume_fade_ms: 0,
            voice_group: None,
            play_sequence: 0,
        }
    }
}

impl Channel {
    /// A channel that has been started.
    pub fn playing(id: i32, looped: bool, volume: u8, begin_ms: i32) -> Self {
        Self {
            id,
            file: None,
            playing: true,
            looped,
            volume: volume.min(100),
            db_volume: 100,
            begin_ms,
            fade_ms: 0,
            stop_fade_ms: 0,
            volume_fade_ms: 0,
            voice_group: None,
            play_sequence: next_play_sequence(),
        }
    }

    /// Stop the channel; the native engine keeps the volume for the fade.
    pub fn stop(&mut self) {
        self.stop_with(0);
    }

    /// `stop_bgm(fade_time)` / `stop_se(track, fade_time)`: mark the channel
    /// idle and let the audio bridge fade it out over `fade_ms` (`0` is
    /// immediate, like the native `volume_fade` with `time == 0`).
    pub fn stop_with(&mut self, fade_ms: u32) {
        self.playing = false;
        self.id = 0;
        self.stop_fade_ms = fade_ms;
    }
}

/// Tracks of the banks that use several parallel channels (`SND_VOC_MAX`).
pub const VOC_TRACKS: usize = 8;
/// Number of sound-effect tracks (`SND_SE_MAX`).
pub const SE_TRACKS: usize = 20;

/// Image layers of the ADV view (`ADV_LAYER_MAX`).
pub const LAYER_MAX: usize = 17;
/// Largest image id the LSF part state table holds (`proc_lsf_*` masks the id
/// with `PARAM_MASK` and rejects ids of 256 and above).
pub const LSF_MAX: usize = 256;

/// Logical screen size the scene is composed at (`SCREEN_W` / `SCREEN_H`).
pub const SCREEN_WIDTH: u32 = 1280;
pub const SCREEN_HEIGHT: u32 = 720;

/// Script variable slots the built-ins read (`save_temp->var`, `LVAR_MAX`).
pub const VAR_TEXT_FRAME: usize = 1;
pub const VAR_MULTI_CHAR: usize = 3;
pub const VAR_AUTO_AMB: usize = 4;
pub const VAR_SELECT: usize = 8;
/// Size of the script variable bank (`LVAR_MAX`).
pub const VAR_MAX: usize = 1024;

/// Mode the running script asked the engine to switch to (native `game_mode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModeRequest {
    /// `proc_movie(0)`: opening.
    Opening,
    /// `proc_movie(2)`: movie playback.
    Movie,
    /// `proc_omake`.
    Omake,
    /// `proc_credit`: ending credits 1 or 2 (`MODE_CREDIT`).
    Credit(i32),
}

/// Keyframes a layer can queue (`LAYPATH_MAX`).
pub const PATH_MAX: usize = 64;
/// Arguments of a particle effect (`PTCL_ARG_MAX`).
pub const PTCL_ARG_MAX: usize = 11;
/// Index of the display-order argument (`PTCL_ARG_SORT`).
pub const PTCL_ARG_SORT: usize = 10;

// Layer parameter ids of `global.h`.
pub const CV_ID: i32 = -3;
pub const CV_VARIATION: i32 = -2;
pub const CV_PARAM: i32 = -1;
pub const CV_X: i32 = 0;
pub const CV_Y: i32 = 1;
pub const CV_ZX: i32 = 2;
pub const CV_ZY: i32 = 3;
pub const CV_ROT: i32 = 4;
pub const CV_ALPHA: i32 = 5;
/// Number of layer parameters (`CV_MAX`).
pub const CV_MAX_PARAMS: i32 = 6;

/// One queued keyframe of a layer (`LAYPATH`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PathKey {
    /// Duration of the step in milliseconds.
    pub time: u32,
    /// Bit per `CV_*` parameter that this key sets.
    pub def_flag: u8,
    /// Bit per `CV_*` parameter whose value is relative.
    pub rel_flag: u8,
    pub param: [i32; CV_MAX_PARAMS as usize],
}

/// The notice dialog of `proc_notice` (`notice_task` of `global.c`): a
/// 200 ms zoomed fade in, a hold the script asked for (a `time` of 0 waits
/// for the decide key) and a 200 ms fade out.
#[derive(Debug, Clone, PartialEq)]
pub struct NoticeBanner {
    /// Message text, already localized (`get_script_text`).
    pub text: String,
    /// Hold duration in milliseconds; `0x7fff_ffff` holds for the decide key.
    pub hold_ms: u32,
    /// Milliseconds since the dialog opened.
    pub elapsed_ms: u32,
}

/// Fade time of the notice's zoom phase (`notice_task` case 1 / 3).
pub const NOTICE_FADE_MS: u32 = 200;

impl NoticeBanner {
    /// Total run time of the dialog, when the hold is bounded.
    pub fn total_ms(&self) -> u32 {
        (NOTICE_FADE_MS * 2).saturating_add(self.hold_ms)
    }

    /// Fade level of the frame / text / dim (`sp_chg_level`).
    pub fn level_at(&self) -> u8 {
        let elapsed = self.elapsed_ms;
        if elapsed < NOTICE_FADE_MS {
            // `lerp(0, 255, tick / 200)`.
            let f = elapsed as f32 / NOTICE_FADE_MS as f32;
            (f * 255.0).round().clamp(0.0, 255.0) as u8
        } else if elapsed < NOTICE_FADE_MS + self.hold_ms {
            255
        } else {
            // `lerp(255, 0, ease_out_pow(tick / 200))`.
            let f = ((elapsed - NOTICE_FADE_MS - self.hold_ms) as f32 / NOTICE_FADE_MS as f32)
                .clamp(0.0, 1.0);
            let eased = ease_out_pow(f);
            ((1.0 - eased) * 255.0).round().clamp(0.0, 255.0) as u8
        }
    }

    /// Frame zoom of the fade phases (`lerp(FIX(3/2), FIX(1), ...)`, both
    /// directions use `ease_out_pow`).
    pub fn zoom_at(&self) -> f32 {
        let f = if self.elapsed_ms < NOTICE_FADE_MS {
            ease_out_pow(self.elapsed_ms as f32 / NOTICE_FADE_MS as f32)
        } else if self.elapsed_ms < NOTICE_FADE_MS + self.hold_ms {
            1.0
        } else {
            let out = (self.elapsed_ms - NOTICE_FADE_MS - self.hold_ms) as f32
                / NOTICE_FADE_MS as f32;
            ease_out_pow(out.clamp(0.0, 1.0))
        };
        if self.elapsed_ms < NOTICE_FADE_MS + self.hold_ms {
            1.5 - 0.5 * f
        } else {
            1.0 + 0.5 * f
        }
    }

    /// Whether the dialog finished its fade out.
    pub fn finished(&self) -> bool {
        self.elapsed_ms >= self.total_ms()
    }
}

/// The place banner of `proc_place` (`adv_place_task` of `text.inc`): a
/// 500 ms slide in from the left, a 2000 ms hold and a 500 ms fade out.
#[derive(Debug, Clone, PartialEq)]
pub struct PlaceBanner {
    /// Place id the script passed (`place%02d.png` of the banner sheet).
    pub id: i32,
    /// Milliseconds since the banner appeared.
    pub elapsed_ms: u32,
}

/// Slide-in time of the place banner (`adv_place_task` case 1).
pub const PLACE_SLIDE_MS: u32 = 500;
/// Hold time before the fade out (case 2).
pub const PLACE_HOLD_MS: u32 = 2500;
/// Fade-out time (the last 500 ms of the case 2 clock).
pub const PLACE_FADE_MS: u32 = 500;

impl PlaceBanner {
    /// Total run time (`500 + 2500`).
    pub fn total_ms(&self) -> u32 {
        PLACE_SLIDE_MS + PLACE_HOLD_MS
    }

    /// Left edge of the banner: `x = lerp(-50, 0, f)` over the slide.
    pub fn x_at(&self) -> f32 {
        let f = (self.elapsed_ms.min(PLACE_SLIDE_MS) as f32) / PLACE_SLIDE_MS as f32;
        -50.0 * (1.0 - f)
    }

    /// Fade level: `lerp(0, 255, ease_in_pow(f))` in, holds, then
    /// `lerp(255, 0, ease_in_pow(...))` over the last 500 ms.
    pub fn level_at(&self) -> u8 {
        if self.elapsed_ms < PLACE_SLIDE_MS {
            let f = self.elapsed_ms as f32 / PLACE_SLIDE_MS as f32;
            (ease_in_pow(f) * 255.0).round().clamp(0.0, 255.0) as u8
        } else if self.elapsed_ms < PLACE_HOLD_MS {
            255
        } else {
            let f = ((self.elapsed_ms - PLACE_HOLD_MS) as f32 / PLACE_FADE_MS as f32)
                .clamp(0.0, 1.0);
            ((1.0 - ease_in_pow(f)) * 255.0).round().clamp(0.0, 255.0) as u8
        }
    }

    /// Whether the banner finished its fade out.
    pub fn finished(&self) -> bool {
        self.elapsed_ms >= self.total_ms()
    }
}

/// `ease_in_pow` of `misc/game.c`: `pow(p, 2.0f)`.
fn ease_in_pow(f: f32) -> f32 {
    let t = f.clamp(0.0, 1.0);
    t * t
}

/// `ease_out_pow` of `misc/game.c`: `1 - pow(1 - p, 2.0f)`.
fn ease_out_pow(f: f32) -> f32 {
    let t = f.clamp(0.0, 1.0);
    1.0 - (1.0 - t) * (1.0 - t)
}

/// Live layer animation built by `proc_trans` (`TRANSKEY` /
/// `layer_trans_task` of `proc_gfx.inc`).
///
/// `proc_trans` snapshots each parameter's start value, sets the layer to the
/// final keyframe values immediately and lets `layer_trans_task` interpolate
/// the visible sprite back from the start over the queued durations. The
/// track carries one key list per `CV_*` parameter, the first entry being the
/// value at t=0.
#[derive(Debug, Clone, PartialEq)]
pub struct LayerTrans {
    /// Per-parameter keyframes `(time seconds, value)`; index order is
    /// `CV_X`, `CV_Y`, `CV_ZX`, `CV_ZY`, `CV_ROT`, `CV_ALPHA`.
    pub keys: Vec<Vec<(f32, f32)>>,
    /// Longest track in milliseconds (`layer_trans_time`).
    pub total_ms: u32,
    /// Milliseconds since the task started (`get_tick`).
    pub elapsed_ms: u32,
}

impl LayerTrans {
    /// Parameter value at `elapsed_ms` (`kf_getkey`): two keys interpolate
    /// linearly (`KF_LINEAR`), three or more run the TCB spline
    /// (`KF_TCB`). The engine's spline constants are compiled in, so the
    /// port uses the zero tension / continuity / bias form — the cardinal
    /// spline — with the neighbours clamped at the track ends.
    pub fn value_at(&self, param: usize, elapsed_ms: u32) -> Option<f32> {
        let track = self.keys.get(param)?;
        match track.len() {
            0 => None,
            1 => Some(track[0].1),
            _ => {
                let time = elapsed_ms.min(self.total_ms) as f32 / 1000.0;
                // The last segment holds its end value (`min(tick, time)`).
                let last = track.len() - 1;
                if time >= track[last].0 {
                    return Some(track[last].1);
                }
                // Find the segment `[p1 @ t1, p2 @ t2]` that contains `time`.
                let mut segment = 0usize;
                while segment + 1 < last && track[segment + 1].0 <= time {
                    segment += 1;
                }
                let (t1, p1) = track[segment];
                let (t2, p2) = track[segment + 1];
                if t2 <= t1 {
                    return Some(p2);
                }
                if track.len() == 2 {
                    // `KF_LINEAR`.
                    return Some(p1 + (p2 - p1) * ((time - t1) / (t2 - t1)));
                }
                let p0 = track[segment.saturating_sub(1)].1;
                let p3 = track.get(segment + 2).map(|(_, value)| *value).unwrap_or(p2);
                Some(tcb_value(p0, p1, p2, p3, (time - t1) / (t2 - t1)))
            }
        }
    }
}

/// Kochanek–Bartels spline segment with zero tension, continuity and bias —
/// the cardinal form the engine's `KF_TCB` falls back to.
fn tcb_value(p0: f32, p1: f32, p2: f32, p3: f32, s: f32) -> f32 {
    let s = s.clamp(0.0, 1.0);
    // Incoming tangent at p1, outgoing tangent at p2 (t = c = b = 0).
    let d1 = (p2 - p0) / 2.0;
    let d2 = (p3 - p1) / 2.0;
    let s2 = s * s;
    let s3 = s2 * s;
    let h1 = 2.0 * s3 - 3.0 * s2 + 1.0;
    let h2 = -2.0 * s3 + 3.0 * s2;
    let h3 = s3 - 2.0 * s2 + s;
    let h4 = s3 - s2;
    h1 * p1 + h2 * p2 + h3 * d1 + h4 * d2
}

/// One entry of `save_temp->cg.layer` (`LAYOBJ` without the extension slots,
/// which the ADV scripts never read).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayerState {
    /// Image id; `0` is empty (`init_layer_param`).
    pub id: i32,
    pub variation: i32,
    pub param: i32,
    pub x: i32,
    pub y: i32,
    pub zoom_x: i32,
    pub zoom_y: i32,
    pub rotation: i32,
    pub alpha: i32,
    /// `pri` of the native layer object, low nibble = slot.
    pub priority: u8,
    pub filter: i32,
    /// Keyframes queued by `proc_path` / `proc_tween`, consumed by `proc_trans`.
    pub path: Vec<PathKey>,
}

impl Default for LayerState {
    fn default() -> Self {
        Self {
            id: 0,
            variation: 0,
            param: 0,
            x: 0,
            y: 0,
            zoom_x: 100,
            zoom_y: 100,
            rotation: 0,
            alpha: 100,
            priority: 0,
            filter: 0,
            path: Vec::new(),
        }
    }
}

impl LayerState {
    /// Layer parameters once its queued keyframes finish.
    ///
    /// `proc_trans` interpolates the queued keys over their durations and ends
    /// at the last key, so a still frame with a pending path shows that end
    /// state. Without this the layer would stay at the value it had before the
    /// transition started.
    pub fn resolved(&self) -> LayerState {
        let mut out = self.clone();
        out.path = Vec::new();
        let mut values = [
            out.x,
            out.y,
            out.zoom_x,
            out.zoom_y,
            out.rotation,
            out.alpha,
        ];
        for key in &self.path {
            for index in 0..CV_MAX_PARAMS as usize {
                if key.def_flag & (1 << index) == 0 {
                    continue;
                }
                values[index] = if key.rel_flag & (1 << index) != 0 {
                    values[index] + key.param[index]
                } else {
                    key.param[index]
                };
            }
        }
        out.x = values[0];
        out.y = values[1];
        out.zoom_x = values[2].max(0);
        out.zoom_y = values[3].max(0);
        out.rotation = values[4];
        out.alpha = values[5].clamp(0, 100);
        out
    }
}

/// Transient flash overlay of `flash_task` (`adv/proc_gfx.inc`): a full-screen
/// sprite that blinks `count * 2` times, 30 ms per on/off step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlashEffect {
    /// `0xRRGGBB` from `proc_flash` (`BLENDC(color, 255)`).
    pub color: [u8; 3],
    /// `count` passed to `flash()`; the native task stores `count * 2`
    /// remaining toggles.
    pub count: i32,
    pub elapsed_ms: u32,
}

impl FlashEffect {
    pub fn new(color: u32, count: i32) -> Self {
        Self {
            color: [
                ((color >> 16) & 0xff) as u8,
                ((color >> 8) & 0xff) as u8,
                (color & 0xff) as u8,
            ],
            count: count.max(0),
            elapsed_ms: 0,
        }
    }

    /// The native task toggles after >30 ms and shows the sprite when the
    /// decremented counter is odd, so the screen is lit on every odd 30 ms
    /// interval and dark on every even one.
    pub fn visible(&self) -> bool {
        if self.count <= 0 {
            return false;
        }
        let toggles = (self.count as u32).saturating_mul(2);
        let step = self.elapsed_ms / 30;
        step >= 1 && step < toggles && step % 2 == 1
    }

    pub fn tick(&mut self, delta_ms: u32) {
        self.elapsed_ms = self.elapsed_ms.saturating_add(delta_ms);
    }

    pub fn finished(&self) -> bool {
        self.count <= 0 || self.elapsed_ms >= (self.count as u32).saturating_mul(60)
    }
}

/// Screen-shake task of `quake_task` (`adv/proc_gfx.inc`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuakeEffect {
    /// `1 << layer` bits (`ADV_LAYER_MAX` is `1 << 17` for the text frame).
    pub flag: u32,
    pub vx: i32,
    pub vy: i32,
    pub time_ms: u32,
    pub elapsed_ms: u32,
    /// Current integer offset applied to the selected layers/text frame.
    pub offset_x: i32,
    pub offset_y: i32,
    rng: u32,
}

impl QuakeEffect {
    pub fn new(flag: i32, vx: i32, vy: i32, time_ms: u32) -> Self {
        Self {
            flag: flag as u32,
            vx: vx.abs(),
            vy: vy.abs(),
            time_ms,
            elapsed_ms: 0,
            offset_x: 0,
            offset_y: 0,
            rng: 0x9e37_79b9 ^ (flag as u32).wrapping_mul(0x85eb_ca6b),
        }
    }

    fn next_random(&mut self) -> i32 {
        let mut value = self.rng;
        value ^= value << 13;
        value ^= value >> 17;
        value ^= value << 5;
        self.rng = value;
        (value >> 1) as i32
    }

    pub fn tick(&mut self, delta_ms: u32) {
        if self.time_ms == 0 {
            self.elapsed_ms = 0;
            self.offset_x = 0;
            self.offset_y = 0;
            return;
        }
        self.elapsed_ms = self.elapsed_ms.saturating_add(delta_ms).min(self.time_ms);
        if self.elapsed_ms >= self.time_ms {
            self.offset_x = 0;
            self.offset_y = 0;
            return;
        }
        let left_x = if self.vx > 0 {
            (self.vx as i64 - (self.elapsed_ms as i64 * self.vx as i64) / self.time_ms as i64)
                .max(0) as i32
        } else {
            0
        };
        let left_y = if self.vy > 0 {
            (self.vy as i64 - (self.elapsed_ms as i64 * self.vy as i64) / self.time_ms as i64)
                .max(0) as i32
        } else {
            0
        };
        self.offset_x = self.random_offset(left_x);
        self.offset_y = self.random_offset(left_y);
    }

    fn random_offset(&mut self, amplitude: i32) -> i32 {
        if amplitude <= 0 {
            return 0;
        }
        let rng = self.next_random() as u32;
        (rng % amplitude as u32) as i32 - amplitude / 2
    }

    pub fn finished(&self) -> bool {
        self.elapsed_ms >= self.time_ms || self.time_ms == 0
    }

    /// Offset for layer `index` (`0..ADV_LAYER_MAX`).
    pub fn layer_offset(&self, index: usize) -> (i32, i32) {
        if index < LAYER_MAX && self.flag & (1 << index) != 0 {
            (self.offset_x, self.offset_y)
        } else {
            (0, 0)
        }
    }

    /// `1 << ADV_LAYER_MAX` empties the text frame group origin.
    pub fn text_offset(&self) -> (i32, i32) {
        if self.flag & (1 << LAYER_MAX) != 0 {
            (self.offset_x, self.offset_y)
        } else {
            (0, 0)
        }
    }
}

/// Image layer state of the ADV view.
#[derive(Debug, Clone)]
pub struct GraphicsState {
    pub layers: Vec<LayerState>,
    /// Base position per layer (`save_temp->cg.position`), which `CV_X`/`CV_Y`
    /// are relative to.
    pub position: Vec<(i32, i32)>,
    /// LSF part states per image id (`save_temp->lsf_stat`).
    pub lsf: Vec<[u8; LSF_MAX]>,
    /// Emotion effect requests (`proc_cg_em`): layer flag, effect id, spot,
    /// dx, dy.
    pub emotions: Vec<(i32, i32, i32, i32, i32)>,
    /// MOT variables written by `proc_mot_set` (`anime_set_var`).
    pub mot_vars: std::collections::HashMap<(u32, i32), i32>,
    /// Particle effect request of `proc_effect`: effect id and arguments.
    pub particle: Option<(i32, Vec<i32>)>,
    /// Live interpolations of `proc_trans` (`layer_trans_key`), one slot per
    /// layer. The native keeps them in separate globals and they never reach
    /// a save image.
    pub trans: Vec<Option<LayerTrans>>,
    /// Running `flash_task` (`proc_flash`), if any.
    pub flash: Option<FlashEffect>,
    /// Running `quake_task` (`proc_quake`), if any.
    pub quake: Option<QuakeEffect>,
}

impl Default for GraphicsState {
    /// Layer base positions of `init_save_data` (`lithium.c`): the background
    /// and the effect layers are centred on the screen, while the three
    /// standing-art slots sit on the bottom edge at a quarter, half and three
    /// quarters of the width. The native sprite hot spot is the anchor, so a
    /// background centred at (640, 360) covers the 1280x720 screen.
    fn default() -> Self {
        let mut position = Vec::with_capacity(LAYER_MAX);
        for layer in 0..LAYER_MAX {
            position.push(match layer {
                1 => (SCREEN_WIDTH as i32 / 4, SCREEN_HEIGHT as i32),
                2 => (SCREEN_WIDTH as i32 / 2, SCREEN_HEIGHT as i32),
                3 => (SCREEN_WIDTH as i32 * 3 / 4, SCREEN_HEIGHT as i32),
                _ => (SCREEN_WIDTH as i32 / 2, SCREEN_HEIGHT as i32 / 2),
            });
        }
        Self {
            layers: vec![LayerState::default(); LAYER_MAX],
            position,
            lsf: vec![[0; LSF_MAX]; LSF_MAX],
            emotions: Vec::new(),
            mot_vars: std::collections::HashMap::new(),
            particle: None,
            trans: vec![None; LAYER_MAX],
            flash: None,
            quake: None,
        }
    }
}

impl GraphicsState {
    /// Advance the timed screen effects (`flash_task` / `quake_task`) by
    /// `delta_ms` and drop the tasks that reached their end.
    pub fn tick_effects(&mut self, delta_ms: u32) {
        if let Some(flash) = self.flash.as_mut() {
            flash.tick(delta_ms);
        }
        if self.flash.as_ref().map(FlashEffect::finished).unwrap_or(false) {
            self.flash = None;
        }
        if let Some(quake) = self.quake.as_mut() {
            quake.tick(delta_ms);
        }
        if self.quake.as_ref().map(QuakeEffect::finished).unwrap_or(false) {
            self.quake = None;
        }
    }

    /// `flash(color, count)`: replace the running flash task (native
    /// `task_kill_id(flash_task_id)`).
    pub fn start_flash(&mut self, color: u32, count: i32) {
        if count < 0 {
            return;
        }
        self.flash = Some(FlashEffect::new(color, count));
    }

    /// `quake(flag, vx, vy, time)`: ignore zero flag/time/offsets and replace
    /// the running quake task.
    pub fn start_quake(&mut self, flag: i32, vx: i32, vy: i32, time_ms: u32) {
        if flag == 0 || time_ms == 0 || (vx == 0 && vy == 0) {
            return;
        }
        self.quake = Some(QuakeEffect::new(flag, vx, vy, time_ms));
    }

    /// `init_layer_param`: clear a layer, keeping its variation.
    pub fn init_layer(&mut self, layer: u32) {
        if let Some(slot) = self.layers.get_mut(layer as usize) {
            let variation = slot.variation;
            *slot = LayerState {
                variation,
                ..LayerState::default()
            };
        }
        if let Some(slot) = self.trans.get_mut(layer as usize) {
            *slot = None;
        }
    }

    /// `layer_trans_task` case 1: advance every live interpolation by one
    /// frame, write the interpolated parameters back into the live layer
    /// (`progress_trans_key` updates `save_temp->cg.layer[].info`) and drop
    /// the finished tracks.
    pub fn tick_trans(&mut self, delta_ms: u32) {
        for layer in 0..self.trans.len() {
            let (values, finished) = {
                let Some(track) = self.trans[layer].as_mut() else {
                    continue;
                };
                track.elapsed_ms = track.elapsed_ms.saturating_add(delta_ms);
                let elapsed = track.elapsed_ms.min(track.total_ms);
                let mut values = [None; CV_MAX_PARAMS as usize];
                for index in 0..CV_MAX_PARAMS as usize {
                    values[index] = track.value_at(index, elapsed).map(|value| value as i32);
                }
                (values, track.elapsed_ms >= track.total_ms)
            };
            for (index, value) in values.into_iter().enumerate() {
                if let Some(value) = value {
                    self.set_param(layer as i32, index as i32, value);
                }
            }
            if finished {
                self.trans[layer] = None;
            }
        }
    }

    /// Layer parameters the renderer shows this frame: the stored state before
    /// a transition starts or after it ends, and the live interpolation while
    /// a `proc_trans` task runs.
    pub fn resolved_layer(&self, layer: usize) -> LayerState {
        let mut out = self
            .layers
            .get(layer)
            .cloned()
            .unwrap_or_else(LayerState::default);
        // Queued `proc_path` keys are not visible until `proc_trans` starts.
        // That built-in writes the final values into the live layer itself;
        // without an active track the renderer therefore shows `out` as-is.
        out.path.clear();
        let Some(track) = self.trans.get(layer).and_then(|slot| slot.as_ref()) else {
            return out;
        };
        for index in 0..CV_MAX_PARAMS as usize {
            let Some(animated) = track.value_at(index, track.elapsed_ms) else {
                continue;
            };
            let animated = animated as i32;
            match index {
                0 => out.x = animated,
                1 => out.y = animated,
                2 => out.zoom_x = animated.max(0),
                3 => out.zoom_y = animated.max(0),
                4 => out.rotation = animated,
                _ => out.alpha = animated.clamp(0, 100),
            }
        }
        out
    }

    /// `set_layer_param`.
    pub fn set_param(&mut self, layer: i32, param: i32, value: i32) {
        if layer < 0 {
            return;
        }
        let Some(info) = self.layers.get_mut(layer as usize) else {
            return;
        };
        match param {
            CV_ID => info.id = value,
            CV_VARIATION => info.variation = value,
            CV_PARAM => info.param = value,
            CV_X => info.x = value,
            CV_Y => info.y = value,
            CV_ALPHA => info.alpha = value.clamp(0, 100),
            CV_ZX => info.zoom_x = value.max(0),
            CV_ZY => info.zoom_y = value.max(0),
            CV_ROT => info.rotation = value,
            _ => {}
        }
    }

    /// `get_layer_param`.
    pub fn get_param(&self, layer: i32, param: i32) -> i32 {
        if layer < 0 {
            return 0;
        }
        let Some(info) = self.layers.get(layer as usize) else {
            return 0;
        };
        match param {
            CV_ID => info.id,
            CV_VARIATION => info.variation,
            CV_PARAM => info.param,
            CV_X => info.x,
            CV_Y => info.y,
            CV_ZX => info.zoom_x,
            CV_ZY => info.zoom_y,
            CV_ROT => info.rotation,
            CV_ALPHA => info.alpha,
            _ => 0,
        }
    }

    /// Base position of a layer.
    pub fn position(&self, layer: i32) -> (i32, i32) {
        if layer < 0 {
            return (0, 0);
        }
        self.position
            .get(layer as usize)
            .copied()
            .unwrap_or((0, 0))
    }

    /// Set the base position of a layer (`proc_cg_pos`).
    pub fn set_position(&mut self, layer: i32, x: i32, y: i32) {
        if layer < 0 {
            return;
        }
        if let Some(slot) = self.position.get_mut(layer as usize) {
            *slot = (x, y);
        }
    }

    /// LSF part state of an image id, when the id is addressable.
    pub fn lsf_mut(&mut self, id: u32) -> Option<&mut [u8; LSF_MAX]> {
        self.lsf.get_mut(id as usize)
    }

    /// Give a layer a display slot inside its priority group
    /// (`set_adv_cg` of a standing image or an effect): the layer takes low
    /// nibble 0 of `group`, and the other layers of that group that sat below
    /// the first free slot move up by one.
    pub fn place_priority(&mut self, layer: usize, group: u8) {
        let mut used = [false; 16];
        for info in self.layers.iter().skip(1) {
            if info.priority >> 4 == group {
                used[(info.priority & 0x0f) as usize] = true;
            }
        }
        if used[0] {
            let mut free = 15u8;
            for slot in 1..15u8 {
                if !used[slot as usize] {
                    free = slot;
                    break;
                }
            }
            for info in self.layers.iter_mut().skip(1) {
                let slot = info.priority & 0x0f;
                if info.priority >> 4 == group && slot < free {
                    info.priority = info.priority.wrapping_add(1);
                }
            }
        }
        if let Some(info) = self.layers.get_mut(layer) {
            info.priority = group << 4;
        }
    }
}

/// Audio banks addressed by the built-ins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bank {
    Se,
    Voc,
    Bgv,
}

/// The ADV text frame (`TXTINFO` in the engine).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextFrameState {
    /// Frame number selected by `proc_frame`.
    pub frame: u32,
    /// `proc_text` visibility.
    pub visible: bool,
    /// Speaker row of the parked message (`name` instruction,
    /// `save_temp->text.name`); `0` hides the label.
    pub name: i32,
    /// Text of the parked message (`text` instruction), with `%n` reference
    /// values already expanded. Inline markup is kept for the renderer.
    pub body: String,
    /// Face image id (`proc_face` argument 0).
    pub face: i32,
    /// Face expression (`proc_face` argument 1).
    pub face_param: i32,
    /// Voice ids of the pending line (`proc_cv`).
    pub voc: Vec<i32>,
    /// Reference values (`proc_vals`, `TXT_VAL_MAX` entries).
    pub vals: Vec<i32>,
    /// Extra line spacing (`proc_gap`).
    pub dx: i32,
    pub dy: i32,
    /// Flags of the next message (`save_temp->text.flag`): bit 0 marks a
    /// message that continues the previous backlog record, bit 1 stays set
    /// while the text block has not been reset by a page.
    pub flag: u8,
}

impl Default for TextFrameState {
    /// A new game starts on text frame 1: `init_save_data` of `lithium.c`
    /// sets `save_data->frame = 1`, the bottom panel, before the first
    /// script runs. Frame 0 is the full-screen layout a script selects
    /// explicitly, so an unset frame must not land there.
    fn default() -> Self {
        Self {
            frame: 1,
            visible: false,
            name: 0,
            body: String::new(),
            face: 0,
            face_param: 0,
            voc: Vec::new(),
            vals: Vec::new(),
            dx: 0,
            dy: 0,
            flag: 0,
        }
    }
}

/// One text history record (`TXTINFO` of `save_temp->log[]`).
///
/// The body is stored already expanded, which is what the native record
/// re-derives from `mess` + `val` when the backlog opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BacklogEntry {
    /// Scene the message belongs to (`save_temp->log[].scene`), for the
    /// record's replay button.
    pub scene: u32,
    /// Speaker row (`save_temp->log[].name`), `0` for narration.
    pub name: i32,
    /// Message id (`save_temp->log[].mess`), for the replay seek.
    pub mess: u32,
    /// Voice ids per track (`save_temp->log[].voc`).
    pub voc: Vec<i32>,
    /// Flags (`save_temp->log[].flag`): bit 0 marks a record that continues
    /// the previous one, `0` means the record may replay its scene.
    pub flag: u8,
    /// Reference values of the message (`save_temp->log[].val`), which the
    /// save image needs to re-expand the text on a restore.
    pub vals: Vec<i32>,
    /// Message text with the reference values expanded.
    pub body: String,
}

/// Size of the text history (`ADV_LOG_MAX` of `global.h`).
pub const ADV_LOG_MAX: usize = 256;

/// Persistent scene state.
#[derive(Debug, Clone, Default)]
pub struct SceneState {
    pub text: TextFrameState,
    pub bgm: Channel,
    pub amb: Channel,
    pub se: Vec<Channel>,
    pub voc: Vec<Channel>,
    pub bgv: Vec<Channel>,
    pub bgm_effect: i32,
    pub amb_effect: i32,
    pub se_effect: i32,
    pub voc_effect: i32,
    pub bgv_effect: i32,
    /// CG gallery unlocks (`proc_event`).
    pub unlocked_cgs: HashSet<u32>,
    /// Scene replay unlocks (`proc_scene`).
    pub unlocked_scenes: HashSet<u32>,
    /// Speaker / voice groups the player has heard (`proc_open_name`).
    pub open_names: HashSet<u32>,
    /// Place banner shown by `proc_place`.
    pub place: Option<PlaceBanner>,
    /// Scene title stored by `proc_title` (`save_temp->title`).
    pub title: String,
    /// Notice dialog shown by `proc_notice` (`notice_task` of `global.c`).
    pub notice: Option<NoticeBanner>,
    /// Auto-play mode (`proc_autoplay`).
    pub auto_play: i32,
    /// Script variables (`save_temp->var`).
    pub vars: Vec<i32>,
    /// Mode switch requested by the script (`proc_movie`, `proc_omake`).
    pub mode_request: Option<ModeRequest>,
    /// Choice menu shown by `proc_menu` (`adv/menu.inc`).
    pub menu: MenuState,
    /// Text history (`save_temp->log[]`, `message_log` of `adv/text.inc`).
    pub log: Vec<BacklogEntry>,
    /// Image layers of the ADV view.
    pub cg: GraphicsState,
}

impl SceneState {
    /// Read a script variable.
    pub fn var(&self, index: usize) -> i32 {
        self.vars.get(index).copied().unwrap_or(0)
    }

    /// Write a script variable.
    pub fn set_var(&mut self, index: usize, value: i32) {
        if self.vars.len() <= index {
            self.vars.resize(index + 1, 0);
        }
        self.vars[index] = value;
    }

    /// Multi-track bank of `bank`.
    pub fn bank_mut(&mut self, bank: Bank) -> &mut Vec<Channel> {
        match bank {
            Bank::Se => &mut self.se,
            Bank::Voc => &mut self.voc,
            Bank::Bgv => &mut self.bgv,
        }
    }

    /// Effect slot of a multi-track bank.
    pub fn bank_effect_mut(&mut self, bank: Bank) -> &mut i32 {
        match bank {
            Bank::Se => &mut self.se_effect,
            Bank::Voc => &mut self.voc_effect,
            Bank::Bgv => &mut self.bgv_effect,
        }
    }

    /// Channel `track` of a bank, growing the track list as the native engine
    /// does. A negative track means "every track", which the callers handle by
    /// iterating instead.
    pub fn channel_mut(&mut self, bank: Bank, track: i32) -> Option<&mut Channel> {
        if track < 0 {
            return None;
        }
        let track = track as usize;
        let tracks = self.bank_mut(bank);
        if tracks.len() <= track {
            tracks.resize(track + 1, Channel::default());
        }
        tracks.get_mut(track)
    }

    /// True when at least one channel of a bank is still playing.
    pub fn any_playing(&self, bank: Bank) -> bool {
        let tracks = match bank {
            Bank::Se => &self.se,
            Bank::Voc => &self.voc,
            Bank::Bgv => &self.bgv,
        };
        tracks.iter().any(|channel| channel.playing)
    }

    /// Stop every channel of a bank (`adv_*_stop` with a cleared track).
    pub fn stop_all(&mut self, bank: Bank) {
        for channel in self.bank_mut(bank) {
            channel.stop();
        }
    }

    /// Reset the text frame (`memset(&save_temp->text, 0, ...)`).
    ///
    /// The native text block is separate from `save_temp->frame`, so the
    /// selected frame survives the reset (`proc_frame` writes the frame and
    /// then clears the text block).
    pub fn reset_text(&mut self) {
        let frame = self.text.frame;
        self.text = TextFrameState::default();
        self.text.frame = frame;
    }

    /// Append one message to the text history (`message_log` of
    /// `adv/text.inc`).
    ///
    /// Records marked as continuations (flag bit 0) follow their record, so
    /// the oldest droppable record is the first one that starts a block. Once
    /// the history holds `ADV_LOG_MAX` entries, everything before that record
    /// is dropped.
    pub fn push_log(&mut self, entry: BacklogEntry) {
        if self.log.len() >= ADV_LOG_MAX {
            let drop = self
                .log
                .iter()
                .skip(1)
                .position(|record| record.flag == 0)
                .map(|at| at + 1)
                .unwrap_or(self.log.len());
            self.log.drain(..drop);
        }
        self.log.push(entry);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channels_grow_on_demand() {
        let mut scene = SceneState::default();
        assert!(scene.channel_mut(Bank::Se, 2).is_some());
        assert_eq!(scene.se.len(), 3);
        scene.channel_mut(Bank::Se, 2).unwrap().playing = true;
        assert!(scene.any_playing(Bank::Se));
        assert!(!scene.any_playing(Bank::Voc));
        scene.stop_all(Bank::Se);
        assert!(!scene.any_playing(Bank::Se));
    }

    #[test]
    fn negative_track_is_rejected() {
        let mut scene = SceneState::default();
        assert!(scene.channel_mut(Bank::Voc, -1).is_none());
        assert!(scene.voc.is_empty());
    }

    #[test]
    fn text_frame_resets() {
        let mut scene = SceneState::default();
        scene.text.face = 12;
        scene.text.voc.push(5);
        scene.text.frame = 0;
        scene.reset_text();
        // The cleared block forgets the message but keeps the selected frame,
        // as `save_temp->text` and `save_temp->frame` are separate.
        assert_eq!(scene.text, TextFrameState { frame: 0, ..TextFrameState::default() });
    }

    #[test]
    fn new_game_positions_follow_init_save_data() {
        let scene = SceneState::default();
        assert_eq!(scene.text.frame, 1);
        assert_eq!(scene.cg.position(0), (640, 360));
        assert_eq!(scene.cg.position(1), (320, 720));
        assert_eq!(scene.cg.position(2), (640, 720));
        assert_eq!(scene.cg.position(3), (960, 720));
        assert_eq!(scene.cg.position(8), (640, 360));
    }

    #[test]
    fn layer_params_follow_the_native_clamps() {
        let mut cg = GraphicsState::default();
        assert_eq!(cg.get_param(3, CV_ALPHA), 100);
        cg.set_param(3, CV_ALPHA, 150);
        cg.set_param(3, CV_ZX, -5);
        assert_eq!(cg.get_param(3, CV_ALPHA), 100);
        assert_eq!(cg.get_param(3, CV_ZX), 0);
        cg.set_param(3, CV_ID, 42);
        cg.init_layer(3);
        assert_eq!(cg.get_param(3, CV_ID), 0);
        assert_eq!(cg.get_param(3, CV_ALPHA), 100);
    }

    #[test]
    fn lsf_parts_are_addressable_by_image_id() {
        let mut cg = GraphicsState::default();
        cg.lsf_mut(7).unwrap()[12] = 3;
        assert_eq!(cg.lsf[7][12], 3);
        assert!(cg.lsf_mut(LSF_MAX as u32).is_none());
    }

    #[test]
    fn priority_slots_shift_like_the_native_layer_stack() {
        let mut cg = GraphicsState::default();
        // Layers 2 and 3 already hold group 1 in slots 0 and 1.
        cg.layers[2].id = 5;
        cg.layers[2].priority = 1 << 4;
        cg.layers[3].id = 6;
        cg.layers[3].priority = (1 << 4) | 1;
        cg.place_priority(4, 1);
        assert_eq!(cg.layers[4].priority, 1 << 4);
        assert_eq!(cg.layers[2].priority, (1 << 4) | 1);
        assert_eq!(cg.layers[3].priority, (1 << 4) | 2);
    }

    #[test]
    fn script_variables_default_to_zero() {
        let mut scene = SceneState::default();
        assert_eq!(scene.var(VAR_MULTI_CHAR), 0);
        scene.set_var(VAR_MULTI_CHAR, 1);
        assert_eq!(scene.var(VAR_MULTI_CHAR), 1);
        assert_eq!(scene.var(VAR_MAX + 5), 0);
    }

    #[test]
    fn volume_is_clamped_to_percent() {
        let channel = Channel::playing(7, true, 250, 0);
        assert_eq!(channel.volume, 100);
    }

    #[test]
    fn queued_keyframes_resolve_to_their_last_value() {
        let mut layer = LayerState {
            x: 640,
            y: 360,
            zoom_x: 100,
            zoom_y: 100,
            alpha: 100,
            ..LayerState::default()
        };
        layer.path.push(PathKey {
            time: 100,
            def_flag: 0b010001,
            rel_flag: 0b000001,
            param: [0, 0, 0, 0, 0, 0],
        });
        let mut key = PathKey {
            time: 100,
            def_flag: 0b000101,
            ..PathKey::default()
        };
        key.param[0] = 320;
        key.param[2] = 150;
        layer.path.push(key);

        let resolved = layer.resolved();
        assert_eq!(resolved.x, 320);
        assert_eq!(resolved.y, 360);
        assert_eq!(resolved.zoom_x, 150);
        assert_eq!(resolved.rotation, 0);
        assert_eq!(resolved.alpha, 100);
        assert!(resolved.path.is_empty());
        // The stored layer keeps its own values for later transitions.
        assert_eq!(layer.x, 640);
        assert!(!layer.path.is_empty());
    }

    #[test]
    fn queued_paths_stay_invisible_until_trans_starts() {
        let mut graphics = GraphicsState::default();
        graphics.layers[1].x = 640;
        graphics.layers[1].path.push(PathKey {
            time: 100,
            def_flag: 1,
            param: [320, 0, 0, 0, 0, 0],
            ..PathKey::default()
        });
        let shown = graphics.resolved_layer(1);
        assert_eq!(shown.x, 640);
        assert!(shown.path.is_empty());
        // The queue itself remains available for `proc_trans`.
        assert_eq!(graphics.layers[1].path.len(), 1);
    }

    /// `kf_getkey` with two keys: `KF_LINEAR`.
    #[test]
    fn trans_two_keys_interpolate_linearly() {
        let track = LayerTrans {
            keys: vec![
                vec![(0.0, 0.0), (1.0, 100.0)],
                vec![(0.0, 360.0), (1.0, 260.0)],
            ],
            total_ms: 1000,
            elapsed_ms: 0,
        };
        assert_eq!(track.value_at(0, 0), Some(0.0));
        assert_eq!(track.value_at(0, 500), Some(50.0));
        assert_eq!(track.value_at(0, 1000), Some(100.0));
        // `min(tick, total)`: past the end the value holds.
        assert_eq!(track.value_at(0, 5000), Some(100.0));
        assert_eq!(track.value_at(1, 500), Some(310.0));
    }

    /// `KF_TCB` with three keys: the cardinal spline passes through every
    /// key and starts with zero slope from the first segment's clamp.
    #[test]
    fn trans_tcb_runs_through_the_keys() {
        let track = LayerTrans {
            keys: vec![vec![(0.0, 0.0), (0.5, 100.0), (1.0, 100.0)]],
            total_ms: 1000,
            elapsed_ms: 0,
        };
        // Segment boundaries hit the keys exactly.
        assert_eq!(track.value_at(0, 0), Some(0.0));
        assert!((track.value_at(0, 500).unwrap() - 100.0).abs() < 0.01);
        assert_eq!(track.value_at(0, 1000), Some(100.0));
        // Half way into the first segment the cardinal spline is near the
        // midpoint but not linear (it eases through the clamped tangent).
        let mid = track.value_at(0, 250).unwrap();
        assert!((mid - 50.0).abs() < 20.0, "mid {mid}");
    }

    /// `proc_trans` drives `resolved_layer`: the layer parameters already
    /// hold the end values while the overlay interpolates from the start.
    #[test]
    fn resolved_layer_overlays_the_live_interpolation() {
        let mut graphics = GraphicsState::default();
        graphics.layers[1].id = 7;
        graphics.layers[1].x = 900; // the end value proc_trans parked
        graphics.trans[1] = Some(LayerTrans {
            keys: vec![vec![(0.0, 0.0), (1.0, 900.0)]],
            total_ms: 1000,
            elapsed_ms: 250,
        });
        let live = graphics.resolved_layer(1);
        assert_eq!(live.x, 225);
        // Another layer without a track shows its own end state.
        graphics.layers[2].id = 8;
        graphics.layers[2].x = 320;
        assert_eq!(graphics.resolved_layer(2).x, 320);
        // Once the track expires the end state shows.
        graphics.trans[1].as_mut().unwrap().elapsed_ms = 1000;
        graphics.tick_trans(16);
        assert!(graphics.trans[1].is_none());
        assert_eq!(graphics.resolved_layer(1).x, 900);
    }

    /// `tick_trans` writes the interpolated values into the live layer
    /// parameters (`progress_trans_key`), so `proc_cg_get` and renders agree.
    #[test]
    fn tick_trans_updates_live_layer_parameters() {
        let mut graphics = GraphicsState::default();
        graphics.layers[1].id = 7;
        graphics.layers[1].x = 900; // the end value proc_trans parked
        graphics.trans[1] = Some(LayerTrans {
            keys: vec![vec![(0.0, 0.0), (1.0, 900.0)]],
            total_ms: 1000,
            elapsed_ms: 0,
        });
        graphics.tick_trans(250);
        assert_eq!(graphics.layers[1].x, 225);
        assert_eq!(graphics.resolved_layer(1).x, 225);
        graphics.tick_trans(750);
        assert_eq!(graphics.layers[1].x, 900);
        assert!(graphics.trans[1].is_none());
    }

    /// The notice timeline: 200 ms zoomed fade in, hold, 200 ms fade out.
    #[test]
    fn notice_banner_runs_the_native_timeline() {
        let mut banner = NoticeBanner {
            text: "テスト".into(),
            hold_ms: 500,
            elapsed_ms: 0,
        };
        assert_eq!(banner.total_ms(), 200 + 500 + 200);
        assert_eq!(banner.level_at(), 0);
        assert!((banner.zoom_at() - 1.5).abs() < 1e-6);
        banner.elapsed_ms = 100;
        assert_eq!(banner.level_at(), 128);
        // `lerp(1.5, 1.0, ease_out_pow(0.5))` = `1.5 - 0.5 * 0.75`.
        assert!((banner.zoom_at() - 1.125).abs() < 1e-6);
        banner.elapsed_ms = 300; // in the hold
        assert_eq!(banner.level_at(), 255);
        assert!((banner.zoom_at() - 1.0).abs() < 1e-6);
        banner.elapsed_ms = 200 + 500 + 100;
        assert!(banner.level_at() < 255);
        banner.elapsed_ms = 200 + 500 + 200;
        assert_eq!(banner.level_at(), 0);
        assert!(banner.finished());
    }

    #[test]
    fn an_indefinite_notice_does_not_overflow_its_timeline() {
        let banner = NoticeBanner {
            text: "wait".into(),
            hold_ms: 0x7fff_ffff,
            elapsed_ms: 0x7fff_ffff,
        };
        assert!(!banner.finished());
        assert_eq!(banner.level_at(), 255);
    }

    /// The place banner: 500 ms slide in, hold, fade out in the last 500 ms.
    #[test]
    fn place_banner_slides_and_fades() {
        let mut banner = PlaceBanner {
            id: 3,
            elapsed_ms: 0,
        };
        assert_eq!(banner.total_ms(), 500 + 2500);
        assert!((banner.x_at() + 50.0).abs() < 1e-6);
        assert_eq!(banner.level_at(), 0);
        banner.elapsed_ms = 250;
        assert!((banner.x_at() + 25.0).abs() < 1e-6);
        assert!(banner.level_at() > 0 && banner.level_at() < 255);
        banner.elapsed_ms = 600;
        assert!((banner.x_at()).abs() < 1e-6);
        assert_eq!(banner.level_at(), 255);
        banner.elapsed_ms = 2500 + 250;
        assert!(banner.level_at() < 255);
        banner.elapsed_ms = 2500 + 500;
        assert_eq!(banner.level_at(), 0);
        assert!(banner.finished());
    }
}
