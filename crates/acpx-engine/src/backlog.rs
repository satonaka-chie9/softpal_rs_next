//! Backlog screen (`adv/backlog.inc`).
//!
//! The native engine opens this overlay when the player rolls the wheel up in
//! the ADV scene (the control task sees `gms.z > 0` and selects `CB_LOG`) or
//! activates the control bar's `CB_LOG` button. `adv_log_task` pauses the
//! normal-priority tasks, builds the screen and fades it in over 300 ms:
//!
//! ```text
//! case 0: task_pause_prio(TP_NORMAL_MASK); init_backlog(); blend_effect(200)
//! case 1: sp_chg_level(every element, lerp(0, 255, tick / 300))
//! case 2: poll ev_log_jump / ev_log_speak / ev_log_save / ev_log_spin /
//!         ev_log_end / ev_log_bar / ev_log_back, the wheel and scroll keys
//! case 3: fade the elements back out over 300 ms
//! case 4: free_backlog(); blend_effect(100)
//! case -1: task_resume_prio(TP_NORMAL_MASK); end
//! ```
//!
//! ## Geometry (from `init_adv_log` and `init_backlog`)
//!
//! * Records stack from `log_height = 43`; every record is `LOG_W = 1144` px
//!   wide and advances the stack by `height - 30`, so neighbouring records
//!   overlap by the lower half of the 44 px line image. The stack ends 112 px
//!   before `log_height`.
//! * A record's text block is measured with the 24 px font at a 48 px line
//!   pitch (24 glyph + 12 ruby + 12 ruby space) and a `24*34 = 816` px wrap
//!   width; the measured height is `lines * 48 - 13`. The record adds a 10 px
//!   pad, the speaker row (`24 + 2`) and a 33 px bottom margin. A record
//!   whose speaker has a portrait is at least 166 px tall so the 83 px face
//!   fits. The release build reserves no height for the replay button (only
//!   the debug build does), so it may overlap the row above, like the native.
//! * Body text starts at `margin_left = 274`; a message that does not open
//!   with a bracket indents every line by 24. The speaker label is drawn at
//!   `274` in the speaker color, the portrait at `(40 .. 123, cy-83 .. cy)`.
//! * The 48 px buttons hang at anchor x 241 (screen x 217..265), stacked
//!   around `cy = (height - 33) / 2`: the replay button (`RC(268,48)`) on
//!   records that start a block (`flag == 0`), the voice button
//!   (`RC(220,48)`) on records with a voice, and the favorite-voice star
//!   (`RC(220,240)`) when the speaker has a voice group.
//! * The scroll column sits at x 1214: the page arrows (`RC(114|167,40)`) at
//!   y 67 / 563, the repeat arrows (`RC(114|167,200)`) at y 107 / 523, the
//!   39x380 track at `(1195,145)` and its 25 px thumb at `(1202,157+off)`
//!   whose height is `6 + 350*720/log_height`. The BACK button is the
//!   102x48 cell of `sys\common\sys_back.png` anchored at `(1209,688)`.
//! * Everything fades with one 0..255 level; the background is the current
//!   scene converted to grayscale, blurred twice, soft-lit with the single
//!   dark pixel `log_parts.png` keeps at `(114,368)` and covered by the
//!   semi-transparent `log_bg.png` smoke.
//!
//! The port implements the screen, the scrolling (wheel, keys, arrows, bar
//! drag) and the voice replay button. The replay button's scene seek and the
//! favorite-voice star still need the native scene snapshots and
//! `ext/voice.c`, so they report themselves like the other screens' missing
//! actions.

use std::collections::HashMap;
use std::collections::VecDeque;

use crate::names::NameTable;
use crate::raster::{self, Canvas, GlyphLibrary, Image, Rect};
use crate::scene::BacklogEntry;

/// `LOG_W`: width of one record image.
pub const LOG_WIDTH: f32 = 1144.0;
/// `LOG_H`: height of the backlog view.
pub const LOG_HEIGHT: f32 = 720.0;
/// `LOG_MAX`: records the screen keeps as sprites at once.
const LOG_MAX: usize = 32;
/// First record top (`log_height = 43` before the stack builds).
const STACK_TOP: i32 = 43;
/// Bottom margin after the last record (`log_height += 112`).
const STACK_BOTTOM_MARGIN: i32 = 112;
/// Pitch of one backlog text line (24 glyph + 12 ruby + 12 ruby space).
const LINE_PITCH: i64 = 48;
/// Height the record keeps under the text block: the native measures
/// `lines*48 - 13` for the block and adds `10 + 33 - 30` around it, so the
/// per-line advance comes out as exactly 48 px.
const BLOCK_TRIM: i64 = 13;
/// Text pad under the measured block (`bottom += 6 + 4`).
const BLOCK_PAD: i32 = 10;
/// Bottom margin of one record (`bottom += 33`).
const RECORD_MARGIN: i32 = 33;
/// Overlap between neighbouring records (`log_height += height - 30`).
const RECORD_OVERLAP: i32 = 30;
/// Speaker row height (`24 + 2`).
const NAME_ROW: i64 = 26;
/// Minimum record height when the speaker has a portrait.
const FACE_MIN_HEIGHT: i32 = 166;
/// Body left edge (`mess.margin_left = 274`).
const MARGIN_LEFT: f32 = 274.0;
/// Text wrap width (`mess.width = 24*34`).
const TEXT_WIDTH: i64 = 24 * 34;
/// Left inset of a message that does not start with a bracket
/// (`mess.x = mess.indent = 24`).
const INDENT: i64 = 24;
/// Face size (`sp_defc(..., 83, 83, ...)`).
const FACE_SIZE: f32 = 83.0;
/// Left edge of the portrait (anchor `123` minus the face size).
const FACE_LEFT: f32 = 40.0;
/// Button anchor x (`sp_defc(17, ..., 241, cy, ..., 24, 24, ...)`).
const BUTTON_ANCHOR_X: f32 = 241.0;
/// Button size.
const BUTTON_SIZE: f32 = 48.0;
/// Scroll step of the wheel, the arrows and the spin buttons (48 px).
const SCROLL_STEP: i32 = 48;
/// Fade time of the whole screen (the phase 1/3 element lerp runs 300 ms).
pub const FADE_MS: f32 = 300.0;
/// Delay before a held scroll key or arrow repeats (`time = getcount + 500`).
const REPEAT_DELAY_MS: f32 = 500.0;
/// Repeat rate of a held scroll key or arrow (`time = getcount + 50`).
const REPEAT_RATE_MS: f32 = 50.0;
/// Zoom of a pressed button (`spr_zoom_play(..., 57344, ...)` = 0.875).
const PRESS_ZOOM: f32 = 0.875;
/// Duration of the press zoom (`spr_zoom_play(..., 80)`).
const PRESS_ZOOM_MS: f32 = 80.0;

/// Source cells of the parts sheet (`log_parts.png`).
mod parts {
    /// Replay button of a record (`RC(268,48,48,48)`, state rows of 48).
    pub const JUMP: (f32, f32) = (268.0, 48.0);
    /// Voice replay button (`RC(220,48,48,48)`).
    pub const SPEAK: (f32, f32) = (220.0, 48.0);
    /// Favorite-voice star (`RC(220,240,48,48)`).
    pub const SAVE: (f32, f32) = (220.0, 240.0);
    /// Page-scroll arrows, outlined style (`RC(114,40,53,40)`, rows of 40).
    pub const END_UP: (f32, f32) = (114.0, 40.0);
    pub const END_DOWN: (f32, f32) = (167.0, 40.0);
    /// Repeat-scroll arrows, flat style (`RC(114,200,53,40)`).
    pub const SPIN_UP: (f32, f32) = (114.0, 200.0);
    pub const SPIN_DOWN: (f32, f32) = (167.0, 200.0);
    /// Track of the scrollbar (`RC(0,0,39,380)`).
    pub const BAR_TRACK: (f32, f32) = (0.0, 0.0);
    /// Thumb of the scrollbar (`RC(39,12,25,356)`); the hover state picks the
    /// next 25 px column (`sp_pat_dx(sp_log_bar[1], 1)`).
    pub const BAR_THUMB_X: f32 = 39.0;
    pub const BAR_THUMB_Y: f32 = 12.0;
    pub const BAR_THUMB_W: f32 = 25.0;
}

/// Scroll column geometry (`init_backlog`).
mod column {
    /// Track sprite (`sp_defc(18, ..., 1214, 160, ..., 19, 15, ...)`).
    pub const TRACK_POS: (f32, f32) = (1195.0, 145.0);
    pub const TRACK_SIZE: (f32, f32) = (39.0, 380.0);
    /// Thumb travel inside the track (`356` minus the thumb height).
    pub const THUMB_TRAVEL: f32 = 356.0;
    /// Thumb top at scroll position 0 (`anchor 160 + 3 - 6`).
    pub const THUMB_TOP: f32 = 157.0;
    /// Page-up arrow (`sp_defc(18, ..., 1214, 87, ..., 27, 20, ...)`).
    pub const END_UP: (f32, f32) = (1187.0, 67.0);
    /// Repeat-scroll up arrow (`1214, 127`).
    pub const SPIN_UP: (f32, f32) = (1187.0, 107.0);
    /// Repeat-scroll down arrow (`1214, 543`).
    pub const SPIN_DOWN: (f32, f32) = (1187.0, 523.0);
    /// Page-down arrow (`1214, 583`).
    pub const END_DOWN: (f32, f32) = (1187.0, 563.0);
    pub const ARROW_SIZE: (f32, f32) = (53.0, 40.0);
}

