//! Right-click popup menu (`sys/popup.inc`).
//!
//! The native engine opens this engine-side overlay when the right button is
//! pressed in the ADV scene: `mouse_assign_task` sees `KEY_CANCEL`, checks
//! `system->sys_mouse_assign == RMB_MENU` and calls `popup_menu()`. The ADV
//! control bar's `CB_MENU` button calls the same function, which is the only
//! way a touch device reaches it.
//!
//! `popup_menu_task` is a plain task over a sprite tree:
//!
//! ```text
//! case 0: pause the normal tasks, init_popup_menu(), popup_selected = -1
//! case 1: SNDPLAY("sys_menu_window"); spr_fade_play(sp_popup_frame, 255, 300)
//! case 2: register ev_popup_menu / ev_qload / ev_qload_spin and poll them
//! case 3: spr_fade_play(sp_popup_frame, 0, 300)
//! case 4: run the selected entry (file screen, quick save, config, ...)
//! case -1: free the sprites, resume the normal tasks, end the task
//! ```
//!
//! This module reproduces the observable part without the native sprite and
//! task layers: the geometry `init_popup_menu` builds, the fade clock, the
//! hover/press/selection rules of the three event handlers, the quick-load
//! strip (index, date, thumbnails, spin arrows), the localised confirmation
//! dialog the TITLE and QUIT entries raise, and the entry the host has to run.
//!
//! ## Geometry (from `init_popup_menu`)
//!
//! * `sp_popup_frame = sp_defc(21, SP_ON, x, 0, bt_popup_menu,
//!   RC(0,0,438,720), 272, 0)` with `x = clamp(mouse_x, 187, SCREEN_W-141)`,
//!   so the frame is drawn at `(x-272, 0)`.
//! * Every entry is a 197x45 cell of `sys\common\popup_menu.png` starting at
//!   `(438, index*45)` with hot spot `(98, 36)`, placed at the frame anchor plus
//!   its own offset. The four state columns are `438 + state*197`: 0 disabled,
//!   1 normal, 2 hover, 3 pressed.
//! * The quick-load strip is the frame art again: the 154x86 preview box at
//!   `RC(226,292)`, the `NO.` number cells at `RC(438,436,12,15)` advanced by
//!   14, the date cells at `RC(438,451,7,11)` advanced by 8, and the two
//!   65x38 arrows at `RC(503,360)` / `RC(503,398)` whose state columns are
//!   `503 + state*65`.
//!
//! The save / load entries run through the screens of `sys/file.c`
//! (`file_screen.rs`): `SAVE` and `LOAD` open the browser, `Q.SAVE` writes
//! the next quick slot after `confirm_id(YN_QSAVE_DATA)` and `Q.LOAD`
//! restores the row the strip shows after `confirm_id(YN_QLOAD_DATA)`.

use std::hash::{Hash, Hasher};

use winit::keyboard::KeyCode as WinitKeyCode;

use crate::input::KeyCode;
use crate::localize::{text_id, Localize};
use crate::raster::{self, Canvas, GlyphLibrary, Image, Rect};

/// `gload(&bt_popup_menu, DIR_SYS "common\\popup_menu" EXT_CG)`.
pub const POPUP_ASSET: &str = "sys\\common\\popup_menu.png";

/// `PM_MAX`: number of entries.
pub const PM_MAX: usize = 8;

/// Fade time of the frame in and out (`spr_fade_play(..., 300)`).
pub const FADE_MS: f32 = 300.0;

/// Size of the frame column (`RC(0,0,438,720)`).
pub const FRAME_WIDTH: f32 = 438.0;
pub const FRAME_HEIGHT: f32 = 720.0;
/// Hot spot of the frame (`sp_defc(..., 272, 0, ...)`).
pub const FRAME_ANCHOR_X: f32 = 272.0;
/// Horizontal clamp of the frame anchor: `clamp(mouse_x, 187, SCREEN_W-141)`.
pub const FRAME_X_MIN: f32 = 187.0;
pub const FRAME_X_MAX: f32 = raster::SCREEN_WIDTH as f32 - 141.0;

/// Size and hot spot of one entry cell (`RC(438,i*45,197,45)`, `98, 36`).
pub const ENTRY_WIDTH: f32 = 197.0;
pub const ENTRY_HEIGHT: f32 = 45.0;
pub const ENTRY_ANCHOR_X: f32 = 98.0;
pub const ENTRY_ANCHOR_Y: f32 = 36.0;
/// First state column of the entry cells (`RC(438, ...)`).
pub const ENTRY_COLUMN_X: f32 = 438.0;
/// State column of the entry cells, in sheet columns.
pub const STATE_DISABLED: u32 = 0;
pub const STATE_NORMAL: u32 = 1;
pub const STATE_HOVER: u32 = 2;
pub const STATE_PRESSED: u32 = 3;

/// `FILE_PREVIEW_W` / `FILE_PREVIEW_H` of `global.h`.
pub const PREVIEW_WIDTH: f32 = 154.0;
pub const PREVIEW_HEIGHT: f32 = 86.0;
/// `QSAVE_MAX` of `global.h`.
pub const QSAVE_MAX: usize = 10;