/// BACK button rect (`sp_defc(19, ..., 1209, 688, ..., 51, 24, ...)`).
const BACK_RECT: (f32, f32, f32, f32) = (1158.0, 664.0, 102.0, 48.0);

/// The soft-light tint `init_backlog` blits over the grayscale scene
/// (`gblit(..., RC(114,368,1,1), SOFTLIGHT(255), 0)` of `log_parts.png`).
const SOFTLIGHT_TINT: [u8; 3] = [31, 19, 4];

/// Asset paths inside `gfx.bin`.
pub const LOG_BG_ASSET: &str = "sys\\adv\\log_bg.png";
pub const LOG_LINE_ASSET: &str = "sys\\adv\\log_line.png";
pub const LOG_PARTS_ASSET: &str = "sys\\adv\\log_parts.png";
pub const LOG_BACK_ASSET: &str = "sys\\common\\sys_back.png";

/// Sheets the screen draws with.
#[derive(Default)]
pub struct BacklogAssets<'a> {
    /// `sys\adv\log_bg.png`, the smoke layer of the background.
    pub bg: Option<&'a Image>,
    /// `sys\adv\log_line.png`, the scratch line under every record.
    pub line: Option<&'a Image>,
    /// `sys\adv\log_parts.png`, buttons, arrows and scrollbar.
    pub parts: Option<&'a Image>,
    /// `sys\common\sys_back.png`, the BACK button.
    pub back: Option<&'a Image>,
    /// `sys\common\notice_frame.png` of the replay dialog.
    pub confirm_frame: Option<&'a Image>,
    /// `sys\common\confirm_parts.png` of the replay dialog.
    pub confirm_parts: Option<&'a Image>,
    /// `loc_text(LT_CHK_JUMP_SCENE)` question of the dialog.
    pub confirm_question: &'a str,
}

/// Sounds the task asks the host to play.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BacklogSound {
    /// `SNDPLAY(SND_CURSOR)` on `EV_ENTER`.
    Cursor,
    /// `SNDPLAY(SND_CLICK)` on `EV_LB_DOWN` (replay, star, arrows).
    Click,
    /// `SNDPLAY(SND_CANCEL)` when the screen closes.
    Cancel,
}

/// What the host has to run for the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BacklogAction {
    /// The replay of record `usize` was confirmed and the screen closed: the
    /// host restores the record's scene snapshot and seeks to its message.
    Jump(usize),
    /// The favorite-voice star of record `usize` was clicked. The favorite
    /// list lives in `ext/voice.c`, which the port does not implement yet.
    VoiceSave(usize),
}

/// One step of the voice replay queue (`voc_queue_task`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplayStep {
    /// Stop the running voices, then start this group (task case 0).
    Restart(Vec<i32>),
    /// The previous group finished; start this one (case 1).
    Next(Vec<i32>),
    /// The queue ended (case -1): stop the voices.
    Stop,
}

/// Element the pointer is over (`EV_CHECK` of the event handlers).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Hotspot {
    /// Replay button of the visible record `usize`.
    Jump(usize),
    /// Voice button of the visible record `usize`.
    Speak(usize),
    /// Favorite-voice star of the visible record `usize`.
    Save(usize),
    /// Page-up / page-down arrows (`ev_log_end`).
    EndUp,
    EndDown,
    /// Repeat-scroll up / down arrows (`ev_log_spin`).
    SpinUp,
    SpinDown,
    /// The scrollbar: page above the thumb, page below, or drag.
    BarAbove,
    BarBelow,
    BarThumb,
    /// The BACK button (`ev_log_back`).
    Back,
}

impl Hotspot {
    /// Whether this hotspot zooms on press (`spr_zoom_play`).
    fn zooms(self) -> bool {
        !matches!(self, Hotspot::Back | Hotspot::BarThumb)
    }
}

/// One laid-out record (`init_adv_log`).
#[derive(Debug, Clone)]
struct Record {
    /// Top of the record inside the stacked view (`rc_move`).
    top: i32,
    /// Full record height, including the 33 px margin.
    height: i32,
    /// Top of the text block inside the record (`log_offset`).
    offset: i32,
    /// Speaker label and color, when the row has a display name.
    label: Option<(String, [u8; 4])>,
    /// Portrait file of the speaker (`face\log\<face>.png`).
    face: Option<String>,
    /// Wrapped body lines, markup stripped.
    lines: Vec<String>,
    /// Left inset of every line (0 for a bracket-opening message).
    indent: i64,
    /// Voice ids of the whole record group, in message order.
    voc: Vec<i32>,
    /// The replay button shows on records that start a block (`flag == 0`).
    has_jump: bool,
    /// The voice button shows when any message of the group has a voice.
    has_voice: bool,
    /// The favorite star shows when the speaker has a voice group.
    has_save: bool,
}

/// The backlog screen.
#[derive(Debug, Clone, Default)]
pub struct Backlog {
    /// The screen is on display (fading in, active or fading out).
    open: bool,
    /// `task->phase 3`: fading out before the task ends.
    closing: bool,
    /// Fade clock in milliseconds, 0..=`FADE_MS`.
    fade_ms: f32,
    /// Laid-out records (`init_adv_log`).
    records: Vec<Record>,
    /// Total stacked height (`log_height`), including the bottom margin.
    log_height: i32,
    /// Scroll position (`log_y`).
    log_y: i32,
    /// Index of the first record that intersects the view.
    view_first: usize,
    /// Index past the last record that intersects the view.
    view_end: usize,
    /// Element under the pointer.
    hover: Option<Hotspot>,
    /// Element holding the left button.
    pressed: Option<Hotspot>,
    /// Pointer position the press started at, for the bar drag.
    press_point: (f32, f32),
    /// Scroll position the bar drag started at.
    drag_log_y: i32,
    /// Touch pan in progress: the touch started on no element, so the drag
    /// scrolls the stack (`(start y, start scroll)`). Desktop input never
    /// sets it, which keeps the native mouse behaviour untouched.
    touch_pan: Option<(f32, i32)>,
    /// Remaining delay of the held scroll key / arrow, then the repeat rate.
    repeat_ms: f32,
    /// The held scroll key or arrow.
    repeat_key: Option<ScrollKey>,
    /// Button the zoom animation belongs to.
    zoom_hotspot: Option<Hotspot>,
    /// Zoom clock, 0..=`PRESS_ZOOM_MS`.
    zoom_ms: f32,
    /// The zoom runs back up after a release.
    zoom_release: bool,
    /// Remaining voice groups of the replay (`voc_queue`).
    replay: VecDeque<Vec<i32>>,
    /// A replay was requested and restarts the voices.
    replay_restart: bool,
    /// Actions the host has to run.
    actions: Vec<BacklogAction>,
    /// Sounds the host has to play.
    sounds: Vec<BacklogSound>,
    /// `confirm_id(YN_LOG_JUMP)` of `log_jump_task`: the record whose replay
    /// button was pressed and still waits for the YES / NO answer.
    confirm: Option<usize>,
    /// YES (true) or NO (false) button under the pointer in the dialog.
    confirm_hover: Option<bool>,
    /// Button the pointer holds down in the dialog.
    confirm_pressed: Option<bool>,
    /// Record a YES armed for the scene seek. The seek runs when the screen
    /// closes, like the native `log_jump` variable the resumed ADV control
    /// task consumes after `adv_log_task` ends.
    pending_jump: Option<usize>,
    /// Processed background (`BT_LOG_BG`), built once per open.
    backdrop: Option<Image>,
    /// Rendered record images (`log_text[]`), keyed by record index.
    record_cache: HashMap<usize, Image>,
    /// Decoded portraits (`log_face[]`), keyed by file name.
    face_cache: HashMap<String, Option<Image>>,
}

/// A held scroll key (`adv_log_task` case 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScrollKey {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
}

impl ScrollKey {
    /// Scroll step of one press (`KEY_UP/DOWN` 48, `KEY_PREV/NEXT` a page,
    /// `KEY_HOME/END` the whole stack, clamped on arrival).
    fn step(self) -> i32 {
        match self {
            ScrollKey::Up => -SCROLL_STEP,
            ScrollKey::Down => SCROLL_STEP,
            ScrollKey::PageUp => -LOG_HEIGHT as i32,
            ScrollKey::PageDown => LOG_HEIGHT as i32,
            ScrollKey::Home => i32::MIN / 2,
            ScrollKey::End => i32::MAX / 2,
        }
    }
}

impl Backlog {
    /// Whether the screen is on display.
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Current element fade level, 0..=255 (`sp_chg_level` of phase 1/3).
    pub fn level(&self) -> u8 {
        let t = (self.fade_ms / FADE_MS).clamp(0.0, 1.0);
        (t * 255.0).round() as u8
    }

    /// Scroll position (`log_y`), for diagnostics.
    pub fn scroll_y(&self) -> i32 {
        self.log_y
    }

    /// Total content height (`log_height`), for diagnostics.
    pub fn content_height(&self) -> i32 {
        self.log_height
    }

    /// Element under the pointer, for diagnostics.
    pub fn hovered(&self) -> Option<Hotspot> {
        self.hover
    }

    /// Whether the background still has to be captured from the scene.
    pub fn needs_backdrop(&self) -> bool {
        self.open && self.backdrop.is_none()
    }

    /// Portrait file names of the visible records that still need a decode,
    /// so the host can read them ahead of the draw call.
    pub fn pending_faces(&self) -> Vec<String> {
        (self.view_first..self.view_end)
            .filter_map(|index| self.records.get(index).and_then(|record| record.face.clone()))
            .filter(|face| !self.face_cache.contains_key(face))
            .collect()
    }

    /// Install the processed background the engine captured.
    pub fn set_backdrop(&mut self, image: Image) {
        self.backdrop = Some(image);
    }

    /// `init_backlog` + `init_adv_log`: lay the records out and open at the
    /// newest message (`update_adv_log(log_height - LOG_H)`).
    ///
    /// `names` is the speaker registry, which contributes the label text, the
    /// portrait file and the voice group of every record.
    pub fn open(&mut self, log: &[BacklogEntry], names: &NameTable) {
        self.open = true;
        self.closing = false;
        self.fade_ms = 0.0;
        self.hover = None;
        self.pressed = None;
        self.touch_pan = None;
        self.zoom_hotspot = None;
        self.zoom_release = false;
        self.repeat_key = None;
        self.repeat_ms = 0.0;
        self.replay.clear();
        self.replay_restart = false;
        self.actions.clear();
        self.sounds.clear();
        self.confirm = None;
        self.confirm_hover = None;
        self.confirm_pressed = None;
        self.pending_jump = None;
        self.backdrop = None;
        self.record_cache.clear();
        self.face_cache.clear();
        self.view_first = 0;
        self.view_end = 0;

        self.records.clear();
        self.log_height = STACK_TOP;
        let mut index = 0usize;
        while index < log.len() {
            // `init_adv_log`: one record joins every following entry that
            // carries the continuation flag.
            let first = index;
            let mut voice = false;
            let mut body = String::new();
            loop {
                let entry = &log[index];
                if entry.voc.iter().any(|id| *id > 0) {
                    voice = true;
                }
                body.push_str(&entry.body);
                index += 1;
                if index >= log.len() || log[index].flag & 0x01 == 0 {
                    break;
                }
            }
            let speaker = names.get(log[first].name);
            let label = speaker
                .map(|entry| (entry.text.clone(), rgb_to_rgba(entry.color)))
                .filter(|(text, _)| !text.is_empty());
            let face = speaker
                .map(|entry| entry.face.clone())
                .filter(|face| !face.is_empty());
            let group = speaker.map(|entry| entry.group).unwrap_or(u32::MAX);

            // Wrap the body once; the layout height follows from the lines.
            let indent = match raster::strip_adv_markup(&body).chars().next() {
                Some(ch) if raster::is_opening_bracket(ch) => 0,
                _ => INDENT,
            };
            let lines = wrap_body(&body, TEXT_WIDTH - indent);
            let block_height = (lines.len() as i64 * LINE_PITCH - BLOCK_TRIM).max(0) as i32;

            // Measured block + pad, speaker row, portrait reserve.
            let mut content = block_height + BLOCK_PAD;
            if label.is_some() {
                content += NAME_ROW as i32;
            }
            if face.is_some() && content < FACE_MIN_HEIGHT {
                content = FACE_MIN_HEIGHT;
            }
            // The voice buttons reserve their cell stack; the release build
            // reserves nothing for the replay button (debug only), so a
            // one-line record keeps its text height and the replay button
            // overlaps the row above, like the native screen.
            let mut reserve = 0;
            if voice {
                reserve += if group < 10 { 2 } else { 1 };
            }
            if content < reserve * 48 {
                content = reserve * 48;
            }
            let offset = (content - block_height) / 2;
            let height = content + RECORD_MARGIN;
            let top = self.log_height;
            self.log_height = self.log_height.saturating_add(height - RECORD_OVERLAP);

            // The replay queue of the speak button covers the whole group.
            let voc = log[first..index]
                .iter()
                .flat_map(|entry| entry.voc.iter().copied())
                .filter(|id| *id > 0)
                .collect();

            self.records.push(Record {
                top,
                height,
                offset,
                label,
                face,
                lines,
                indent,
                voc,
                has_jump: log[first].flag == 0,
                has_voice: voice,
                has_save: voice && group < 10,
            });
        }
        self.log_height += STACK_BOTTOM_MARGIN;

        // `update_adv_log(log_height - LOG_H)`: open on the newest message.
        self.log_y = (self.log_height - LOG_HEIGHT as i32).clamp(0, self.log_height);
        self.update_view();
    }

    /// `task->phase -1` / `free_backlog`: drop the screen state.
    fn finish(&mut self) {
        self.open = false;
        self.closing = false;
        self.fade_ms = 0.0;
        self.hover = None;
        self.pressed = None;
        self.touch_pan = None;
        self.zoom_hotspot = None;
        self.repeat_key = None;
        self.replay.clear();
        self.replay_restart = false;
        self.confirm = None;
        self.confirm_hover = None;
        self.confirm_pressed = None;
        self.backdrop = None;
        self.record_cache.clear();
        self.face_cache.clear();
        self.view_first = 0;
        self.view_end = 0;
        // A confirmed replay runs now, when the resumed ADV control task
        // would see `log_jump != 0` (`text.inc` CB_LOG case 1).
        if let Some(record) = self.pending_jump.take() {
            self.actions.push(BacklogAction::Jump(record));
        }
    }

    /// Close the screen the way the BACK button and the close keys do.
    pub fn close(&mut self) {
        if !self.open || self.closing {
            return;
        }
        self.sounds.push(BacklogSound::Cancel);
        self.closing = true;
        self.hover = None;
        self.pressed = None;
        self.touch_pan = None;
        self.repeat_key = None;
    }

    /// Advance the fade clock and the held-key / arrow repeat.
    pub fn tick(&mut self, dt_ms: f32) {
        if !self.open {
            return;
        }
        if self.closing {
            self.fade_ms = (self.fade_ms - dt_ms).max(0.0);
            if self.fade_ms <= 0.0 {
                self.finish();
            }
            return;
        }
        // The dialog suspends the screen's interactions, like `confirm_id`
        // suspends the native task.
        if self.confirm.is_some() {
            self.fade_ms = (self.fade_ms + dt_ms).min(FADE_MS);
            return;
        }
        self.fade_ms = (self.fade_ms + dt_ms).min(FADE_MS);

        // The press zoom runs on its own clock.
        self.zoom_ms = (self.zoom_ms + dt_ms).min(PRESS_ZOOM_MS);

        // Held scroll keys and arrows repeat after 500 ms, then every 50 ms.
        if let Some(key) = self.repeat_key {
            self.repeat_ms -= dt_ms;
            if self.repeat_ms <= 0.0 {
                self.repeat_ms += REPEAT_RATE_MS;
                self.scroll_by(key.step());
            }
        }
    }

    /// `update_adv_log`: recompute the visible record range for `log_y`.
    fn update_view(&mut self) {
        let bottom = self.log_y;
        let top = self.log_y + LOG_HEIGHT as i32;
        self.view_first = self
            .records
            .iter()
            .position(|record| record.top + record.height > bottom)
            .unwrap_or(self.records.len());
        self.view_end = self.view_first;
        for (index, record) in self.records.iter().enumerate().skip(self.view_first) {
            if record.top >= top || self.view_end - self.view_first >= LOG_MAX {
                break;
            }
            self.view_end = index + 1;
        }
    }

    /// Scroll to `new_y` (`update_adv_log` clamps and ignores no-ops).
    fn scroll_to(&mut self, new_y: i32) {
        if !self.open || self.closing {
            return;
        }
        let max = (self.log_height - LOG_HEIGHT as i32).max(0);
        let new_y = new_y.clamp(0, max);
        if new_y == self.log_y {
            return;
        }
        self.log_y = new_y;
        self.update_view();
    }

    /// Scroll by `delta` pixels.
    fn scroll_by(&mut self, delta: i32) {
        self.scroll_to(self.log_y.saturating_add(delta));
    }

    /// Wheel input: one 48 px step per frame while the accumulated delta is
    /// non-zero (`gms.z > 0` scrolls up, `< 0` down).
    pub fn wheel(&mut self, amount: f32) {
        if !self.open || self.closing || amount == 0.0 {
            return;
        }
        if self.confirm.is_some() {
            return;
        }
        if amount > 0.0 {
            self.scroll_by(-SCROLL_STEP);
        } else {
            self.scroll_by(SCROLL_STEP);
        }
    }

    /// Keyboard input of phase 2: `is_push(KEY_ESC|KEY_RET|KEY_BACK)` closes,
    /// the scroll keys move (with the native repeat).
    pub fn key(&mut self, key: crate::input::KeyCode) {
        use winit::keyboard::KeyCode as WinitKeyCode;
        if !self.open || self.closing {
            return;
        }
        if self.confirm.is_some() {
            // The dialog answers on its buttons; Escape cancels it.
            if key.0 == WinitKeyCode::Escape {
                self.answer(false);
            }
            return;
        }
        let scroll = match key.0 {
            WinitKeyCode::Escape | WinitKeyCode::Enter | WinitKeyCode::Backspace => {
                self.close();
                return;
            }
            WinitKeyCode::ArrowUp => Some(ScrollKey::Up),
            WinitKeyCode::ArrowDown => Some(ScrollKey::Down),
            WinitKeyCode::PageUp => Some(ScrollKey::PageUp),
            WinitKeyCode::PageDown => Some(ScrollKey::PageDown),
            WinitKeyCode::Home => Some(ScrollKey::Home),
            WinitKeyCode::End => Some(ScrollKey::End),
            _ => None,
        };
        match scroll {
            Some(key) => {
                self.repeat_key = Some(key);
                self.repeat_ms = REPEAT_DELAY_MS;
                self.scroll_by(key.step());
            }
            None => self.repeat_key = None,
        }
    }

    /// Keyboard release stops the repeat (`press_key & key` gating).
    pub fn key_up(&mut self, key: crate::input::KeyCode) {
        use winit::keyboard::KeyCode as WinitKeyCode;
        if matches!(
            key.0,
            WinitKeyCode::ArrowUp
                | WinitKeyCode::ArrowDown
                | WinitKeyCode::PageUp
                | WinitKeyCode::PageDown
                | WinitKeyCode::Home
                | WinitKeyCode::End
        ) {
            self.repeat_key = None;
        }
    }