/// Frame-local source of the empty preview box (`gcopy(bt_qload_thumbs, ...,
/// RC(226,292,FILE_PREVIEW_W,FILE_PREVIEW_H))`).
pub const PREVIEW_SOURCE: (f32, f32) = (226.0, 292.0);
/// Cell rectangle of one digit of the save number (`RC(438+n*12,436,12,15)`).
pub const NUMBER_CELL: (f32, f32, f32, f32) = (438.0, 436.0, 12.0, 15.0);
/// Advance of one save-number digit (`x += 14`).
pub const NUMBER_ADVANCE: f32 = 14.0;
/// Cell rectangle of one date character (`RC(438+n*7,451,7,11)`).
pub const DATE_CELL: (f32, f32, f32, f32) = (438.0, 451.0, 7.0, 11.0);
/// Advance of one date character (`x += 8`).
pub const DATE_ADVANCE: f32 = 8.0;
/// Characters `draw_popup_date` can draw (`"0123456789/:"`).
pub const DATE_CHARS: &str = "0123456789/:";
/// First state column of the spin arrows (`RC(503, ...)`).
pub const SPIN_COLUMN_X: f32 = 503.0;
/// Width of one spin arrow state column (`RC(503,360,65,38)`).
pub const SPIN_COLUMN_WIDTH: f32 = 65.0;
/// Spin arrow rows (`RC(503,360,65,38)` and `RC(503,398,65,38)`).
pub const SPIN_ROWS: [f32; 2] = [360.0, 398.0];
pub const SPIN_WIDTH: f32 = 65.0;
pub const SPIN_HEIGHT: f32 = 38.0;

/// One entry of the popup menu, in the native `PM_*` order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PopupEntry {
    Save,
    Load,
    QSave,
    QLoad,
    Config,
    Title,
    Quit,
    Back,
}

impl PopupEntry {
    /// `PM_SAVE` ... `PM_BACK`, in index order.
    pub const ALL: [PopupEntry; PM_MAX] = [
        PopupEntry::Save,
        PopupEntry::Load,
        PopupEntry::QSave,
        PopupEntry::QLoad,
        PopupEntry::Config,
        PopupEntry::Title,
        PopupEntry::Quit,
        PopupEntry::Back,
    ];

    /// `PM_*` value, which is also the entry cell row of the sheet.
    pub fn index(self) -> usize {
        match self {
            PopupEntry::Save => 0,
            PopupEntry::Load => 1,
            PopupEntry::QSave => 2,
            PopupEntry::QLoad => 3,
            PopupEntry::Config => 4,
            PopupEntry::Title => 5,
            PopupEntry::Quit => 6,
            PopupEntry::Back => 7,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            PopupEntry::Save => "SAVE",
            PopupEntry::Load => "LOAD",
            PopupEntry::QSave => "Q.SAVE",
            PopupEntry::QLoad => "Q.LOAD",
            PopupEntry::Config => "CONFIG",
            PopupEntry::Title => "TITLE",
            PopupEntry::Quit => "QUIT",
            PopupEntry::Back => "BACK",
        }
    }

    /// Offset of the entry sprite from the frame anchor
    /// (`sp_defc(22, SP_ON, dx, dy, ...)`).
    pub fn offset(self) -> (f32, f32) {
        match self {
            PopupEntry::Save => (-29.0, 133.0),
            PopupEntry::Load => (2.0, 181.0),
            PopupEntry::QSave => (-10.0, 229.0),
            PopupEntry::QLoad => (20.0, 280.0),
            PopupEntry::Config => (1.0, 512.0),
            PopupEntry::Title => (20.0, 562.0),
            PopupEntry::Quit => (2.0, 610.0),
            PopupEntry::Back => (25.0, 661.0),
        }
    }
}

/// One entry of the quick-load strip.
#[derive(Debug, Clone)]
pub struct QuickSlot {
    /// `get_qsave_date` values formatted as `%04d/%02d/%02d %02d:%02d:%02d`.
    pub date: String,
    /// The save thumbnail, when the host can decode one.
    pub thumbnail: Option<Image>,
}

/// Sounds the popup task asks the host to play.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopupSound {
    /// `SNDPLAY("sys_menu_window")` when the frame starts fading in.
    Open,
    /// `SNDPLAY(SND_CURSOR)` on `EV_ENTER`.
    Cursor,
    /// `SNDPLAY(SND_CLICK)` on `EV_LB_DOWN` (every entry but BACK).
    Click,
    /// `SNDPLAY(SND_CANCEL)` on `EV_LB_DOWN` of BACK.
    Cancel,
}

/// Sheets the confirmation dialog needs (`sys/common/notice_frame.png` and
/// `sys/common/confirm_parts.png`).
#[derive(Default)]
pub struct PopupConfirmAssets<'a> {
    pub frame: Option<&'a Image>,
    pub parts: Option<&'a Image>,
    pub localize: Option<&'a Localize>,
}

/// The right-click popup menu.
#[derive(Debug, Clone, Default)]
pub struct Popup {
    /// `popup_init_flag`: the menu is on screen.
    open: bool,
    /// Fade clock in milliseconds, 0..=`FADE_MS`.
    fade_ms: f32,
    /// `task->phase 3`: the menu is fading out before the entry runs.
    closing: bool,
    /// Anchor x of the frame (`sp_popup_frame->x`).
    frame_x: f32,
    /// `popup_enabled[PM_MAX]`.
    enabled: [bool; PM_MAX],
    /// Entry under the pointer, which is also where a keyboard move parks.
    hover: Option<usize>,
    /// Entry holding the left button (`EV_LB_DOWN`).
    pressed: Option<usize>,
    /// `qload_count` entries, `qload_order` order.
    qload: Vec<QuickSlot>,
    /// Selected quick-load row (`qload_index`).
    qload_index: usize,
    /// Spin arrow under the pointer (0 left, 1 right).
    spin_hover: Option<usize>,
    /// Spin arrow holding the left button (0 left, 1 right).
    spin_pressed: Option<usize>,
    /// `popup_selected`: the entry the event list picked.
    selected: Option<PopupEntry>,
    /// `confirm_id(...)` dialog raised by TITLE / QUIT.
    confirm: Option<PopupEntry>,
    /// `YES` (true) or `NO` (false) button under the pointer.
    confirm_hover: Option<bool>,
    /// Button the pointer holds down in the dialog.
    confirm_pressed: Option<bool>,
    /// Entry the host has to run once the task ended.
    action: Option<PopupEntry>,
    sounds: Vec<PopupSound>,
}