    /// Pointer moved (`EV_ENTER` / `EV_LEAVE` and the bar drag).
    pub fn hover(&mut self, x: f32, y: f32) {
        if !self.open || self.closing {
            return;
        }
        if self.confirm.is_some() {
            self.confirm_hover = Self::confirm_hit(x, y);
            return;
        }
        // While the thumb is dragged it follows the pointer, like `EV_DRAG`
        // of `ev_log_bar`, and keeps its hover state.
        if self.pressed == Some(Hotspot::BarThumb) {
            self.drag_bar(y);
            self.hover = Some(Hotspot::BarThumb);
            return;
        }
        let hit = self.hit(x, y);
        if hit != self.hover {
            if hit.is_some() {
                self.sounds.push(BacklogSound::Cursor);
            }
            self.hover = hit;
        }
    }

    /// Left button pressed (`EV_LB_DOWN`). Returns true when the press
    /// belongs to the screen, so the engine keeps it away from the scene.
    pub fn press(&mut self, x: f32, y: f32) -> bool {
        if !self.open || self.closing {
            return false;
        }
        if self.confirm.is_some() {
            self.confirm_pressed = Self::confirm_hit(x, y);
            return true;
        }
        let Some(hotspot) = self.hit(x, y) else {
            return false;
        };
        self.pressed = Some(hotspot);
        self.press_point = (x, y);
        if hotspot.zooms() {
            self.zoom_hotspot = Some(hotspot);
            self.zoom_ms = 0.0;
            self.zoom_release = false;
        }
        match hotspot {
            // `ev_log_jump` / `ev_log_save` / the arrows play the click sound;
            // `ev_log_speak` and `ev_log_bar` press silently.
            Hotspot::Jump(_) | Hotspot::Save(_) | Hotspot::SpinUp | Hotspot::SpinDown
            | Hotspot::EndUp | Hotspot::EndDown => self.sounds.push(BacklogSound::Click),
            _ => {}
        }
        match hotspot {
            // `ev_log_spin`: the first step fires on the press, then repeats.
            Hotspot::SpinUp => {
                self.repeat_key = Some(ScrollKey::Up);
                self.repeat_ms = REPEAT_DELAY_MS;
                self.scroll_by(-SCROLL_STEP);
            }
            Hotspot::SpinDown => {
                self.repeat_key = Some(ScrollKey::Down);
                self.repeat_ms = REPEAT_DELAY_MS;
                self.scroll_by(SCROLL_STEP);
            }
            // `ev_log_end`: jump a full view towards the top / bottom.
            Hotspot::EndUp => self.scroll_by(-self.log_height),
            Hotspot::EndDown => self.scroll_by(self.log_height),
            // `ev_log_bar`: the track pages, the thumb starts a drag.
            Hotspot::BarAbove => self.scroll_by(-LOG_HEIGHT as i32),
            Hotspot::BarBelow => self.scroll_by(LOG_HEIGHT as i32),
            Hotspot::BarThumb => self.drag_log_y = self.log_y,
            _ => {}
        }
        true
    }

    /// Pointer moved while a button is held (`EV_DRAG`).
    pub fn drag(&mut self, x: f32, y: f32) {
        if !self.open || self.closing {
            return;
        }
        if self.confirm.is_some() {
            let hit = Self::confirm_hit(x, y);
            if hit != self.confirm_pressed {
                self.confirm_pressed = None;
            }
            return;
        }
        if self.pressed == Some(Hotspot::BarThumb) {
            self.drag_bar(y);
            return;
        }
        // `is_event_area(ev)`: a pressed button stays pressed while the
        // pointer is on it and shows hover once it leaves.
        if let Some(hotspot) = self.pressed {
            let hit = self.hit(x, y);
            self.hover = if hit == Some(hotspot) {
                Some(hotspot)
            } else {
                hit
            };
        }
    }

    /// Left button released (`EV_LB_UP`). Returns true when the release
    /// belongs to the screen.
    pub fn release(&mut self, x: f32, y: f32) -> bool {
        if !self.open || self.closing {
            return false;
        }
        if self.confirm.is_some() {
            let pressed = self.confirm_pressed.take();
            let hit = Self::confirm_hit(x, y);
            self.confirm_hover = hit;
            if let (Some(pressed), Some(hit)) = (pressed, hit) {
                if pressed == hit {
                    self.answer(hit);
                }
            }
            return true;
        }
        let Some(hotspot) = self.pressed.take() else {
            return false;
        };
        if self.zoom_hotspot == Some(hotspot) {
            self.zoom_release = true;
            self.zoom_ms = 0.0;
        }
        self.repeat_key = None;
        let inside = self.hit(x, y) == Some(hotspot);
        match (hotspot, inside) {
            // `ev_log_jump`: `task_begin(log_jump_task)` asks
            // `confirm_id(YN_LOG_JUMP)` first.
            (Hotspot::Jump(record), true) => {
                self.confirm = Some(record);
                self.confirm_hover = None;
                self.confirm_pressed = None;
            }
            (Hotspot::Speak(record), true) => self.start_replay(record),
            (Hotspot::Save(record), true) => self.actions.push(BacklogAction::VoiceSave(record)),
            (Hotspot::Back, true) => self.close(),
            _ => {}
        }
        // The pressed button owns the release even outside itself, like the
        // native event list (`cancel_event`).
        true
    }

    /// YES / NO answer of the replay dialog (`log_jump_task` phase 1).
    fn answer(&mut self, yes: bool) {
        let record = self.confirm.take();
        if yes {
            if let Some(record) = record {
                self.pending_jump = Some(record);
            }
        }
    }

    /// Rectangle of the dialog's YES / NO buttons
    /// (`sp_confirm_parts` cells of `config_screen`).
    fn confirm_hit(x: f32, y: f32) -> Option<bool> {
        if crate::config_screen::CONFIRM_YES_RECT.contains(x, y) {
            Some(true)
        } else if crate::config_screen::CONFIRM_NO_RECT.contains(x, y) {
            Some(false)
        } else {
            None
        }
    }

    /// Whether the replay dialog is on screen.
    pub fn has_confirm(&self) -> bool {
        self.confirm.is_some()
    }

    /// Headless harness entry: arm the replay dialog of `record` and answer
    /// YES, like a press on the button followed by the dialog answer. The
    /// seek fires when the screen closes (`finish`).
    pub fn harness_jump(&mut self, record: usize) {
        self.confirm = Some(record);
        self.answer(true);
    }

    /// Right click closes the screen (`push_key & KEY_RCLICK`).
    pub fn right_click(&mut self) {
        if self.confirm.is_some() {
            // The dialog swallows the cancel click first.
            self.answer(false);
            return;
        }
        self.close();
    }

    /// Touch pressed (`TouchStart`). A touch on an element behaves like a
    /// mouse press; a touch on the record area starts a pan that scrolls the
    /// stack, which is how a touch device scrolls without a wheel.
    pub fn touch_press(&mut self, x: f32, y: f32) {
        if !self.open || self.closing {
            return;
        }
        if self.confirm.is_some() {
            self.press(x, y);
            return;
        }
        if self.hit(x, y).is_some() {
            self.press(x, y);
            return;
        }
        self.touch_pan = Some((y, self.log_y));
    }

    /// Touch moved (`TouchMove`). A pan drags the stack with the finger;
    /// otherwise this is the ordinary drag path (scrollbar thumb).
    pub fn touch_move(&mut self, x: f32, y: f32) {
        if !self.open || self.closing {
            return;
        }
        if self.confirm.is_some() {
            self.drag(x, y);
            return;
        }
        if let Some((start_y, start_log_y)) = self.touch_pan {
            self.scroll_to(start_log_y - (y - start_y) as i32);
            return;
        }
        self.drag(x, y);
    }

    /// Touch released (`TouchEnd`). A pan ends without firing a click.
    pub fn touch_release(&mut self, x: f32, y: f32) -> bool {
        if !self.open || self.closing {
            return false;
        }
        if self.touch_pan.take().is_some() {
            return true;
        }
        self.release(x, y)
    }

    /// Follow the pointer with the thumb (`EV_DRAG` of `ev_log_bar`).
    fn drag_bar(&mut self, y: f32) {
        let travel = column::THUMB_TRAVEL - self.thumb_height() as f32;
        if travel <= 0.0 {
            return;
        }
        let range = (self.log_height - LOG_HEIGHT as i32).max(0) as f32;
        let delta = (y - self.press_point.1) * range / travel;
        self.scroll_to(self.drag_log_y + delta as i32);
    }

    /// Queue the voice group of one record for replay (`ev_log_speak`).
    fn start_replay(&mut self, record: usize) {
        let Some(record) = self.records.get(record) else {
            return;
        };
        // `voc_queue_task` case 0 stops the running voices first.
        self.replay_restart = true;
        self.replay = VecDeque::new();
        if !record.voc.is_empty() {
            self.replay.push_back(record.voc.clone());
        }
    }

    /// Advance the replay queue.
    ///
    /// The engine calls this once per frame with whether a voice is still
    /// audible; a fresh queue answers [`ReplayStep::Restart`] immediately,
    /// the following groups only after the previous one finished.
    pub fn poll_replay(&mut self, voice_playing: bool) -> Option<ReplayStep> {
        if !self.open {
            return None;
        }
        if self.replay_restart {
            self.replay_restart = false;
            return Some(match self.replay.pop_front() {
                Some(group) => ReplayStep::Restart(group),
                None => ReplayStep::Stop,
            });
        }
        if voice_playing || self.replay.is_empty() {
            return None;
        }
        Some(ReplayStep::Next(self.replay.pop_front()?))
    }