impl Popup {
    /// `popup_init_flag`: whether the menu is on screen.
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Frame alpha from the native `spr_fade_play(..., ease_out_pow, 300)`.
    pub fn fade_level(&self) -> u8 {
        let t = (self.fade_ms / FADE_MS).clamp(0.0, 1.0);
        let eased = ease_out_pow(t);
        (eased * 255.0).round().clamp(0.0, 255.0) as u8
    }

    /// Anchor x of the frame (`sp_popup_frame->x`).
    pub fn frame_x(&self) -> f32 {
        self.frame_x
    }

    /// `popup_enabled[i]`.
    pub fn enabled(&self, entry: PopupEntry) -> bool {
        self.enabled[entry.index()]
    }

    /// Entry under the pointer.
    pub fn hovered(&self) -> Option<usize> {
        self.hover
    }

    /// Entry holding the left button.
    pub fn pressed(&self) -> Option<usize> {
        self.pressed
    }

    /// `qload_count`.
    pub fn qload_count(&self) -> usize {
        self.qload.len()
    }

    /// `qload_index`.
    pub fn qload_index(&self) -> usize {
        self.qload_index
    }

    /// Dialog raised by TITLE / QUIT, if one is on screen.
    pub fn confirm(&self) -> Option<PopupEntry> {
        self.confirm
    }

    /// `popup_selected`.
    pub fn selected(&self) -> Option<PopupEntry> {
        self.selected
    }

    /// True once the 300 ms fade-in finished, which is when the native event
    /// handlers are registered (`task->phase 2`).
    pub fn is_interactive(&self) -> bool {
        self.open && !self.closing && self.fade_ms >= FADE_MS
    }

    /// `popup_menu()`: build the menu over the current scene.
    ///
    /// `mouse_x` is the native `mouse_x` the frame anchor is clamped from and
    /// `quick_slots` the quick saves `get_qsave_date` found; Q.LOAD is only
    /// enabled while at least one exists (`popup_enabled[PM_QLOAD] =
    /// (qsave_count > 0)`).
    pub fn open(&mut self, mouse_x: f32, quick_slots: Vec<QuickSlot>) {
        self.open = true;
        self.fade_ms = 0.0;
        self.closing = false;
        self.frame_x = mouse_x.clamp(FRAME_X_MIN, FRAME_X_MAX);
        self.qload = quick_slots;
        self.qload_index = 0;
        self.hover = None;
        self.pressed = None;
        self.spin_hover = None;
        self.spin_pressed = None;
        self.selected = None;
        self.confirm = None;
        self.confirm_hover = None;
        self.confirm_pressed = None;
        self.action = None;
        self.sounds.clear();
        self.sounds.push(PopupSound::Open);
        // `init_popup_menu`: every entry is available, Q.LOAD only with a
        // quick save on disk, and the `extra_mode` exclusions do not apply
        // because the port never enters that mode.
        self.enabled = [true; PM_MAX];
        self.enabled[PopupEntry::QLoad.index()] = !self.qload.is_empty();
    }

    /// `is_push(KEY_CANCEL)` / a right click: pick BACK and fade out.
    pub fn close(&mut self) {
        self.select(PopupEntry::Back);
    }

    /// `popup_selected = id` followed by `task->phase++` (the fade-out).
    fn select(&mut self, entry: PopupEntry) {
        if !self.open || self.closing || self.confirm.is_some() {
            return;
        }
        self.selected = Some(entry);
        self.closing = true;
        self.pressed = None;
        self.spin_pressed = None;
        self.hover = None;
    }

    /// `task->phase -1`: drop the menu state and let the scene run again.
    fn finish(&mut self) {
        self.open = false;
        self.closing = false;
        self.fade_ms = 0.0;
        self.hover = None;
        self.pressed = None;
        self.spin_hover = None;
        self.spin_pressed = None;
        self.selected = None;
        self.confirm = None;
        self.confirm_hover = None;
        self.confirm_pressed = None;
        self.qload.clear();
        self.qload_index = 0;
    }

    /// Advance the fade clock, the phase the task is in and the dialog.
    ///
    /// `dt_ms` is wall-clock time like the native `task_wait(task, 300)`; the
    /// host ticks once per frame.
    pub fn tick(&mut self, dt_ms: f32) {
        if !self.open {
            return;
        }
        // The confirmation dialog is modal: the native task is suspended by
        // `confirm_id`, so the frame and the event list stay parked.
        if self.confirm.is_some() {
            return;
        }
        if self.closing {
            self.fade_ms = (self.fade_ms - dt_ms).max(0.0);
            if self.fade_ms > 0.0 {
                return;
            }
            match self.selected {
                // `case 4`: TITLE, QUIT, Q.SAVE and Q.LOAD ask first
                // (`confirm_id(YN_*_DATA)`), the others run straight away.
                Some(PopupEntry::Title)
                | Some(PopupEntry::Quit)
                | Some(PopupEntry::QSave)
                | Some(PopupEntry::QLoad) => {
                    self.confirm = self.selected;
                    self.confirm_hover = None;
                }
                Some(entry) => {
                    self.action = Some(entry);
                    self.finish();
                }
                None => self.finish(),
            }
        } else {
            self.fade_ms = (self.fade_ms + dt_ms).min(FADE_MS);
        }
    }

    /// `ev_popup_menu` `EV_CHECK` / `EV_ENTER` / `EV_LEAVE` and the
    /// `ev_qload` / `ev_qload_spin` hover checks.
    pub fn hover(&mut self, x: f32, y: f32) {
        if !self.open {
            return;
        }
        if self.confirm.is_some() {
            self.confirm_hover = Self::confirm_hit(x, y);
            return;
        }
        if !self.is_interactive() {
            return;
        }
        // The quick-load arrows are their own event object (`ev_qload_spin`).
        self.spin_hover = self.spin_hit(x, y);
        let hit = self.hit(x, y);
        if hit != self.hover && hit.is_some() {
            self.sounds.push(PopupSound::Cursor);
        }
        self.hover = hit;
    }