    /// The host has to run these actions.
    pub fn take_actions(&mut self) -> Vec<BacklogAction> {
        std::mem::take(&mut self.actions)
    }

    /// The host has to play these sounds.
    pub fn take_sounds(&mut self) -> Vec<BacklogSound> {
        std::mem::take(&mut self.sounds)
    }

    /// Button under `(x, y)`.
    ///
    /// The native event list checks the record buttons kind by kind
    /// (`ev_log_jump`, then `ev_log_speak`, then `ev_log_save`), each looping
    /// the visible records from the top, so a kind wins over the kinds after
    /// it even across records.
    pub fn hit(&self, x: f32, y: f32) -> Option<Hotspot> {
        if !self.open || self.closing {
            return None;
        }
        for index in self.view_first..self.view_end {
            let record = &self.records[index];
            let mut cy = self.button_base(record);
            if record.has_jump && Self::button_contains(x, y, record.top, cy) {
                return Some(Hotspot::Jump(index));
            }
            if record.has_voice {
                cy += if record.has_jump { 48 } else { 0 };
                if Self::button_contains(x, y, record.top, cy) {
                    return Some(Hotspot::Speak(index));
                }
                if record.has_save {
                    cy += 48;
                    if Self::button_contains(x, y, record.top, cy) {
                        return Some(Hotspot::Save(index));
                    }
                }
            }
        }
        if self.log_height > LOG_HEIGHT as i32 {
            let (track_x, track_y) = column::TRACK_POS;
            let (track_w, track_h) = column::TRACK_SIZE;
            if x >= track_x && x < track_x + track_w && y >= track_y && y < track_y + track_h {
                let thumb_top = self.thumb_top();
                return if y < thumb_top {
                    Some(Hotspot::BarAbove)
                } else if y < thumb_top + self.thumb_height() as f32 {
                    Some(Hotspot::BarThumb)
                } else {
                    Some(Hotspot::BarBelow)
                };
            }
            for (hotspot, pos) in [
                (Hotspot::EndUp, column::END_UP),
                (Hotspot::SpinUp, column::SPIN_UP),
                (Hotspot::SpinDown, column::SPIN_DOWN),
                (Hotspot::EndDown, column::END_DOWN),
            ] {
                if x >= pos.0
                    && x < pos.0 + column::ARROW_SIZE.0
                    && y >= pos.1
                    && y < pos.1 + column::ARROW_SIZE.1
                {
                    return Some(hotspot);
                }
            }
        }
        let (bx, by, bw, bh) = BACK_RECT;
        if x >= bx && x < bx + bw && y >= by && y < by + bh {
            return Some(Hotspot::Back);
        }
        None
    }

    /// Center of the button stack of a record (`cy` before the `- (n-1)*24`
    /// shift and the per-button advances).
    fn button_base(&self, record: &Record) -> i32 {
        let mut cy = (record.height - RECORD_MARGIN) / 2;
        let count = self.button_count(record);
        if count > 0 {
            cy -= (count - 1) * 24;
        }
        cy
    }

    /// Button count of a record, the stack the native update centers.
    fn button_count(&self, record: &Record) -> i32 {
        let mut count = 0;
        if record.has_jump {
            count += 1;
        }
        if record.has_voice {
            count += 1;
            if record.has_save {
                count += 1;
            }
        }
        count
    }

    /// Screen rect of the button stack of a record, for diagnostics.
    fn button_rect(&self, index: usize, mut slot: usize) -> Rect {
        let record = &self.records[index];
        let mut cy = self.button_base(record);
        if record.has_jump {
            if slot == 0 {
                return Self::button_rect_at(record.top, cy);
            }
            slot -= 1;
            cy += 48;
        }
        if record.has_voice {
            if slot == 0 {
                return Self::button_rect_at(record.top, cy);
            }
            slot -= 1;
            cy += 48;
        }
        if record.has_save && slot == 0 {
            return Self::button_rect_at(record.top, cy);
        }
        Self::button_rect_at(record.top, cy)
    }

    fn button_rect_at(top: i32, cy: i32) -> Rect {
        Rect {
            x: BUTTON_ANCHOR_X - BUTTON_SIZE / 2.0,
            y: top as f32 + cy as f32 - BUTTON_SIZE / 2.0,
            width: BUTTON_SIZE,
            height: BUTTON_SIZE,
        }
    }

    /// Whether `(x, y)` is on the 48 px button at `(241, top+cy)`.
    fn button_contains(x: f32, y: f32, top: i32, cy: i32) -> bool {
        let rect = Self::button_rect_at(top, cy);
        rect.contains(x, y)
    }

    /// Thumb height of the scrollbar (`n = 6 + 350*LOG_H/log_height`).
    fn thumb_height(&self) -> i32 {
        if self.log_height <= LOG_HEIGHT as i32 {
            return column::THUMB_TRAVEL as i32;
        }
        let height = (6.0 + 350.0 * LOG_HEIGHT / self.log_height as f32) as i32;
        height.clamp(1, column::THUMB_TRAVEL as i32)
    }

    /// Thumb offset inside the track
    /// (`(356 - thumb) * log_y / (log_height - LOG_H)`).
    fn thumb_offset(&self) -> i32 {
        let max = self.log_height - LOG_HEIGHT as i32;
        if max <= 0 {
            return 0;
        }
        (column::THUMB_TRAVEL as i32 - self.thumb_height()) * self.log_y / max
    }

    /// Thumb top on screen.
    fn thumb_top(&self) -> f32 {
        column::THUMB_TOP + self.thumb_offset() as f32
    }

    /// Pattern row of a hotspot: 0 normal, 1 hover, 2 pressed
    /// (`sp_pat_y(..., base, state)`).
    fn state_of(&self, hotspot: Hotspot) -> u32 {
        if self.pressed == Some(hotspot) {
            return 2;
        }
        if self.hover == Some(hotspot) {
            return 1;
        }
        0
    }

    /// Zoom scale of the animating button (`spr_zoom_play`, 80 ms).
    fn zoom_scale(&self) -> f32 {
        let t = (self.zoom_ms / PRESS_ZOOM_MS).clamp(0.0, 1.0);
        let eased = (t * std::f32::consts::FRAC_PI_2).sin();
        if self.zoom_release {
            PRESS_ZOOM + (1.0 - PRESS_ZOOM) * eased
        } else {
            1.0 - (1.0 - PRESS_ZOOM) * eased
        }
    }

    /// Zoom of one record button, 1.0 when it is not animating.
    fn button_zoom(&self, hotspot: Hotspot) -> f32 {
        if self.zoom_hotspot == Some(hotspot) {
            self.zoom_scale()
        } else {
            1.0
        }
    }