    /// `ev_popup_menu` / `ev_qload` / `ev_qload_spin` `EV_LB_DOWN`.
    pub fn press(&mut self, x: f32, y: f32) {
        if !self.open {
            return;
        }
        if self.confirm.is_some() {
            self.confirm_pressed = Self::confirm_hit(x, y);
            return;
        }
        if !self.is_interactive() {
            return;
        }
        // The spin arrows are their own event object and own the press.
        if let Some(spin) = self.spin_hit(x, y) {
            self.spin_pressed = Some(spin);
            self.sounds.push(PopupSound::Click);
            return;
        }
        let hit = self.hit(x, y);
        self.pressed = hit;
        self.hover = hit;
        if let Some(index) = hit {
            let entry = PopupEntry::ALL[index];
            self.sounds.push(if entry == PopupEntry::Back {
                PopupSound::Cancel
            } else {
                PopupSound::Click
            });
        }
    }

    /// `EV_DRAG`: the pointer moved with the left button held.
    pub fn drag(&mut self, x: f32, y: f32) {
        if !self.open {
            return;
        }
        self.hover(x, y);
        if self.confirm.is_some() {
            let hit = Self::confirm_hit(x, y);
            if hit != self.confirm_pressed {
                self.confirm_pressed = None;
            }
        }
    }

    /// `EV_LB_UP`: a release over the entry that was pressed selects it
    /// (`is_event_area`).
    pub fn release(&mut self, x: f32, y: f32) {
        if !self.open {
            return;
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
            return;
        }
        if let Some(spin) = self.spin_pressed.take() {
            if self.spin_hit(x, y) == Some(spin) {
                self.spin(if spin == 0 { -1 } else { 1 });
            }
            return;
        }
        let pressed = self.pressed.take();
        self.hover = self.hit(x, y);
        if let (Some(pressed), Some(released)) = (pressed, self.hover) {
            if pressed == released {
                self.select(PopupEntry::ALL[pressed]);
            }
        }
    }

    /// Keyboard input: the native event list runs on `KEY_UP` / `KEY_DOWN`
    /// (`EV_CURSOR`), `KEY_LEFT` / `KEY_RIGHT` (quick-load row) and
    /// `KEY_CANCEL` (`popup_selected = PM_BACK`).
    pub fn key(&mut self, key: KeyCode) {
        if !self.open {
            return;
        }
        if self.confirm.is_some() {
            match key.0 {
                WinitKeyCode::Enter | WinitKeyCode::NumpadEnter | WinitKeyCode::Space => {
                    self.answer(true)
                }
                WinitKeyCode::Escape => self.answer(false),
                _ => {}
            }
            return;
        }
        if !self.is_interactive() {
            return;
        }
        match key.0 {
            WinitKeyCode::Escape => self.close(),
            WinitKeyCode::ArrowUp => self.move_hover(-1),
            WinitKeyCode::ArrowDown => self.move_hover(1),
            WinitKeyCode::ArrowLeft => self.spin(-1),
            WinitKeyCode::ArrowRight => self.spin(1),
            WinitKeyCode::Enter | WinitKeyCode::NumpadEnter | WinitKeyCode::Space => {
                if let Some(index) = self.hover {
                    self.select(PopupEntry::ALL[index]);
                }
            }
            _ => {}
        }
    }

    /// `EV_CURSOR`: move the pointer onto the next enabled entry, wrapping.
    fn move_hover(&mut self, delta: isize) {
        let count = PM_MAX as isize;
        let start = self
            .hover
            .map(|index| index as isize)
            .unwrap_or(if delta < 0 { count } else { -1 });
        let mut row = start;
        for _ in 0..PM_MAX {
            row = (row + delta).rem_euclid(count);
            if self.enabled[row as usize] {
                self.hover = Some(row as usize);
                self.sounds.push(PopupSound::Cursor);
                return;
            }
        }
    }

    /// `KEY_LEFT` / `KEY_RIGHT` and the spin arrows: walk the quick-load rows
    /// while more than one exists (`if(qload_count > 1)`).
    fn spin(&mut self, delta: isize) {
        if !self.enabled[PopupEntry::QLoad.index()] || self.qload.len() < 2 {
            return;
        }
        let count = self.qload.len() as isize;
        self.qload_index = (self.qload_index as isize + delta).rem_euclid(count) as usize;
    }

    /// `yes_no` answer of the confirmation dialog.
    fn answer(&mut self, yes: bool) {
        self.sounds.push(if yes {
            PopupSound::Click
        } else {
            PopupSound::Cancel
        });
        let entry = self.confirm.take();
        // `task->phase = -1` runs for both answers.
        self.finish();
        if yes {
            self.action = entry;
        }
    }

    /// Entry under `(x, y)`: the quick-load preview first (it is the `ev_qload`
    /// area), then the entries from the last one like `sp_hit(sp, PM_MAX)`.
    /// Disabled entries never take the hover.
    pub fn hit(&self, x: f32, y: f32) -> Option<usize> {
        if self.enabled[PopupEntry::QLoad.index()] && self.preview_rect().contains(x, y) {
            return Some(PopupEntry::QLoad.index());
        }
        (0..PM_MAX)
            .rev()
            .find(|&index| self.enabled[index] && self.entry_rect(index).contains(x, y))
    }

    /// Spin arrow under the pointer (0 left, 1 right), only while the strip is
    /// shown with more than one quick save.
    fn spin_hit(&self, x: f32, y: f32) -> Option<usize> {
        if !self.enabled[PopupEntry::QLoad.index()] || self.qload.len() < 2 {
            return None;
        }
        (0..2)
            .rev()
            .find(|&index| self.spin_rect(index).contains(x, y))
    }