    /// Draw the screen over `canvas`.
    ///
    /// The engine captured the scene into the backdrop when the screen
    /// opened; the assets come from `gfx.bin`, the glyphs from the bitmap
    /// font of the same archive, and `portrait` loads a speaker's
    /// `face\log\<name>.png`.
    pub fn draw<F, P>(
        &mut self,
        canvas: &mut Canvas,
        assets: &BacklogAssets,
        glyphs: &mut GlyphLibrary,
        load: &mut F,
        portrait: &mut P,
    ) where
        F: FnMut(u8, u8) -> Option<Vec<u8>>,
        P: FnMut(&str) -> Option<Vec<u8>>,
    {
        if !self.open {
            return;
        }
        let level = self.level();
        if level == 0 {
            return;
        }
        if let Some(backdrop) = &self.backdrop {
            canvas.draw_image(backdrop, fullscreen(), level);
        }
        // `gcopy(BT_LOG_BG, 0, 0, BT_LOG_WORK, NULL, ALPHA(255))`: the smoke
        // sheet covers the processed scene with its own alpha.
        if let Some(bg) = assets.bg {
            canvas.draw_image(bg, fullscreen(), level);
        }
        let Some(parts) = assets.parts else {
            return;
        };

        let visible: Vec<usize> = (self.view_first..self.view_end).collect();
        for &index in &visible {
            self.build_record(index, assets, glyphs, load, portrait);
        }

        // Records and portraits first (priority 16), buttons above them (17).
        for &index in &visible {
            let record = &self.records[index];
            if let Some(image) = self.record_cache.get(&index) {
                canvas.draw_image(
                    image,
                    Rect {
                        x: 0.0,
                        y: (record.top - self.log_y) as f32,
                        width: LOG_WIDTH,
                        height: record.height as f32,
                    },
                    level,
                );
            }
            // Portrait (`sp_log_face`, anchored at its bottom-right corner).
            if let Some(face) = &record.face {
                if let Some(image) = self.face_cache.get(face) {
                    if let Some(image) = image {
                        let cy = ((record.height - RECORD_MARGIN) / 2) as f32;
                        canvas.draw_image(
                            image,
                            Rect {
                                x: FACE_LEFT,
                                y: (record.top - self.log_y) as f32 + cy - FACE_SIZE,
                                width: FACE_SIZE,
                                height: FACE_SIZE,
                            },
                            level,
                        );
                    }
                }
            }
        }
        for &index in &visible {
            let record = &self.records[index];
            let mut slot = 0usize;
            if record.has_jump {
                self.draw_button(
                    canvas,
                    parts,
                    parts::JUMP,
                    self.state_of(Hotspot::Jump(index)),
                    self.button_rect(index, slot),
                    level,
                    self.button_zoom(Hotspot::Jump(index)),
                );
                slot += 1;
            }
            if record.has_voice {
                self.draw_button(
                    canvas,
                    parts,
                    parts::SPEAK,
                    self.state_of(Hotspot::Speak(index)),
                    self.button_rect(index, slot),
                    level,
                    self.button_zoom(Hotspot::Speak(index)),
                );
                slot += 1;
                if record.has_save {
                    self.draw_button(
                        canvas,
                        parts,
                        parts::SAVE,
                        self.state_of(Hotspot::Save(index)),
                        self.button_rect(index, slot),
                        level,
                        self.button_zoom(Hotspot::Save(index)),
                    );
                }
            }
        }

        // Scroll column (`log_height > LOG_H` only).
        if self.log_height > LOG_HEIGHT as i32 {
            canvas.draw_image_region(
                parts,
                rect_at(parts::BAR_TRACK.0, parts::BAR_TRACK.1, 39.0, 380.0),
                rect_at(
                    column::TRACK_POS.0,
                    column::TRACK_POS.1,
                    column::TRACK_SIZE.0,
                    column::TRACK_SIZE.1,
                ),
                level,
            );
            // `sp_pat_dx(sp_log_bar[1], 1)`: the hover/drag state picks the
            // column right of the red one.
            let active = matches!(
                self.hover,
                Some(Hotspot::BarThumb | Hotspot::BarAbove | Hotspot::BarBelow)
            ) || matches!(
                self.pressed,
                Some(Hotspot::BarThumb | Hotspot::BarAbove | Hotspot::BarBelow)
            );
            let thumb_x = if active {
                parts::BAR_THUMB_X + parts::BAR_THUMB_W
            } else {
                parts::BAR_THUMB_X
            };
            canvas.draw_image_region(
                parts,
                rect_at(
                    thumb_x,
                    parts::BAR_THUMB_Y,
                    parts::BAR_THUMB_W,
                    self.thumb_height() as f32,
                ),
                rect_at(
                    column::TRACK_POS.0 + 7.0,
                    self.thumb_top(),
                    parts::BAR_THUMB_W,
                    self.thumb_height() as f32,
                ),
                level,
            );
            for (hotspot, pos, cell) in [
                (Hotspot::EndUp, column::END_UP, parts::END_UP),
                (Hotspot::SpinUp, column::SPIN_UP, parts::SPIN_UP),
                (Hotspot::SpinDown, column::SPIN_DOWN, parts::SPIN_DOWN),
                (Hotspot::EndDown, column::END_DOWN, parts::END_DOWN),
            ] {
                self.draw_arrow(
                    canvas,
                    parts,
                    cell,
                    self.state_of(hotspot),
                    pos,
                    level,
                    self.button_zoom(hotspot),
                );
            }
        }

        // BACK button (`ev_log_back`, no zoom).
        if let Some(back) = assets.back {
            let state = self.state_of(Hotspot::Back);
            canvas.draw_image_region(
                back,
                Rect {
                    x: 0.0,
                    y: state as f32 * 48.0,
                    width: BACK_RECT.2,
                    height: BACK_RECT.3,
                },
                rect_at(BACK_RECT.0, BACK_RECT.1, BACK_RECT.2, BACK_RECT.3),
                level,
            );
        }

        // `confirm_id(YN_LOG_JUMP)` of `log_jump_task`: the shared dialog
        // tree over the parked screen.
        if self.confirm.is_some() {
            crate::config_screen::draw_confirm_dialog(
                canvas,
                assets.confirm_frame,
                assets.confirm_parts,
                assets.confirm_question,
                self.confirm_hover == Some(true),
                self.confirm_hover == Some(false),
                glyphs,
                load,
            );
        }
    }

    /// One 48 px record button at its screen rect.
    fn draw_button(
        &self,
        canvas: &mut Canvas,
        parts: &Image,
        cell: (f32, f32),
        state: u32,
        rect: Rect,
        level: u8,
        zoom: f32,
    ) {
        let size = rect.width * zoom;
        let inset = (rect.width - size) / 2.0;
        canvas.draw_image_region(
            parts,
            Rect {
                x: cell.0,
                y: cell.1 + state as f32 * 48.0,
                width: rect.width,
                height: rect.height,
            },
            Rect {
                x: rect.x + inset,
                y: rect.y + inset - self.log_y as f32,
                width: size,
                height: size,
            },
            level,
        );
    }

    /// One 53x40 scroll arrow at its screen position (`sp_pat_y` rows of 40).
    fn draw_arrow(
        &self,
        canvas: &mut Canvas,
        parts: &Image,
        cell: (f32, f32),
        state: u32,
        pos: (f32, f32),
        level: u8,
        zoom: f32,
    ) {
        let (width, height) = column::ARROW_SIZE;
        let size_w = width * zoom;
        let size_h = height * zoom;
        canvas.draw_image_region(
            parts,
            Rect {
                x: cell.0,
                y: cell.1 + state as f32 * 40.0,
                width,
                height,
            },
            Rect {
                x: pos.0 - (size_w - width) / 2.0,
                y: pos.1 - (size_h - height) / 2.0,
                width: size_w,
                height: size_h,
            },
            level,
        );
    }

    /// Render one record into its cached image (`update_adv_log` record
    /// block): the scratch line, the speaker label and the body.
    fn build_record<F, P>(
        &mut self,
        index: usize,
        assets: &BacklogAssets,
        glyphs: &mut GlyphLibrary,
        load: &mut F,
        portrait: &mut P,
    ) where
        F: FnMut(u8, u8) -> Option<Vec<u8>>,
        P: FnMut(&str) -> Option<Vec<u8>>,
    {
        if self.record_cache.contains_key(&index) {
            return;
        }
        let Some(record) = self.records.get(index).cloned() else {
            return;
        };
        let width = LOG_WIDTH as u32;
        let height = record.height as u32;
        let mut surface = Canvas::new(width, height);

        // The scratch line at the bottom of the record (`gcopy(log_text[i],
        // 0, h-44, BT_LOG_LINE, RC(3,0,1141,44))`).
        if let Some(line) = assets.line {
            surface.draw_image_region(
                line,
                Rect {
                    x: 0.0,
                    y: 0.0,
                    width: line.width as f32,
                    height: line.height as f32,
                },
                Rect {
                    x: 0.0,
                    y: height as f32 - line.height as f32,
                    width: line.width as f32,
                    height: line.height as f32,
                },
                255,
            );
        }

        // Speaker label (`draw_text(log_text[i], 274, y, name)`), then the
        // body whose line boxes start `24 + 2` lower.
        let mut body_top = record.offset as i64;
        if let Some((name, color)) = &record.label {
            glyphs.draw_text(
                &mut surface,
                MARGIN_LEFT as i64 + 1,
                body_top + 1,
                24,
                name,
                raster::ADV_EDGE_COLOR,
                None,
                255,
                load,
            );
            glyphs.draw_text(
                &mut surface,
                MARGIN_LEFT as i64,
                body_top,
                24,
                name,
                *color,
                Some(raster::ADV_EDGE_COLOR),
                255,
                load,
            );
            body_top += NAME_ROW;
        }
        let text_x = MARGIN_LEFT as i64 + record.indent;
        for (line_index, line) in record.lines.iter().enumerate() {
            let y = body_top + line_index as i64 * LINE_PITCH + 12;
            if y + 24 > height as i64 {
                break;
            }
            glyphs.draw_text(
                &mut surface,
                text_x + 1,
                y + 1,
                24,
                line,
                raster::ADV_EDGE_COLOR,
                None,
                255,
                load,
            );
            glyphs.draw_text(
                &mut surface,
                text_x,
                y,
                24,
                line,
                raster::ADV_TEXT_COLOR,
                Some(raster::ADV_EDGE_COLOR),
                255,
                load,
            );
        }
        self.record_cache.insert(index, surface.into_image());

        // Portrait (`gload(&log_face[i], DIR_FACE "log\\<face>.png")`).
        if let Some(face) = &record.face {
            if !self.face_cache.contains_key(face) {
                let image = portrait(face).and_then(|data| Image::from_png(&data).ok());
                self.face_cache.insert(face.clone(), image);
            }
        }

        // Keep the cache near the visible window, like the native `gfree` of
        // records that scrolled out.
        if self.record_cache.len() > LOG_MAX * 2 {
            let first = self.view_first.saturating_sub(8);
            let end = self.view_end + 8;
            self.record_cache
                .retain(|kept, _| *kept >= first && *kept < end);
            self.face_cache.clear();
        }
    }

    /// Hash everything the compositor draws, so an unchanged screen skips the
    /// recompose.
    pub fn hash_state<H: std::hash::Hasher>(&self, hasher: &mut H) {
        use std::hash::Hash;
        self.open.hash(hasher);
        if !self.open {
            return;
        }
        self.level().hash(hasher);
        self.log_y.hash(hasher);
        self.hover.hash(hasher);
        self.pressed.hash(hasher);
        ((self.zoom_ms * 100.0) as u32).hash(hasher);
        self.zoom_release.hash(hasher);
        self.replay_restart.hash(hasher);
        self.replay.len().hash(hasher);
    }

    /// One-line state for the headless diagnostics.
    pub fn describe(&self) -> String {
        if !self.open {
            return "closed".to_string();
        }
        format!(
            "{} records={} y={} h={} hover={:?} level={}",
            if self.closing { "closing" } else { "open" },
            self.records.len(),
            self.log_y,
            self.log_height,
            self.hover,
            self.level()
        )
    }
}

fn fullscreen() -> Rect {
    Rect {
        x: 0.0,
        y: 0.0,
        width: raster::SCREEN_WIDTH as f32,
        height: raster::SCREEN_HEIGHT as f32,
    }
}

fn rect_at(x: f32, y: f32, width: f32, height: f32) -> Rect {
    Rect { x, y, width, height }
}