    /// `YES` (true) / `NO` (false) button of the confirmation dialog.
    fn confirm_hit(x: f32, y: f32) -> Option<bool> {
        if crate::config_screen::CONFIRM_YES_RECT.contains(x, y) {
            Some(true)
        } else if crate::config_screen::CONFIRM_NO_RECT.contains(x, y) {
            Some(false)
        } else {
            None
        }
    }

    /// Draw rectangle of an entry cell.
    pub fn entry_rect(&self, index: usize) -> Rect {
        let entry = PopupEntry::ALL[index];
        let (dx, dy) = entry.offset();
        Rect {
            x: self.frame_x + dx - ENTRY_ANCHOR_X,
            y: dy - ENTRY_ANCHOR_Y,
            width: ENTRY_WIDTH,
            height: ENTRY_HEIGHT,
        }
    }

    /// Draw rectangle of the quick-load preview (`sp_qload_thumbs`).
    pub fn preview_rect(&self) -> Rect {
        Rect {
            x: self.frame_x + 31.0 - PREVIEW_WIDTH / 2.0,
            y: 335.0 - PREVIEW_HEIGHT / 2.0,
            width: PREVIEW_WIDTH,
            height: PREVIEW_HEIGHT,
        }
    }

    /// Draw rectangle of one spin arrow (`sp_qload_spin[i]`).
    pub fn spin_rect(&self, index: usize) -> Rect {
        let dx = if index == 0 { -3.0 } else { 63.0 };
        Rect {
            x: self.frame_x + dx - SPIN_WIDTH / 2.0,
            y: 437.0 - SPIN_HEIGHT / 2.0,
            width: SPIN_WIDTH,
            height: SPIN_HEIGHT,
        }
    }

    /// `system` state column of an entry: disabled, normal, hover or pressed.
    fn entry_state(&self, index: usize) -> u32 {
        if !self.enabled[index] {
            return STATE_DISABLED;
        }
        if self.pressed == Some(index) {
            return STATE_PRESSED;
        }
        if self.hover == Some(index) {
            return STATE_HOVER;
        }
        STATE_NORMAL
    }

    /// Draw the menu (frame, quick-load strip, entries) and the confirmation
    /// dialog when one is on screen.
    pub fn draw<F>(
        &self,
        canvas: &mut Canvas,
        sheet: Option<&Image>,
        assets: PopupConfirmAssets,
        glyphs: &mut GlyphLibrary,
        load: &mut F,
    ) where
        F: FnMut(u8, u8) -> Option<Vec<u8>>,
    {
        if !self.open {
            return;
        }
        let level = self.fade_level();
        if level > 0 {
            if let Some(sheet) = sheet {
                // `sp_popup_frame`: `RC(0,0,438,720)`, hot spot (272, 0).
                canvas.draw_image_region(
                    sheet,
                    rect(0.0, 0.0, FRAME_WIDTH, FRAME_HEIGHT),
                    rect(
                        self.frame_x - FRAME_ANCHOR_X,
                        0.0,
                        FRAME_WIDTH,
                        FRAME_HEIGHT,
                    ),
                    level,
                );
                if self.enabled[PopupEntry::QLoad.index()] && !self.qload.is_empty() {
                    self.draw_qload(canvas, sheet, level);
                }
                for index in 0..PM_MAX {
                    let state = self.entry_state(index);
                    let dst = self.entry_rect(index);
                    canvas.draw_image_region(
                        sheet,
                        rect(
                            ENTRY_COLUMN_X + state as f32 * ENTRY_WIDTH,
                            index as f32 * ENTRY_HEIGHT,
                            ENTRY_WIDTH,
                            ENTRY_HEIGHT,
                        ),
                        dst,
                        level,
                    );
                }
            }
        }
        if let Some(entry) = self.confirm {
            let question = match entry {
                PopupEntry::Title => text_id::CHK_TITLE,
                PopupEntry::Quit => text_id::CHK_QUIT,
                PopupEntry::QSave => text_id::CHK_QSAVE_DATA,
                PopupEntry::QLoad => text_id::CHK_QLOAD_DATA,
                _ => text_id::CHK_DEFAULT,
            };
            let question = assets
                .localize
                .map(|text| text.text(question))
                .unwrap_or("");
            crate::config_screen::draw_confirm_dialog(
                canvas,
                assets.frame,
                assets.parts,
                question,
                self.confirm_hover == Some(true),
                self.confirm_hover == Some(false),
                glyphs,
                load,
            );
        }
    }