fn rgb_to_rgba(color: u32) -> [u8; 4] {
    [
        ((color >> 16) & 0xff) as u8,
        ((color >> 8) & 0xff) as u8,
        (color & 0xff) as u8,
        255,
    ]
}

/// Wrap a message body into lines that fit `width` (every line carries the
/// same inset, which is how `mess.indent` lays a native record out).
fn wrap_body(body: &str, width: i64) -> Vec<String> {
    let plain = raster::strip_adv_markup(body);
    let mut lines = Vec::new();
    for segment in plain.split('\n') {
        let mut line = String::new();
        let mut used = 0i64;
        for ch in segment.chars() {
            let advance = raster::glyph_advance(ch, 24) as i64;
            if used + advance > width && !line.is_empty() {
                lines.push(std::mem::take(&mut line));
                used = 0;
            }
            line.push(ch);
            used += advance;
        }
        lines.push(line);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

/// `monotone` + the two blur passes + `gblit(SOFTLIGHT)` of `init_backlog`,
/// before `log_bg.png` covers the result. The engine calls this once per
/// open with the scene it captured.
pub fn process_backdrop(scene: &Canvas) -> Image {
    let mut image = Image {
        width: scene.width,
        height: scene.height,
        pixels: scene.pixels.clone(),
    };
    // `monotone(BT_LOG_BG, NULL, 0x000000, 0xffffff)`.
    for pixel in image.pixels.chunks_exact_mut(4) {
        let luma = (pixel[0] as u32 * 77 + pixel[1] as u32 * 151 + pixel[2] as u32 * 28) >> 8;
        pixel[0] = luma as u8;
        pixel[1] = luma as u8;
        pixel[2] = luma as u8;
        pixel[3] = 255;
    }
    // `blur(BT_LOG_WORK, ..., BT_LOG_BG, NULL, 2); blur(BT_LOG_BG, ...,
    // BT_LOG_WORK, NULL, -2)`: two passes soften the scene.
    image = blur(&image, 2);
    image = blur(&image, 2);
    // `gblit(BT_LOG_BG, NULL, BT_LOG_PARTS, RC(114,368,1,1), SOFTLIGHT(255))`.
    for pixel in image.pixels.chunks_exact_mut(4) {
        for channel in 0..3 {
            let base = pixel[channel] as f32 / 255.0;
            let tint = SOFTLIGHT_TINT[channel] as f32 / 255.0;
            let blended = if tint <= 0.5 {
                2.0 * base * tint + base * base * (1.0 - 2.0 * tint)
            } else {
                base.sqrt() * (2.0 * tint - 1.0) + 2.0 * base * (1.0 - tint)
            };
            pixel[channel] = (blended * 255.0).round().clamp(0.0, 255.0) as u8;
        }
        pixel[3] = 255;
    }
    image
}

/// One separable box blur pass of `radius`, horizontal then vertical.
fn blur(image: &Image, radius: u32) -> Image {
    let width = image.width as usize;
    let height = image.height as usize;
    let radius = radius as usize;
    let mut horizontal = vec![0u8; image.pixels.len()];
    for y in 0..height {
        let row = &image.pixels[y * width * 4..(y + 1) * width * 4];
        for x in 0..width {
            let mut sum = [0u32; 4];
            let mut count = 0u32;
            for dx in x.saturating_sub(radius)..=(x + radius).min(width - 1) {
                let at = dx * 4;
                for channel in 0..4 {
                    sum[channel] += row[at + channel] as u32;
                }
                count += 1;
            }
            let at = x * 4;
            for channel in 0..4 {
                horizontal[y * width * 4 + at + channel] = (sum[channel] / count) as u8;
            }
        }
    }
    let mut vertical = vec![0u8; image.pixels.len()];
    for x in 0..width {
        for y in 0..height {
            let mut sum = [0u32; 4];
            let mut count = 0u32;
            for dy in y.saturating_sub(radius)..=(y + radius).min(height - 1) {
                let at = (dy * width + x) * 4;
                for channel in 0..4 {
                    sum[channel] += horizontal[at + channel] as u32;
                }
                count += 1;
            }
            let at = (y * width + x) * 4;
            for channel in 0..4 {
                vertical[at + channel] = (sum[channel] / count) as u8;
            }
        }
    }
    Image {
        width: image.width,
        height: image.height,
        pixels: vertical,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::names::{NameEntry, NameTable};
    use crate::scene::ADV_LOG_MAX;

    fn names() -> NameTable {
        let mut table = NameTable::default();
        table.push(NameEntry {
            text: String::new(),
            color: 0,
            id: 0,
            group: 0,
            face: String::new(),
        });
        table.push(NameEntry {
            text: "一樹".to_string(),
            color: 0x9999ff,
            id: 0,
            group: 9,
            face: "itsu".to_string(),
        });
        table.push(NameEntry {
            text: "籠女".to_string(),
            color: 0xff6496,
            id: 1,
            group: 0,
            face: "kago".to_string(),
        });
        table
    }

    fn entry(name: i32, body: &str, flag: u8, voc: &[i32]) -> BacklogEntry {
        BacklogEntry {
            scene: 1,
            name,
            mess: 0,
            voc: voc.to_vec(),
            flag,
            vals: Vec::new(),
            body: body.to_string(),
        }
    }

    fn opened(entries: &[BacklogEntry]) -> Backlog {
        let mut backlog = Backlog::default();
        backlog.open(entries, &names());
        backlog
    }

    fn narration(text: &str) -> BacklogEntry {
        entry(0, text, 0, &[])
    }

    #[test]
    fn records_stack_at_the_native_pitch() {
        // One narration line measures `48 - 13`; the record adds the 10 px
        // pad and the 33 px margin and advances the stack by height - 30.
        let backlog = opened(&[narration("歩いていると。"), narration("いつの頃からか。")]);
        assert_eq!(backlog.records[0].top, STACK_TOP);
        assert_eq!(backlog.records[0].height, 35 + 10 + 33);
        assert_eq!(backlog.records[1].top, STACK_TOP + 48);
        // `log_height += 112` after the last record.
        assert_eq!(
            backlog.content_height(),
            STACK_TOP + 48 + (35 + 43 - 30) + 112
        );
    }

    #[test]
    fn the_two_line_record_advances_two_pitches() {
        let backlog = opened(&[narration("一段目。<r>二段目。"), narration("次。")]);
        assert_eq!(backlog.records[0].lines.len(), 2);
        assert_eq!(backlog.records[0].height, (2 * 48 - 13) as i32 + 43);
        assert_eq!(backlog.records[1].top, STACK_TOP + 96);
    }

    #[test]
    fn the_screen_opens_on_the_newest_message() {
        let mut entries = Vec::new();
        for index in 0..30 {
            entries.push(narration(&format!("その{index}。")));
        }
        let backlog = opened(&entries);
        let max = backlog.content_height() - LOG_HEIGHT as i32;
        assert!(max > 0);
        assert_eq!(backlog.scroll_y(), max);
    }

    #[test]
    fn short_content_hides_the_scroll_column() {
        let backlog = opened(&[narration("短い。")]);
        assert!(backlog.content_height() < LOG_HEIGHT as i32);
        assert_eq!(backlog.hit(1214.0, 300.0), None);
        // The BACK button still answers.
        assert_eq!(backlog.hit(1200.0, 688.0), Some(Hotspot::Back));
    }

    #[test]
    fn overflowing_content_places_the_scroll_column() {
        let mut entries = Vec::new();
        for index in 0..40 {
            entries.push(narration(&format!("長い履歴その{index}。")));
        }
        let backlog = opened(&entries);
        assert!(backlog.content_height() > LOG_HEIGHT as i32);
        // The screen opens on the newest message, so the thumb rests near the
        // bottom of the track: above it the track pages up, below it down.
        assert_eq!(backlog.hit(1214.0, backlog.thumb_top() + 1.0), Some(Hotspot::BarThumb));
        assert_eq!(backlog.hit(1214.0, 150.0), Some(Hotspot::BarAbove));
        assert_eq!(backlog.hit(1214.0, 520.0), Some(Hotspot::BarBelow));
        assert_eq!(backlog.hit(1214.0, 87.0), Some(Hotspot::EndUp));
        assert_eq!(backlog.hit(1214.0, 127.0), Some(Hotspot::SpinUp));
        assert_eq!(backlog.hit(1214.0, 543.0), Some(Hotspot::SpinDown));
        assert_eq!(backlog.hit(1214.0, 583.0), Some(Hotspot::EndDown));
    }

    #[test]
    fn the_wheel_scrolls_by_the_native_step() {
        let mut entries = Vec::new();
        for index in 0..40 {
            entries.push(narration(&format!("長い履歴その{index}。")));
        }
        let mut backlog = opened(&entries);
        let max = backlog.content_height() - LOG_HEIGHT as i32;
        assert_eq!(backlog.scroll_y(), max);
        // One notch up scrolls one 48 px step per frame.
        backlog.wheel(1.0);
        assert_eq!(backlog.scroll_y(), max - SCROLL_STEP);
        backlog.wheel(1.0);
        assert_eq!(backlog.scroll_y(), max - 2 * SCROLL_STEP);
        // Down clamps at the bottom.
        backlog.wheel(-1.0);
        backlog.wheel(-1.0);
        backlog.wheel(-1.0);
        assert_eq!(backlog.scroll_y(), max);
    }

    #[test]
    fn a_touch_on_the_record_area_pans_the_stack() {
        let mut entries = Vec::new();
        for index in 0..40 {
            entries.push(narration(&format!("長い履歴その{index}。")));
        }
        let mut backlog = opened(&entries);
        let max = backlog.content_height() - LOG_HEIGHT as i32;
        // The pan starts on no element (640, 300 is the record body), so the
        // drag scrolls by the finger delta: dragging the stack down (the
        // finger moves down) walks towards the older messages.
        backlog.touch_press(640.0, 300.0);
        backlog.touch_move(640.0, 348.0);
        assert_eq!(backlog.scroll_y(), max - SCROLL_STEP);
        backlog.touch_move(640.0, 252.0);
        assert_eq!(backlog.scroll_y(), max);
        // The release ends the pan and is consumed.
        assert!(backlog.touch_release(640.0, 252.0));
        backlog.touch_move(640.0, 100.0);
        assert_eq!(backlog.scroll_y(), max);
        // Scrolling clamps at both ends.
        backlog.touch_press(640.0, 300.0);
        backlog.touch_move(640.0, -2000.0);
        assert_eq!(backlog.scroll_y(), max);
        backlog.touch_move(640.0, 2000.0);
        assert_eq!(backlog.scroll_y(), 0);
        backlog.touch_release(640.0, 2000.0);
    }

    #[test]
    fn a_touch_on_a_button_keeps_the_press_path() {
        let mut entries = Vec::new();
        for index in 0..40 {
            entries.push(narration(&format!("長い履歴その{index}。")));
        }
        let mut backlog = opened(&entries);
        // The BACK button still closes through the touch path.
        backlog.touch_press(1209.0, 688.0);
        backlog.touch_release(1209.0, 688.0);
        assert!(!backlog.is_open() || backlog.scroll_y() != 0);
        backlog.tick(FADE_MS);
        assert!(!backlog.is_open());
    }

    #[test]
    fn the_buttons_sit_on_the_native_cells() {
        // A voiced record of 一樹 (voice group 9, which is below
        // VOC_GROUP_MAX) reserves the jump, voice and star cells.
        let record = entry(1, "ありがとう。", 0, &[2 * 65536 + 1]);
        let backlog = opened(&[narration("前の行。"), record]);
        let top = (STACK_TOP + 48) as f32;
        // `cy` centers the three 48 px buttons at `(height - 33) / 2`.
        let record = &backlog.records[1];
        let cy = backlog.button_base(record);
        assert_eq!(
            backlog.hit(BUTTON_ANCHOR_X, top + cy as f32),
            Some(Hotspot::Jump(1))
        );
        assert_eq!(
            backlog.hit(BUTTON_ANCHOR_X, top + cy as f32 + 48.0),
            Some(Hotspot::Speak(1))
        );
        assert_eq!(
            backlog.hit(BUTTON_ANCHOR_X, top + cy as f32 + 96.0),
            Some(Hotspot::Save(1))
        );
        assert_eq!(backlog.hit(216.0, top + cy as f32), None);
        assert_eq!(backlog.hit(265.0, top + cy as f32), None);
    }

    #[test]
    fn the_voice_button_queues_the_record_group() {
        // A narration line with a voice stacks the replay button above the
        // voice button (`name 0` has no voice group, so no star).
        let record = entry(0, "ありがとう。", 0, &[2 * 65536 + 1]);
        let mut backlog = opened(&[narration("前の行。"), record]);
        let top = (STACK_TOP + 48) as f32;
        let record = &backlog.records[1];
        let cy = backlog.button_base(record);
        assert!(!backlog.records[1].has_save);
        assert_eq!(
            backlog.hit(BUTTON_ANCHOR_X, top + cy as f32 + 48.0),
            Some(Hotspot::Speak(1))
        );
        assert!(backlog.press(BUTTON_ANCHOR_X, top + cy as f32 + 48.0));
        assert!(backlog.release(BUTTON_ANCHOR_X, top + cy as f32 + 48.0));
        // `voc_queue_task` case 0 stops the voices, then plays the group.
        assert_eq!(
            backlog.poll_replay(false),
            Some(ReplayStep::Restart(vec![2 * 65536 + 1]))
        );
        // The next group only comes after the current one ended.
        assert_eq!(backlog.poll_replay(true), None);
        assert_eq!(backlog.poll_replay(false), None);
    }

    #[test]
    fn the_star_only_shows_for_a_named_group() {
        // A speaker group below VOC_GROUP_MAX carries the favorite star; a
        // row past the ten voice groups does not.
        let with = entry(2, "…", 0, &[1 * 65536 + 1]);
        let backlog = opened(&[with]);
        assert!(backlog.records[0].has_save);
        let mut names = names();
        names.push(NameEntry {
            text: "団体".to_string(),
            color: 0xffffff,
            id: 0,
            group: 20,
            face: String::new(),
        });
        let without = entry(3, "…", 0, &[9 * 65536 + 1]);
        let mut backlog = Backlog::default();
        backlog.open(&[without], &names);
        assert!(!backlog.records[0].has_save);
    }

    #[test]
    fn close_keys_end_the_screen_after_the_fade() {
        use crate::input::KeyCode;
        use winit::keyboard::KeyCode as WinitKeyCode;
        let mut backlog = opened(&[narration("一文。")]);
        backlog.key(KeyCode(WinitKeyCode::Enter));
        assert!(backlog.is_open());
        for _ in 0..40 {
            backlog.tick(16.0);
        }
        assert!(!backlog.is_open());
        // The closing screen ignores input.
        let mut backlog = opened(&[narration("一文。")]);
        backlog.key(KeyCode(WinitKeyCode::Escape));
        assert!(backlog.closing);
        assert_eq!(backlog.hit(1200.0, 688.0), None);
        assert!(!backlog.press(1200.0, 688.0));
    }

    #[test]
    fn scroll_keys_move_and_repeat() {
        use crate::input::KeyCode;
        use winit::keyboard::KeyCode as WinitKeyCode;
        let mut entries = Vec::new();
        for index in 0..40 {
            entries.push(narration(&format!("長い履歴その{index}。")));
        }
        let mut backlog = opened(&entries);
        let max = backlog.content_height() - LOG_HEIGHT as i32;
        backlog.key(KeyCode(WinitKeyCode::Home));
        assert_eq!(backlog.scroll_y(), 0);
        backlog.key(KeyCode(WinitKeyCode::PageDown));
        assert_eq!(backlog.scroll_y(), LOG_HEIGHT as i32);
        backlog.key(KeyCode(WinitKeyCode::End));
        assert_eq!(backlog.scroll_y(), max);
        backlog.key(KeyCode(WinitKeyCode::ArrowUp));
        assert_eq!(backlog.scroll_y(), max - SCROLL_STEP);
        // The held key repeats after 500 ms, then every 50 ms.
        backlog.tick(REPEAT_DELAY_MS);
        assert_eq!(backlog.scroll_y(), max - 2 * SCROLL_STEP);
        backlog.key_up(KeyCode(WinitKeyCode::ArrowUp));
        backlog.tick(REPEAT_DELAY_MS + REPEAT_RATE_MS);
        assert_eq!(backlog.scroll_y(), max - 2 * SCROLL_STEP);
    }

    #[test]
    fn the_back_button_and_the_bar_drag_close_and_scroll() {
        let mut entries = Vec::new();
        for index in 0..40 {
            entries.push(narration(&format!("長い履歴その{index}。")));
        }
        let mut backlog = opened(&entries);
        backlog.scroll_to(0);
        // Dragging the thumb from its top position to the bottom of the
        // travel scrolls to the end.
        let top = backlog.thumb_top();
        backlog.press(1214.0, top);
        backlog.drag(1214.0, top + (column::THUMB_TRAVEL - backlog.thumb_height() as f32));
        backlog.release(1214.0, top + (column::THUMB_TRAVEL - backlog.thumb_height() as f32));
        assert_eq!(
            backlog.scroll_y(),
            backlog.content_height() - LOG_HEIGHT as i32
        );
        backlog.press(BACK_RECT.0 + 10.0, BACK_RECT.1 + 10.0);
        backlog.release(BACK_RECT.0 + 10.0, BACK_RECT.1 + 10.0);
        assert!(backlog.closing);
        assert_eq!(backlog.take_sounds(), vec![BacklogSound::Cancel]);
    }

    #[test]
    fn a_full_history_drops_the_oldest_record_block() {
        // `message_log`: once the history fills, everything before the first
        // record that starts a block is dropped.
        let mut scene = crate::scene::SceneState::default();
        for index in 0..ADV_LOG_MAX + 2 {
            scene.push_log(narration(&format!("その{index}。")));
        }
        assert_eq!(scene.log.len(), ADV_LOG_MAX);
        assert_eq!(scene.log[0].body, "その2。");
    }

    #[test]
    fn the_backdrop_turns_the_scene_into_the_smoky_base() {
        let mut scene = Canvas::new(8, 8);
        scene.clear([128, 64, 32, 255]);
        let image = process_backdrop(&scene);
        // Monotone of (128, 64, 32) is 79; the warm soft-light tint darkens
        // every channel and keeps the red above the blue.
        let pixel = image.pixel(3, 3);
        assert!(pixel[0] < 79);
        assert!(pixel[1] < 79);
        assert!(pixel[2] < 79);
        assert!(pixel[0] >= pixel[1]);
        assert!(pixel[1] >= pixel[2]);
        assert_eq!(pixel[3], 255);
    }

    #[test]
    fn the_screen_fades_in_and_out_over_300_ms() {
        let mut backlog = opened(&[narration("一文。")]);
        backlog.tick(150.0);
        assert_eq!(backlog.level(), 128);
        backlog.tick(150.0);
        assert_eq!(backlog.level(), 255);
        backlog.close();
        backlog.tick(150.0);
        assert_eq!(backlog.level(), 128);
        backlog.tick(150.0);
        assert_eq!(backlog.level(), 0);
        assert!(!backlog.is_open());
    }
}