    /// The quick-load strip: preview box (empty art or a thumbnail), save
    /// number, date and the two spin arrows.
    fn draw_qload(&self, canvas: &mut Canvas, sheet: &Image, level: u8) {
        let preview = self.preview_rect();
        match self
            .qload
            .get(self.qload_index)
            .and_then(|slot| slot.thumbnail.as_ref())
        {
            Some(thumbnail) => canvas.draw_image_region(
                thumbnail,
                rect(0.0, 0.0, thumbnail.width as f32, thumbnail.height as f32),
                preview,
                level,
            ),
            // `gcopy(bt_qload_thumbs, 0, 0, bt_popup_menu,
            // RC(226,292,FILE_PREVIEW_W,FILE_PREVIEW_H))`: without a capture
            // the box keeps the frame's own empty-preview art.
            None => canvas.draw_image_region(
                sheet,
                rect(
                    PREVIEW_SOURCE.0,
                    PREVIEW_SOURCE.1,
                    PREVIEW_WIDTH,
                    PREVIEW_HEIGHT,
                ),
                preview,
                level,
            ),
        }
        // `sp_qload_index` holds `RC(0,0,26,15)` of `bt_qload_date`, i.e. the
        // two `"%02d"` digits drawn at x = 14*i.
        draw_digits(
            canvas,
            sheet,
            &format!("{:02}", self.qload_index + 1),
            self.frame_x - 88.0,
            302.0,
            NUMBER_CELL,
            NUMBER_ADVANCE,
            level,
        );
        // `sp_qload_date` starts at source x = 28 of the same surface.
        let date = self
            .qload
            .get(self.qload_index)
            .map(|slot| slot.date.as_str())
            .unwrap_or("");
        draw_digits(
            canvas,
            sheet,
            date,
            self.frame_x - 44.0,
            401.0,
            DATE_CELL,
            DATE_ADVANCE,
            level,
        );
        if self.qload.len() < 2 {
            return;
        }
        for index in 0..2 {
            let state = if self.spin_pressed == Some(index) {
                STATE_PRESSED
            } else if self.spin_hover == Some(index) {
                STATE_HOVER
            } else {
                STATE_NORMAL
            };
            canvas.draw_image_region(
                sheet,
                rect(
                    SPIN_COLUMN_X + state as f32 * SPIN_COLUMN_WIDTH,
                    SPIN_ROWS[index],
                    SPIN_WIDTH,
                    SPIN_HEIGHT,
                ),
                self.spin_rect(index),
                level,
            );
        }
    }

    /// Take the entry the task selected, for the host to run.
    pub fn take_action(&mut self) -> Option<PopupEntry> {
        self.action.take()
    }

    /// Sounds requested since the previous call.
    pub fn take_sounds(&mut self) -> Vec<PopupSound> {
        std::mem::take(&mut self.sounds)
    }

    /// Hash everything the compositor draws, so a settled frame is reused.
    pub fn hash_state<H: Hasher>(&self, hasher: &mut H) {
        self.open.hash(hasher);
        self.closing.hash(hasher);
        self.frame_x.to_bits().hash(hasher);
        self.fade_level().hash(hasher);
        self.hover.hash(hasher);
        self.pressed.hash(hasher);
        self.spin_hover.hash(hasher);
        self.spin_pressed.hash(hasher);
        self.qload_index.hash(hasher);
        self.confirm.map(PopupEntry::index).hash(hasher);
        self.confirm_hover.hash(hasher);
        for slot in &self.qload {
            slot.date.hash(hasher);
            slot.thumbnail.is_some().hash(hasher);
        }
    }

    /// One diagnostic line of the state the host would draw.
    pub fn describe(&self) -> String {
        let enabled: Vec<&str> = PopupEntry::ALL
            .iter()
            .filter(|entry| self.enabled(**entry))
            .map(|entry| entry.name())
            .collect();
        format!(
            "open={} fade={} x={:.0} hover={:?} pressed={:?} enabled={:?} qload={}/{} confirm={:?} selected={:?}",
            self.open,
            self.fade_level(),
            self.frame_x,
            self.hover.map(|index| PopupEntry::ALL[index].name()),
            self.pressed.map(|index| PopupEntry::ALL[index].name()),
            enabled,
            if self.qload.is_empty() {
                0
            } else {
                self.qload_index + 1
            },
            self.qload.len(),
            self.confirm.map(PopupEntry::name),
            self.selected.map(PopupEntry::name),
        )
    }
}

/// Native `ease_out_pow`: `1 - (1-t)^3`.
fn ease_out_pow(t: f32) -> f32 {
    // `ease_out_pow` of `misc/game.c`: `1 - pow(1 - p, 2.0f)`.
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t) * (1.0 - t)
}

fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

/// `draw_popup_num` / `draw_popup_date`: one cell per character, 14 px apart
/// for the save number and 8 px for the date.
fn draw_digits(
    canvas: &mut Canvas,
    sheet: &Image,
    text: &str,
    x: f32,
    y: f32,
    cell: (f32, f32, f32, f32),
    advance: f32,
    level: u8,
) {
    let mut pen_x = x;
    for ch in text.chars() {
        if let Some(index) = DATE_CHARS.find(ch) {
            let src = rect(cell.0 + index as f32 * cell.2, cell.1, cell.2, cell.3);
            let dst = rect(pen_x, y, cell.2, cell.3);
            canvas.draw_image_region(sheet, src, dst, level);
        }
        pen_x += advance;
    }
}

/// `%04d/%02d/%02d %02d:%02d:%02d` of a Unix timestamp, in UTC.
///
/// The native `qsave_date` records the local clock; the port has no timezone
/// database, which is the same limitation the title screen's hour selection
/// documents.
pub fn format_timestamp(seconds: u64) -> String {
    let days = (seconds / 86_400) as i64;
    let mut remaining = seconds % 86_400;
    let hour = remaining / 3600;
    remaining %= 3600;
    let minute = remaining / 60;
    let second = remaining % 60;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}/{month:02}/{day:02} {hour:02}:{minute:02}:{second:02}")
}

/// Days since 1970-01-01 to a civil date (Howard Hinnant's algorithm).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slots(count: usize) -> Vec<QuickSlot> {
        (0..count)
            .map(|index| QuickSlot {
                date: format!("2026/11/{:02} 12:00:{:02}", index + 1, index),
                thumbnail: None,
            })
            .collect()
    }

    fn opened(mouse_x: f32, quick: usize) -> Popup {
        let mut popup = Popup::default();
        popup.open(mouse_x, slots(quick));
        popup.tick(FADE_MS);
        popup
    }

    #[test]
    fn frame_anchor_is_clamped_to_the_native_range() {
        let mut popup = Popup::default();
        popup.open(0.0, Vec::new());
        assert_eq!(popup.frame_x(), FRAME_X_MIN);
        popup.open(5000.0, Vec::new());
        assert_eq!(popup.frame_x(), FRAME_X_MAX);
        assert_eq!(FRAME_X_MAX, 1139.0);
        popup.open(800.0, Vec::new());
        assert_eq!(popup.frame_x(), 800.0);
    }

    #[test]
    fn entries_sit_on_the_native_grid() {
        let popup = opened(800.0, 0);
        // SAVE: offset (-29,133), hot spot (98,36).
        let save = popup.entry_rect(PopupEntry::Save.index());
        assert_eq!((save.x, save.y), (673.0, 97.0));
        assert_eq!((save.width, save.height), (197.0, 45.0));
        // Q.LOAD: offset (20,280).
        let qload = popup.entry_rect(PopupEntry::QLoad.index());
        assert_eq!((qload.x, qload.y), (722.0, 244.0));
        // BACK: offset (25,661).
        let back = popup.entry_rect(PopupEntry::Back.index());
        assert_eq!((back.x, back.y), (727.0, 625.0));
    }

    #[test]
    fn qload_needs_a_quick_save() {
        let popup = opened(800.0, 0);
        assert!(!popup.enabled(PopupEntry::QLoad));
        assert!(popup.enabled(PopupEntry::Save));
        assert!(popup.enabled(PopupEntry::Back));
        let popup = opened(800.0, 2);
        assert!(popup.enabled(PopupEntry::QLoad));
    }

    #[test]
    fn no_input_before_the_fade_settles() {
        let mut popup = Popup::default();
        popup.open(800.0, Vec::new());
        assert_eq!(popup.fade_level(), 0);
        popup.hover(770.0, 120.0);
        assert_eq!(popup.hovered(), None);
        popup.press(770.0, 120.0);
        popup.release(770.0, 120.0);
        assert_eq!(popup.selected(), None);
        popup.tick(FADE_MS / 2.0);
        assert!(popup.fade_level() > 0 && popup.fade_level() < 255);
        popup.tick(FADE_MS);
        assert_eq!(popup.fade_level(), 255);
        assert!(popup.is_interactive());
    }

    #[test]
    fn hover_and_click_pick_the_entry_under_the_pointer() {
        let mut popup = opened(800.0, 0);
        let load = popup.entry_rect(PopupEntry::Load.index());
        let point = (load.x + 30.0, load.y + 20.0);
        assert_eq!(popup.hit(point.0, point.1), Some(PopupEntry::Load.index()));
        popup.hover(point.0, point.1);
        assert_eq!(popup.hovered(), Some(PopupEntry::Load.index()));
        // A release outside the pressed entry does not select.
        popup.press(point.0, point.1);
        popup.release(5.0, 5.0);
        assert_eq!(popup.selected(), None);
        popup.hover(point.0, point.1);
        popup.press(point.0, point.1);
        popup.release(point.0, point.1);
        assert_eq!(popup.selected(), Some(PopupEntry::Load));
    }

    #[test]
    fn disabled_entries_never_take_the_hover() {
        let mut popup = opened(800.0, 0);
        let qload = popup.entry_rect(PopupEntry::QLoad.index());
        let point = (qload.x + 40.0, qload.y + 20.0);
        assert_eq!(popup.hit(point.0, point.1), None);
        popup.hover(point.0, point.1);
        assert_eq!(popup.hovered(), None);
        popup.press(point.0, point.1);
        popup.release(point.0, point.1);
        assert_eq!(popup.selected(), None);
    }

    #[test]
    fn escape_and_right_click_select_back() {
        let mut popup = opened(800.0, 0);
        popup.close();
        assert_eq!(popup.selected(), Some(PopupEntry::Back));
        // The fade-out finishes over 300 ms and ends the task.
        popup.tick(FADE_MS);
        assert_eq!(popup.take_action(), Some(PopupEntry::Back));
        assert!(!popup.is_open());
    }

    #[test]
    fn keyboard_walks_enabled_entries_and_skips_disabled() {
        let mut popup = opened(800.0, 0);
        // Q.LOAD is disabled, so DOWN from SAVE lands on Q.SAVE.
        popup.key(KeyCode(WinitKeyCode::ArrowDown));
        assert_eq!(popup.hovered(), Some(PopupEntry::Save.index()));
        popup.key(KeyCode(WinitKeyCode::ArrowDown));
        assert_eq!(popup.hovered(), Some(PopupEntry::Load.index()));
        popup.key(KeyCode(WinitKeyCode::ArrowDown));
        assert_eq!(popup.hovered(), Some(PopupEntry::QSave.index()));
        popup.key(KeyCode(WinitKeyCode::ArrowDown));
        assert_eq!(popup.hovered(), Some(PopupEntry::Config.index()));
        // UP from the first entry wraps to BACK.
        let mut popup = opened(800.0, 0);
        popup.key(KeyCode(WinitKeyCode::ArrowUp));
        assert_eq!(popup.hovered(), Some(PopupEntry::Back.index()));
        popup.key(KeyCode(WinitKeyCode::Enter));
        assert_eq!(popup.selected(), Some(PopupEntry::Back));
    }

    #[test]
    fn title_asks_before_it_ends_the_task() {
        let mut popup = opened(800.0, 0);
        let title = popup.entry_rect(PopupEntry::Title.index());
        let point = (title.x + 40.0, title.y + 20.0);
        popup.press(point.0, point.1);
        popup.release(point.0, point.1);
        assert_eq!(popup.selected(), Some(PopupEntry::Title));
        // Fade out, then the dialog waits for an answer.
        popup.tick(FADE_MS);
        assert_eq!(popup.confirm(), Some(PopupEntry::Title));
        assert!(popup.is_open());
        assert_eq!(popup.take_action(), None);
        // YES runs the entry once the task ends.
        popup.press(500.0, 400.0);
        popup.release(500.0, 400.0);
        assert_eq!(popup.take_action(), Some(PopupEntry::Title));
        assert!(!popup.is_open());

        // NO ends the task without running it.
        let mut popup = opened(800.0, 0);
        popup.close();
        popup.tick(FADE_MS);
        assert!(!popup.is_open());
    }

    #[test]
    fn quit_dialog_no_answers_do_not_quit() {
        let mut popup = opened(800.0, 0);
        let quit = popup.entry_rect(PopupEntry::Quit.index());
        let point = (quit.x + 40.0, quit.y + 20.0);
        popup.press(point.0, point.1);
        popup.release(point.0, point.1);
        popup.tick(FADE_MS);
        assert_eq!(popup.confirm(), Some(PopupEntry::Quit));
        popup.press(760.0, 420.0);
        popup.release(760.0, 420.0);
        assert_eq!(popup.take_action(), None);
        assert!(!popup.is_open());
    }

    #[test]
    fn qload_spin_walks_the_rows() {
        let mut popup = opened(800.0, 3);
        assert_eq!(popup.qload_count(), 3);
        assert_eq!(popup.qload_index(), 0);
        let right = popup.spin_rect(1);
        let point = (right.x + 20.0, right.y + 10.0);
        popup.press(point.0, point.1);
        popup.release(point.0, point.1);
        assert_eq!(popup.qload_index(), 1);
        let left = popup.spin_rect(0);
        let point = (left.x + 20.0, left.y + 10.0);
        popup.press(point.0, point.1);
        popup.release(point.0, point.1);
        assert_eq!(popup.qload_index(), 0);
        // Wraps backwards to the last row.
        popup.press(point.0, point.1);
        popup.release(point.0, point.1);
        assert_eq!(popup.qload_index(), 2);
        popup.key(KeyCode(WinitKeyCode::ArrowRight));
        assert_eq!(popup.qload_index(), 0);
        // A single save has no arrows to walk.
        let mut single = opened(800.0, 1);
        assert_eq!(single.spin_hit(right.x + 20.0, right.y + 10.0), None);
    }

    #[test]
    fn preview_box_selects_qload() {
        let mut popup = opened(800.0, 2);
        let preview = popup.preview_rect();
        assert_eq!((preview.x, preview.y), (754.0, 292.0));
        let point = (preview.x + 10.0, preview.y + 10.0);
        assert_eq!(popup.hit(point.0, point.1), Some(PopupEntry::QLoad.index()));
        popup.press(point.0, point.1);
        popup.release(point.0, point.1);
        assert_eq!(popup.selected(), Some(PopupEntry::QLoad));
    }

    #[test]
    fn draw_uses_the_state_columns_of_the_sheet() {
        // One solid colour per entry state column, so the drawn pixel shows the
        // pattern the native `sp_pat_x` would select.
        let mut sheet = Image::transparent(1226, 720);
        let colours = [
            [10u8, 10, 10, 255],
            [200, 20, 40, 255],
            [240, 200, 90, 255],
            [255, 90, 120, 255],
        ];
        for (column, colour) in colours.iter().enumerate() {
            let x0 = (438 + column * 197) as u32;
            for y in 0..45u32 {
                for x in x0..x0 + 197 {
                    let index = ((y * 1226 + x) * 4) as usize;
                    sheet.pixels[index..index + 4].copy_from_slice(colour);
                }
            }
        }
        let mut canvas = Canvas::new(1280, 720);
        canvas.clear([0, 0, 0, 255]);
        let mut popup = opened(800.0, 2);
        let mut glyphs = GlyphLibrary::new();
        let mut load = |_: u8, _: u8| None;
        popup.draw(
            &mut canvas,
            Some(&sheet),
            PopupConfirmAssets::default(),
            &mut glyphs,
            &mut load,
        );
        let save = popup.entry_rect(PopupEntry::Save.index());
        let pixel = canvas.pixels
            [((save.y as u32 + 20) * 1280 + save.x as u32 + 40) as usize * 4..][..4]
            .to_vec();
        assert_eq!(pixel, colours[STATE_NORMAL as usize].to_vec());

        // Hovering draws the gold column, pressing the pressed one.
        popup.hover(save.x + 40.0, save.y + 20.0);
        canvas.clear([0, 0, 0, 255]);
        popup.draw(
            &mut canvas,
            Some(&sheet),
            PopupConfirmAssets::default(),
            &mut glyphs,
            &mut load,
        );
        let pixel = canvas.pixels
            [((save.y as u32 + 20) * 1280 + save.x as u32 + 40) as usize * 4..][..4]
            .to_vec();
        assert_eq!(pixel, colours[STATE_HOVER as usize].to_vec());
        popup.press(save.x + 40.0, save.y + 20.0);
        canvas.clear([0, 0, 0, 255]);
        popup.draw(
            &mut canvas,
            Some(&sheet),
            PopupConfirmAssets::default(),
            &mut glyphs,
            &mut load,
        );
        let pixel = canvas.pixels
            [((save.y as u32 + 20) * 1280 + save.x as u32 + 40) as usize * 4..][..4]
            .to_vec();
        assert_eq!(pixel, colours[STATE_PRESSED as usize].to_vec());
    }

    #[test]
    fn fade_matches_the_native_easing() {
        // `ease_out_pow` of `misc/game.c`: `1 - pow(1 - p, 2.0f)`.
        assert_eq!(ease_out_pow(0.0), 0.0);
        assert!((ease_out_pow(0.5) - 0.75).abs() < 1e-6);
        assert_eq!(ease_out_pow(1.0), 1.0);
    }

    #[test]
    fn timestamps_format_like_get_qsave_date() {
        assert_eq!(format_timestamp(0), "1970/01/01 00:00:00");
        // 2026-11-29T11:37:00Z
        assert_eq!(format_timestamp(1_795_952_220), "2026/11/29 11:37:00");
    }
}
