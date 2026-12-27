//! Save/load screen (`sys\file.c`).
//!
//! The screen the popup's SAVE / LOAD entries and the title's LOAD row open:
//! 21 pages of ten file tabs (pages 0-19 hold the 200 normal saves, page 20
//! the ten quick saves), a page spinner, a save/load mode switch, per-file
//! move / delete / lock buttons, the NEW marker on the newest file, the exit
//! menu (TITLE / QUIT / BACK) and the confirm dialogs
//! (`confirm_id(YN_*_DATA)`).
//!
//! Every number below is the native layout: the sprite tree of
//! `init_storage`, the paint code of `update_file` and the event handlers
//! `ev_page_index` / `ev_page_spin` / `ev_file_mode` / `ev_file_tab` /
//! `ev_file_swap` / `ev_file_delete` / `ev_file_lock` / `ev_exit_menu`.

use crate::input::KeyCode;
use winit::keyboard::KeyCode as WinitKeyCode;
use crate::localize::{Localize, text_id};
use crate::raster::{self, Canvas, GlyphLibrary, Image, Rect};
use crate::savefile::{SaveRecord, SaveTime, FILE_PREVIEW_H, FILE_PREVIEW_W, SAVE_MAX};
use std::sync::Arc;

/// `FILE_WRITE` of `global.h`.
pub const FILE_WRITE: u8 = 0x01;
/// `FILE_ONLY` of `global.h`.
pub const FILE_ONLY: u8 = 0x02;
/// `FILE_LOAD` / `FILE_SAVE` / `FILE_LOAD_ONLY` / `FILE_SAVE_ONLY`.
pub const FILE_LOAD: u8 = 0x00;
pub const FILE_SAVE: u8 = FILE_WRITE;
pub const FILE_LOAD_ONLY: u8 = FILE_ONLY;

/// `FILE_TAB_MAX` of `sys/file.c`.
pub const FILE_TAB_MAX: usize = 10;
/// `FILE_PAGE_MAX` of `sys/file.c`: twenty pages of normal saves plus the
/// quick-save page.
pub const FILE_PAGE_MAX: usize = 21;
/// Tab cell size of `init_storage`.
pub const FILE_TAB_W: f32 = 250.0;
pub const FILE_TAB_H: f32 = 280.0;
pub const FILE_TAB_GAP_X: f32 = 2.0;
pub const FILE_TAB_GAP_Y: f32 = 2.0;

/// Open timeline of `file_task` phase 1 (600 ms, tabs staggered by 30 ms).
pub const OPEN_MS: u32 = 600;
/// Crossfade of `mode_change_task`.
pub const MODE_FADE_MS: u32 = 200;
/// Notice dwell of `notice(31, LT_MSG_SAVED_DATA, 500)`.
pub const NOTICE_MS: u32 = 500;

/// Archive members the screen reads out of `gfx.bin`.
pub const ASSET_PARTS: &str = "sys\\file\\parts.png";
pub const ASSET_INDEX: &str = "sys\\file\\index.png";
pub const ASSET_HELP: &str = "sys\\common\\sys_help.png";
pub const ASSET_QUIT: &str = "sys\\common\\sys_quit.png";
pub const ASSET_SAVE_BG: &str = "sys\\file\\save_bg.png";
pub const ASSET_LOAD_BG: &str = "sys\\file\\load_bg.png";
pub const ASSET_SAVE_TITLE: &str = "sys\\file\\save_title.png";
pub const ASSET_LOAD_TITLE: &str = "sys\\file\\load_title.png";

/// Sprite-sheet rows of `parts.png` (`sp_pat_y` bases).
const TAB_ROW_Y: f32 = 0.0;
const BUTTON_ROW_Y: f32 = 872.0;
const BUTTON_H: f32 = 32.0;

/// Screen-space rect of file tab `index` (`sp_defc` anchor - hot spot).
pub fn tab_rect(index: usize) -> Rect {
    let cx = 136.0 + (index % 5) as f32 * (FILE_TAB_W + FILE_TAB_GAP_X);
    let cy = 223.0 + (index / 5) as f32 * (FILE_TAB_H + FILE_TAB_GAP_Y);
    Rect {
        x: cx - 125.0,
        y: cy - 140.0,
        width: FILE_TAB_W,
        height: FILE_TAB_H,
    }
}

/// Screen-space rect of a child of file tab `index`.
fn tab_child_rect(index: usize, offset: (f32, f32), hot: (f32, f32), size: (f32, f32)) -> Rect {
    let tab = tab_rect(index);
    Rect {
        x: tab.x + 125.0 + offset.0 - hot.0,
        y: tab.y + 140.0 + offset.1 - hot.1,
        width: size.0,
        height: size.1,
    }
}

/// Move button of tab `index` (`sp_file_swap`, `(-18,105)`).
pub fn swap_rect(index: usize) -> Rect {
    tab_child_rect(index, (-18.0, 105.0), (24.0, 16.0), (49.0, 32.0))
}

/// Delete button of tab `index` (`sp_file_delete`, `(32,105)`).
pub fn delete_rect(index: usize) -> Rect {
    tab_child_rect(index, (32.0, 105.0), (24.0, 16.0), (49.0, 32.0))
}

/// Lock button of tab `index` (`sp_file_lock`, `(82,105)`).
pub fn lock_rect(index: usize) -> Rect {
    tab_child_rect(index, (82.0, 105.0), (24.0, 16.0), (49.0, 32.0))
}

/// Rect of page tab `page`; page 20 is the fixed cell at `(428,-300)`.
pub fn page_rect(page: usize) -> Rect {
    let (dx, dy) = if page < FILE_PAGE_MAX - 1 {
        (
            -232.0 + (page % 10) as f32 * 66.0,
            -339.0 + (page / 10) as f32 * 39.0,
        )
    } else {
        (428.0, -300.0)
    };
    Rect {
        x: 640.0 + dx - 32.0,
        y: 360.0 + dy - 19.0,
        width: 65.0,
        height: 38.0,
    }
}

/// Source rect of page tab `page` on `index.png` (three state rows of 38 px
/// stack inside every 114 px block, `sp_pat_y(sp_page_index[id], y, state)`).
pub fn page_source(page: usize, state: u32) -> Rect {
    let (sx, sy) = if page < FILE_PAGE_MAX - 1 {
        ((page % 10) as f32 * 65.0, (page / 10) as f32 * 114.0)
    } else {
        (0.0, 228.0)
    };
    Rect {
        x: sx,
        y: sy + state as f32 * 38.0,
        width: 65.0,
        height: 38.0,
    }
}

/// Rects of the page spinner (`(535,-300)` / `(601,-300)`).
pub fn spin_rects() -> [Rect; 2] {
    [
        Rect {
            x: 640.0 + 535.0 - 32.0,
            y: 360.0 - 300.0 - 19.0,
            width: 65.0,
            height: 38.0,
        },
        Rect {
            x: 640.0 + 601.0 - 32.0,
            y: 360.0 - 300.0 - 19.0,
            width: 65.0,
            height: 38.0,
        },
    ]
}

/// Source rects of the spinner states on `index.png` (`RC(65,228)` / the
/// right arrow two cells over, rows below for hover / press).
pub fn spin_source(spin: usize, state: u32) -> Rect {
    Rect {
        x: if spin == 0 { 65.0 } else { 130.0 },
        y: 228.0 + state as f32 * 38.0,
        width: 65.0,
        height: 38.0,
    }
}

/// Rect of the save/load mode button (`(568,-339)`).
pub fn mode_rect() -> Rect {
    Rect {
        x: 640.0 + 568.0 - 65.0,
        y: 360.0 - 339.0 - 19.0,
        width: 131.0,
        height: 38.0,
    }
}

/// Source rect of the mode button states (`RC(195,228,131,38)`).
pub fn mode_source(state: u32) -> Rect {
    Rect {
        x: 195.0,
        y: 228.0 + state as f32 * 38.0,
        width: 131.0,
        height: 38.0,
    }
}

/// Label column of the mode button (`sp_pat_x(sp_file_mode, 192|195, ...)`).
pub fn mode_label_x(mode_is_write: bool) -> f32 {
    if mode_is_write {
        192.0
    } else {
        195.0
    }
}

/// Rect of the exit-menu frame (`sys_quit.png` centred).
pub fn exit_frame_rect() -> Rect {
    Rect {
        x: 640.0 - 431.0,
        y: 360.0 - 97.0,
        width: 431.0,
        height: 97.0,
    }
}

/// Rects of the three exit entries.
pub fn exit_entry_rects() -> [Rect; 3] {
    [
        Rect {
            x: 640.0 - 309.0 - 56.0,
            y: 360.0 - 31.0 - 24.0,
            width: 112.0,
            height: 48.0,
        },
        Rect {
            x: 640.0 - 189.0 - 49.0,
            y: 360.0 - 31.0 - 24.0,
            width: 99.0,
            height: 48.0,
        },
        Rect {
            x: 640.0 - 71.0 - 51.0,
            y: 360.0 - 31.0 - 24.0,
            width: 102.0,
            height: 48.0,
        },
    ]
}

/// Source rect of an exit entry on `sys_quit.png`
/// (`RC(0|112|211, 97, w, 48)` plus the state rows below).
pub fn exit_entry_source(entry: usize, state: u32) -> Rect {
    let (sx, width) = match entry {
        0 => (0.0, 112.0),
        1 => (112.0, 99.0),
        _ => (211.0, 102.0),
    };
    Rect {
        x: sx,
        y: 97.0 + state as f32 * 48.0,
        width,
        height: 48.0,
    }
}

/// Title label of the screen (`save_title.png` / `load_title.png`).
pub fn title_rect() -> Rect {
    Rect {
        x: 640.0 - 525.0 - 105.0,
        y: 360.0 - 323.0 - 33.0,
        width: 211.0,
        height: 67.0,
    }
}

/// Help bubble at the bottom left (`sys_help.png`).
pub fn help_bubble_rect() -> Rect {
    Rect {
        x: 640.0 - 598.0 - 21.0,
        y: 360.0 + 319.0 - 33.0,
        width: 42.0,
        height: 65.0,
    }
}

/// Embedded-font sheet loader (`gfx\font\<face>\<row>.png`).
pub type GlyphLoader<'a> = &'a mut dyn FnMut(u8, u8) -> Option<Vec<u8>>;

/// `file_mode` of `global.c`: the screen opens in one and the mode button
/// switches between save and load.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScreenMode {
    Load,
    Save,
}

impl ScreenMode {
    /// `file_mode & FILE_WRITE`.
    pub fn is_write(self) -> bool {
        matches!(self, ScreenMode::Save)
    }
}

/// What the screen opens as (`file_mode` the callers set).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenMode {
    /// Popup SAVE (`file_mode = FILE_SAVE`).
    Save,
    /// Popup LOAD (`file_mode = FILE_LOAD`).
    Load,
    /// Title LOAD (`file_mode = FILE_LOAD_ONLY`): no mode switch.
    LoadOnly,
}

impl OpenMode {
    pub fn file_mode(self) -> u8 {
        match self {
            OpenMode::Save => FILE_SAVE,
            OpenMode::Load => FILE_LOAD,
            OpenMode::LoadOnly => FILE_LOAD_ONLY,
        }
    }

    pub fn screen(self) -> ScreenMode {
        if self.file_mode() & FILE_WRITE != 0 {
            ScreenMode::Save
        } else {
            ScreenMode::Load
        }
    }
}

/// `confirm_id(YN_*_DATA)` questions of the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Question {
    Save,
    Overwrite,
    Load,
    Delete,
    Title,
    Quit,
}

impl Question {
    /// `confirm_message[]` -> `LT_CHK_*` id.
    pub fn localize_id(self) -> u32 {
        match self {
            Question::Save => text_id::CHK_SAVE_DATA,
            Question::Overwrite => text_id::CHK_OVERWRITE_DATA,
            Question::Load => text_id::CHK_LOAD_DATA,
            Question::Delete => text_id::CHK_DELETE_DATA,
            Question::Title => text_id::CHK_TITLE,
            Question::Quit => text_id::CHK_QUIT,
        }
    }
}

/// Actions the engine runs for the screen (`file_task` phases 2-4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileAction {
    /// `save_game_data(n)`.
    Save(usize),
    /// `load_game_data(n)`; the screen closes when it succeeds.
    Load(usize),
    /// `delete_data(n)`.
    Delete(usize),
    /// `swap_data(a, b)`.
    Swap(usize, usize),
    /// `set_lock_file(slot, value)`.
    Lock(usize, bool),
    /// TITLE of the exit menu.
    ShowTitle,
    /// QUIT of the exit menu.
    Quit,
    /// BACK, Escape or a finished load closed the screen.
    Closed,
}

/// Sounds the native event handlers play.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileSound {
    Cursor,
    Click,
    Decide,
    Cancel,
}

impl FileSound {
    /// The system sound name (`SND_*` of `global.h`).
    pub fn name(self) -> &'static str {
        match self {
            FileSound::Cursor => "sys_cursor",
            FileSound::Click => "sys_click",
            FileSound::Decide => "sys_yes",
            FileSound::Cancel => "sys_no",
        }
    }
}

/// What one file tab paints (`update_file` of `sys/file.c`).
#[derive(Debug, Clone, Default)]
pub struct FileTabView {
    pub exists: bool,
    pub locked: bool,
    /// `save_temp->var[VAR_DAY]`.
    pub day: i32,
    /// `save_temp->var[VAR_ROUTE]`.
    pub route: i32,
    /// `file_time[num]`.
    pub time: Option<SaveTime>,
    /// Last message of `get_save_data_message`.
    pub message: String,
    /// Speaker name of the last message, drawn before it.
    pub speaker: String,
    /// Decoded preview thumbnail.
    pub preview: Option<Image>,
}

/// Registries the tab painter needs (`get_save_data_message`).
pub struct FileView<'a> {
    /// Localised texts, for the cleared-data line.
    pub localize: Option<&'a Localize>,
    /// Packed message id -> raw text (`get_script_mess`).
    pub message: &'a dyn Fn(u32) -> Option<String>,
    /// Speaker row -> display name (`get_chara_name`).
    pub name: &'a dyn Fn(i32) -> Option<String>,
}

/// Widget under the pointer, in event-priority order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Hit {
    None,
    Page(usize),
    Spin(usize),
    Mode,
    Tab(usize),
    Swap(usize),
    Delete(usize),
    Lock(usize),
    Exit(usize),
}

/// The screen state. Saves and loads go through [`FileAction`] so the engine
/// layer owns the files, exactly like `file_task` phase 3 calls
/// `save_game_data` / `load_game_data`.
pub struct FileScreen {
    pub mode: ScreenMode,
    /// `FILE_ONLY`: no mode switch, no saving (the title's LOAD row).
    only: bool,
    /// `selected_page`.
    pub page: usize,
    /// Per-tab cache, refreshed on page changes and after writes.
    tabs: Vec<FileTabView>,
    /// Lock bits of the current page (`system->file_lock`).
    locks: [bool; FILE_TAB_MAX],
    hover: Hit,
    pressed: Option<Hit>,
    /// Pointer position the last `hover` saw.
    cursor: (f32, f32),
    /// `edit_file[0]`: the source slot of a move (`EDIT_SWAP`).
    pub edit_source: Option<usize>,
    /// Pending confirm dialog and the slot it acts on.
    pub confirm: Option<(Question, usize)>,
    confirm_hover: Option<bool>,
    confirm_pressed: Option<bool>,
    /// Open fade clock (`file_task` phase 1).
    open_ms: u32,
    /// Mode-switch crossfade clock, running while `Some`.
    mode_fade_ms: Option<u32>,
    /// Capture of the screen before the mode switch (`PAGE01`).
    mode_fade_from: Option<Canvas>,
    /// Closing fade.
    closing: bool,
    close_ms: u32,
    /// The saved-data notice (`notice(31, LT_MSG_SAVED_DATA, 500)`).
    notice_ms: Option<u32>,
    /// The blink clock of the move-mode frame (`blink_file_task`).
    blink_ms: u32,
    /// The action the engine has to run once.
    action: Option<FileAction>,
    /// The screen is done and should be dropped.
    done: bool,
    sounds: Vec<FileSound>,
}

impl Default for FileScreen {
    fn default() -> Self {
        Self::new()
    }
}

impl FileScreen {
    /// `file_task` phase 0 (`init_storage`).
    pub fn new() -> Self {
        Self {
            mode: ScreenMode::Load,
            only: false,
            page: 0,
            tabs: (0..FILE_TAB_MAX).map(|_| FileTabView::default()).collect(),
            locks: [false; FILE_TAB_MAX],
            hover: Hit::None,
            pressed: None,
            cursor: (0.0, 0.0),
            edit_source: None,
            confirm: None,
            confirm_hover: None,
            confirm_pressed: None,
            open_ms: 0,
            mode_fade_ms: None,
            mode_fade_from: None,
            closing: false,
            close_ms: 0,
            notice_ms: None,
            blink_ms: 0,
            action: None,
            done: false,
            sounds: Vec::new(),
        }
    }

    /// `init_storage`: mode, initial page (the newest file's page) and the
    /// first tab cache.
    pub fn open(&mut self, mode: OpenMode, latest: Option<usize>) {
        self.mode = mode.screen();
        self.only = mode.file_mode() & FILE_ONLY != 0;
        self.page = 0;
        if let Some(latest) = latest {
            // `selected_page = latest / FILE_TAB_MAX`, capped to the pages the
            // screen shows (the auto slot is not on any page).
            if latest < SAVE_MAX {
                self.page = (latest / FILE_TAB_MAX).min(FILE_PAGE_MAX - 1);
            }
        }
        self.open_ms = 0;
        self.closing = false;
        self.close_ms = 0;
        self.done = false;
        self.action = None;
        self.confirm = None;
        self.confirm_hover = None;
        self.confirm_pressed = None;
        self.edit_source = None;
        self.notice_ms = None;
        self.mode_fade_ms = None;
        self.mode_fade_from = None;
        self.hover = Hit::None;
        self.pressed = None;
        self.sounds.clear();
    }

    pub fn is_open(&self) -> bool {
        !self.done
    }

    /// True once the 600 ms open animation settled, which is when the native
    /// task registers the event handlers (`file_task` phase 2).
    pub fn is_interactive(&self) -> bool {
        self.is_open() && !self.closing && self.open_ms >= OPEN_MS
    }

    /// Headless driver hook: jump to a page (the tabs re-read through the
    /// engine's page-change hook).
    pub fn debug_set_page(&mut self, page: usize) {
        self.page = page.min(FILE_PAGE_MAX - 1);
    }

    /// The action the engine has to run, if any.
    pub fn take_action(&mut self) -> Option<FileAction> {
        self.action.take()
    }

    /// Sounds requested since the previous call.
    pub fn take_sounds(&mut self) -> Vec<FileSound> {
        std::mem::take(&mut self.sounds)
    }

    /// Slot number of a tab under the current page.
    pub fn slot_of(&self, tab: usize) -> usize {
        self.page * FILE_TAB_MAX + tab
    }

    /// `file_task` clocks.
    pub fn tick(&mut self, dt_ms: u32) {
        if self.done {
            return;
        }
        if self.closing {
            self.close_ms = self.close_ms.saturating_add(dt_ms);
            if self.close_ms >= 200 {
                self.done = true;
                if self.action.is_none() {
                    self.action = Some(FileAction::Closed);
                }
            }
            return;
        }
        self.open_ms = self.open_ms.saturating_add(dt_ms).min(OPEN_MS);
        self.blink_ms = self.blink_ms.wrapping_add(dt_ms);
        if let Some(fade) = &mut self.mode_fade_ms {
            *fade = fade.saturating_add(dt_ms);
            if *fade >= MODE_FADE_MS {
                self.mode_fade_ms = None;
                self.mode_fade_from = None;
            }
        }
        if let Some(notice) = &mut self.notice_ms {
            *notice = notice.saturating_add(dt_ms);
            if *notice >= NOTICE_MS {
                self.notice_ms = None;
            }
        }
    }

    /// Close the screen the way phase 5 does (`load_index` set or BACK).
    pub fn close(&mut self) {
        if !self.closing {
            self.closing = true;
            self.close_ms = 0;
            self.confirm = None;
        }
    }

    /// Refresh the tab cache and the lock bits (`update_file`).
    pub fn refresh_tabs(&mut self, slots: &[FileTabView], locks: [bool; FILE_TAB_MAX]) {
        for (index, view) in self.tabs.iter_mut().enumerate() {
            if let Some(slot) = slots.get(index) {
                *view = slot.clone();
            }
            // `is_locked_file`: the lock bits live in the system data and the
            // tab views mirror them.
            view.locked = locks[index];
        }
        self.locks = locks;
    }

    fn is_locked(&self, tab: usize) -> bool {
        self.locks.get(tab).copied().unwrap_or(false)
    }

    /// `ev_file_tab` `EV_CHECK`: selectable tabs of the current page.
    fn tab_selectable(&self, tab: usize) -> bool {
        let slot = self.slot_of(tab);
        if slot >= SAVE_MAX {
            return false;
        }
        if self.edit_source.is_some() {
            return !self.is_locked(tab);
        }
        // Writing over a locked file is refused (`ev_file_tab`).
        !(self.mode.is_write()
            && self.tabs.get(tab).map(|view| view.exists).unwrap_or(false)
            && self.is_locked(tab))
    }

    fn pointer_in(rect: &Rect, x: f32, y: f32) -> bool {
        rect.contains(x, y)
    }

    /// The widget under the pointer (`EV_CHECK` of the event list).
    fn hit(&self, x: f32, y: f32) -> Hit {
        if self.confirm.is_some() {
            return Hit::None;
        }
        // The exit menu sits above the tabs on the right; the native registers
        // it last, but its entries never overlap the tabs.
        for entry in (0..3).rev() {
            if Self::pointer_in(&exit_entry_rects()[entry], x, y) {
                return Hit::Exit(entry);
            }
        }
        for tab in (0..FILE_TAB_MAX).rev() {
            if let Some(button) = self.tab_button_hit(tab, x, y) {
                return button;
            }
            if Self::pointer_in(&tab_rect(tab), x, y) && self.tab_selectable(tab) {
                return Hit::Tab(tab);
            }
        }
        for spin in (0..2).rev() {
            if Self::pointer_in(&spin_rects()[spin], x, y) {
                return Hit::Spin(spin);
            }
        }
        if !self.only && Self::pointer_in(&mode_rect(), x, y) {
            return Hit::Mode;
        }
        for page in (0..FILE_PAGE_MAX).rev() {
            if page != self.page && Self::pointer_in(&page_rect(page), x, y) {
                return Hit::Page(page);
            }
        }
        Hit::None
    }

    fn tab_button_hit(&self, tab: usize, x: f32, y: f32) -> Option<Hit> {
        if self.edit_source.is_some() {
            return None;
        }
        let view = &self.tabs[tab];
        if !view.exists {
            return None;
        }
        let slot = self.slot_of(tab);
        // The lock button exists on every page (the native only shows it on
        // the normal saves, the quick pages hide it with the tab content).
        if Self::pointer_in(&lock_rect(tab), x, y) {
            return Some(Hit::Lock(tab));
        }
        if view.locked {
            return None;
        }
        if Self::pointer_in(&swap_rect(tab), x, y) {
            return Some(Hit::Swap(tab));
        }
        if Self::pointer_in(&delete_rect(tab), x, y) {
            return Some(Hit::Delete(tab));
        }
        let _ = slot;
        None
    }

    /// Mouse move (`EV_CHECK` / `EV_ENTER` / `EV_LEAVE`).
    pub fn hover(&mut self, x: f32, y: f32) {
        self.cursor = (x, y);
        if self.confirm.is_some() {
            self.confirm_hover = self.confirm_hit(x, y);
            return;
        }
        if !self.is_interactive() {
            return;
        }
        let hit = self.hit(x, y);
        if hit != self.hover && hit != Hit::None {
            self.sounds.push(FileSound::Cursor);
        }
        self.hover = hit;
    }

    /// Left press (`EV_LB_DOWN`).
    pub fn press(&mut self, x: f32, y: f32) {
        if self.confirm.is_some() {
            self.confirm_pressed = self.confirm_hit(x, y);
            return;
        }
        if !self.is_interactive() {
            return;
        }
        self.cursor = (x, y);
        let hit = self.hit(x, y);
        if hit != Hit::None {
            self.sounds.push(match hit {
                Hit::Tab(_) => FileSound::Decide,
                _ => FileSound::Click,
            });
        }
        self.pressed = Some(hit);
    }

    /// Left release (`EV_LB_UP`): the selections of the event handlers.
    pub fn release(&mut self, x: f32, y: f32) {
        if self.confirm.is_some() {
            let pressed = self.confirm_pressed.take();
            let hit = self.confirm_hit(x, y);
            self.confirm_hover = hit;
            if pressed.is_some() && pressed == hit {
                self.answer(true);
            }
            return;
        }
        self.cursor = (x, y);
        let pressed = self.pressed.take();
        let hit = self.hit(x, y);
        if pressed != Some(hit) {
            return;
        }
        match hit {
            Hit::None => {}
            Hit::Page(page) => {
                // `ev_page_index` EV_LB_UP: `selected_page = ev->id`.
                self.page = page;
            }
            Hit::Spin(spin) => {
                // `ev_page_spin`: left = previous, right = next.
                self.page = if spin == 0 {
                    (self.page + FILE_PAGE_MAX - 1) % FILE_PAGE_MAX
                } else {
                    (self.page + 1) % FILE_PAGE_MAX
                };
            }
            Hit::Mode => self.switch_mode(),
            Hit::Exit(entry) => match entry {
                0 => self.confirm = Some((Question::Title, 0)),
                1 => self.confirm = Some((Question::Quit, 0)),
                _ => {
                    self.sounds.push(FileSound::Cancel);
                    self.close();
                }
            },
            Hit::Swap(tab) => {
                // `ev_file_swap`: pick the file the move starts from.
                self.edit_source = Some(self.slot_of(tab));
            }
            Hit::Delete(tab) => {
                // `ev_file_delete` -> `confirm_id(YN_DELETE_DATA)`.
                self.confirm = Some((Question::Delete, self.slot_of(tab)));
            }
            Hit::Lock(tab) => {
                // `ev_file_lock` toggles the bit in place.
                self.locks[tab] = !self.locks[tab];
                self.action = Some(FileAction::Lock(self.slot_of(tab), self.locks[tab]));
            }
            Hit::Tab(tab) => {
                let slot = self.slot_of(tab);
                if let Some(source) = self.edit_source {
                    // `EDIT_SWAP`: pick the target and swap the files.
                    self.edit_source = None;
                    if source != slot {
                        self.action = Some(FileAction::Swap(source, slot));
                    }
                    return;
                }
                if self.mode.is_write() {
                    let question = if self.tabs[tab].exists {
                        Question::Overwrite
                    } else {
                        Question::Save
                    };
                    self.confirm = Some((question, slot));
                } else if self.tabs[tab].exists {
                    // Loading a free file does nothing (`file_task` phase 3).
                    self.confirm = Some((Question::Load, slot));
                }
            }
        }
    }

    /// Keyboard: Escape cancels the move mode, closes a dialog or the screen
    /// (`is_push(KEY_CANCEL)` of phase 2).
    pub fn key(&mut self, key: KeyCode) {
        if self.confirm.is_some() {
            match key.0 {
                WinitKeyCode::Enter
                | WinitKeyCode::NumpadEnter
                | WinitKeyCode::Space => self.answer(true),
                WinitKeyCode::Escape => self.answer(false),
                _ => {}
            }
            return;
        }
        if matches!(
            key.0,
            WinitKeyCode::Escape | WinitKeyCode::Backspace
        ) {
            if self.edit_source.is_some() {
                self.edit_source = None;
            } else {
                self.sounds.push(FileSound::Cancel);
                self.close();
            }
        }
    }

    /// The dialog buttons of the shared painter.
    fn confirm_hit(&self, x: f32, y: f32) -> Option<bool> {
        if crate::config_screen::CONFIRM_YES_RECT.contains(x, y) {
            Some(true)
        } else if crate::config_screen::CONFIRM_NO_RECT.contains(x, y) {
            Some(false)
        } else {
            None
        }
    }

    fn answer(&mut self, yes: bool) {
        self.sounds.push(if yes {
            FileSound::Click
        } else {
            FileSound::Cancel
        });
        let question = self.confirm.take();
        if let (Some((question, slot)), true) = (question, yes) {
            match question {
                Question::Save | Question::Overwrite => {
                    self.action = Some(FileAction::Save(slot));
                }
                Question::Load => {
                    self.action = Some(FileAction::Load(slot));
                }
                Question::Delete => {
                    self.action = Some(FileAction::Delete(slot));
                }
                Question::Title => {
                    self.action = Some(FileAction::ShowTitle);
                    self.close();
                }
                Question::Quit => {
                    self.action = Some(FileAction::Quit);
                    self.close();
                }
            }
        }
    }

    /// `mode_change_task`: flip the mode and crossfade for 200 ms.
    pub fn switch_mode(&mut self) {
        self.mode_fade_ms = Some(0);
        self.mode = if self.mode.is_write() {
            ScreenMode::Load
        } else {
            ScreenMode::Save
        };
    }

    /// The capture the crossfade starts from, taken before `switch_mode`.
    pub fn set_mode_fade_from(&mut self, canvas: Canvas) {
        self.mode_fade_from = Some(canvas);
    }

    /// The engine reports the load result: a success closes the screen.
    pub fn load_finished(&mut self, ok: bool) {
        if ok {
            self.close();
        }
    }

    /// The engine reports the save result; the notice shows for 500 ms.
    pub fn save_finished(&mut self, _ok: bool) {
        self.notice_ms = Some(0);
    }

    /// Whether the pointer is over a widget the frame draws (hash input).
    pub fn hash_state<H: std::hash::Hasher>(&self, hasher: &mut H) {
        use std::hash::Hash;
        self.mode.hash(hasher);
        self.page.hash(hasher);
        self.open_ms.hash(hasher);
        self.closing.hash(hasher);
        self.close_ms.hash(hasher);
        self.hover.hash(hasher);
        self.pressed.hash(hasher);
        self.edit_source.hash(hasher);
        self.confirm.hash(hasher);
        self.confirm_hover.hash(hasher);
        self.confirm_pressed.hash(hasher);
        self.notice_ms.hash(hasher);
        self.mode_fade_ms.hash(hasher);
        self.locks.hash(hasher);
        for view in &self.tabs {
            view.exists.hash(hasher);
            view.day.hash(hasher);
            view.route.hash(hasher);
            view.message.hash(hasher);
        }
    }

    /// Draw the whole screen over `canvas`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &self,
        canvas: &mut Canvas,
        assets: &FileAssets,
        backdrop: Option<&Canvas>,
        backdrop_level: u8,
        glyphs: &mut GlyphLibrary,
        load: GlyphLoader<'_>,
    ) {
        if !self.is_open() {
            return;
        }
        // The dimmed capture of the game screen sits under the sheets
        // (`file_bg_page` of `init_storage`).
        if let Some(backdrop) = backdrop {
            blit_canvas(canvas, backdrop, 0, 0, backdrop_level);
        } else {
            canvas.clear([0, 0, 0, 255]);
        }
        let bg = if self.mode.is_write() {
            assets.save_bg.as_ref()
        } else {
            assets.load_bg.as_ref()
        };
        if let Some(bg) = bg {
            canvas.draw_image(
                bg,
                Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 1280.0,
                    height: 720.0,
                },
                255,
            );
        }
        // Title label.
        let title = if self.mode.is_write() {
            assets.save_title.as_ref()
        } else {
            assets.load_title.as_ref()
        };
        if let Some(title) = title {
            let rect = title_rect();
            canvas.draw_image(
                title,
                Rect {
                    x: rect.x,
                    y: rect.y,
                    width: rect.width,
                    height: rect.height,
                },
                255,
            );
        }
        // Page tabs, spinner, mode button.
        let index = assets.index.as_ref();
        for page in 0..FILE_PAGE_MAX {
            let Some(index) = index else { break };
            let rect = page_rect(page);
            let selected = page == self.page;
            let state = if selected {
                2
            } else {
                raster::frame_pattern(self.hover == Hit::Page(page), self.pressed == Some(Hit::Page(page)))
            };
            let level = if selected { 255 } else { self.open_level(0) };
            canvas.draw_image_region(index, page_source(page, state), rect, level);
        }
        if let Some(index) = index {
            for (spin, rect) in spin_rects().iter().enumerate() {
                let state =
                    raster::frame_pattern(self.hover == Hit::Spin(spin), self.pressed == Some(Hit::Spin(spin)));
                canvas.draw_image_region(index, spin_source(spin, state), *rect, 255);
            }
            if !self.only {
                let rect = mode_rect();
                let state = raster::frame_pattern(
                    self.hover == Hit::Mode,
                    self.pressed == Some(Hit::Mode),
                );
                let mut source = mode_source(state);
                source.x = mode_label_x(self.mode.is_write());
                canvas.draw_image_region(index, source, rect, 255);
            }
        }
        // File tabs and their content.
        let Some(parts) = assets.parts.as_ref() else {
            return;
        };
        for tab in 0..FILE_TAB_MAX {
            let rect = tab_rect(tab);
            let slot = self.slot_of(tab);
            if slot >= SAVE_MAX {
                continue;
            }
            // Pattern column switches per tab (`RC((i%2)*250, ...)`), state
            // rows stack below (`sp_pat_y(sp_file_tab[i], 0, state)`).
            let column_x = (tab % 2) as f32 * FILE_TAB_W;
            let state = raster::frame_pattern(
                self.hover == Hit::Tab(tab),
                self.pressed == Some(Hit::Tab(tab)),
            );
            // Open animation: the tabs slide up 50 px and fade in, staggered
            // by 30 ms (`file_task` phase 1).
            let stagger = tab as u32 * 30;
            let t = ((self.open_ms.saturating_sub(stagger)) as f32 / 300.0).clamp(0.0, 1.0);
            let slide = 50.0 * (1.0 - ease_out_sine(t));
            let level = ((self.open_ms.saturating_sub(stagger).min(300) * 255) / 300) as u8;
            canvas.draw_image_region(
                parts,
                Rect {
                    x: column_x,
                    y: TAB_ROW_Y + state as f32 * FILE_TAB_H,
                    width: FILE_TAB_W,
                    height: FILE_TAB_H,
                },
                Rect {
                    x: rect.x,
                    y: rect.y + slide,
                    width: rect.width,
                    height: rect.height,
                },
                level,
            );
            let view = &self.tabs[tab];
            if !view.exists {
                continue;
            }
            let offset = (slide, 0.0);
            self.draw_tab_content(canvas, parts, tab, offset, glyphs, load);
            // Lock / delete / swap buttons.
            let locked = view.locked;
            let buttons: [(Rect, f32, u32, bool); 3] = [
                (swap_rect(tab), 0.0, 0, !locked),
                (delete_rect(tab), 49.0, 0, !locked),
                (lock_rect(tab), 98.0, u32::from(locked), true),
            ];
            for (button_rect, column, state, visible) in buttons {
                if !visible {
                    continue;
                }
                canvas.draw_image_region(
                    parts,
                    Rect {
                        x: column,
                        y: BUTTON_ROW_Y + state as f32 * BUTTON_H,
                        width: 49.0,
                        height: BUTTON_H,
                    },
                    Rect {
                        x: button_rect.x + offset.0,
                        y: button_rect.y,
                        width: 49.0,
                        height: BUTTON_H,
                    },
                    level,
                );
            }
        }
        // NEW marker on the newest file of the page (`update_new_file`).
        if let Some(marker) = self.new_marker_tab() {
            let rect = tab_child_rect(marker, (-38.0, -126.0), (42.0, 14.0), (85.0, 29.0));
            let level = ((self.open_ms.saturating_sub(300).min(300) * 255) / 300) as u8;
            canvas.draw_image_region(
                parts,
                Rect {
                    x: 196.0,
                    y: 840.0,
                    width: 85.0,
                    height: 29.0,
                },
                rect,
                level,
            );
        }
        // Move-mode blink frame (`blink_file_task`).
        if let Some(source) = self.edit_source {
            let tab = source % FILE_TAB_MAX;
            if source / FILE_TAB_MAX == self.page {
                let rect = tab_child_rect(tab, (25.0, -72.0), (42.0, 42.0), (84.0, 84.0));
                let phase = (self.blink_ms as f32 / 500.0 * std::f32::consts::PI).sin();
                let level = (80.0 * phase.abs()) as u8;
                canvas.draw_image_region(
                    parts,
                    Rect {
                        x: 196.0,
                        y: 869.0,
                        width: 84.0,
                        height: 84.0,
                    },
                    rect,
                    level,
                );
            }
        }
        // Help bubble and text (`update_help_id`).
        if let Some(help) = assets.help.as_ref() {
            let rect = help_bubble_rect();
            canvas.draw_image(
                help,
                Rect {
                    x: rect.x,
                    y: rect.y,
                    width: rect.width,
                    height: rect.height,
                },
                255,
            );
        }
        let help_text = if self.edit_source.is_some() {
            assets.text(text_id::DAT_CHOOSE_TO_MOVE)
        } else if self.mode.is_write() {
            assets.text(text_id::DAT_CHOOSE_TO_SAVE)
        } else {
            assets.text(text_id::DAT_CHOOSE_TO_LOAD)
        };
        if !help_text.is_empty() {
            glyphs.draw_text(
                canvas,
                76,
                679 - 8,
                14,
                &help_text,
                [255, 255, 255, 255],
                Some([0, 0, 0, 255]),
                255,
                &mut |face, row| load(face, row),
            );
        }
        // Exit menu.
        if let Some(quit) = assets.quit.as_ref() {
            let frame = exit_frame_rect();
            canvas.draw_image_region(
                quit,
                Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 431.0,
                    height: 97.0,
                },
                frame,
                255,
            );
            for (entry, rect) in exit_entry_rects().iter().enumerate() {
                let state = raster::frame_pattern(
                    self.hover == Hit::Exit(entry),
                    self.pressed == Some(Hit::Exit(entry)),
                );
                canvas.draw_image_region(quit, exit_entry_source(entry, state), *rect, 255);
            }
        }
        // Confirm dialog.
        if let Some((question, _)) = self.confirm {
            let question_text = assets
                .localize
                .as_ref()
                .map(|table| table.text(question.localize_id()).to_string())
                .unwrap_or_default();
            crate::config_screen::draw_confirm_dialog(
                canvas,
                assets.confirm_frame.as_deref(),
                assets.confirm_parts.as_deref(),
                &question_text,
                self.confirm_hover == Some(true),
                self.confirm_hover == Some(false),
                glyphs,
                &mut |face, row| load(face, row),
            );
        }
        // The saved-data notice (`notice(31, LT_MSG_SAVED_DATA, 500)`).
        if self.notice_ms.is_some() {
            let text = assets
                .localize
                .as_ref()
                .map(|table| table.text(text_id::MSG_SAVED_DATA).to_string())
                .unwrap_or_default();
            if !text.is_empty() {
                let width = glyphs.measure(&text, 24) as i64;
                glyphs.draw_text(
                    canvas,
                    (1280 - width) / 2,
                    560,
                    24,
                    &text,
                    [255, 255, 255, 255],
                    Some([0, 0, 0, 255]),
                    255,
                    &mut |face, row| load(face, row),
                );
            }
        }
        // Mode-switch crossfade: the old capture fades out over the new
        // screen (`gcopy(PAGE01, 0, 0, PAGE02, NULL, BLEND(n))`).
        if let (Some(fade_ms), Some(from)) = (self.mode_fade_ms, self.mode_fade_from.as_ref()) {
            let level = (255 - (fade_ms.min(MODE_FADE_MS) * 255 / MODE_FADE_MS)) as u8;
            blit_canvas(canvas, from, 0, 0, level);
        }
    }

    fn open_level(&self, stagger: u32) -> u8 {
        let tick = self.open_ms.saturating_sub(stagger).min(300);
        ((tick * 255) / 300) as u8
    }

    /// The tab the NEW marker sits on: the newest file of the current page.
    fn new_marker_tab(&self) -> Option<usize> {
        let mut best: Option<(SaveTime, usize)> = None;
        for tab in 0..FILE_TAB_MAX {
            let view = &self.tabs[tab];
            if !view.exists {
                continue;
            }
            let Some(time) = view.time else { continue };
            match &best {
                Some((current, _)) if !newer_time(time, *current) => {}
                _ => best = Some((time, tab)),
            }
        }
        best.map(|(_, tab)| tab)
    }

    /// Tab content of `update_file`: number, day, date, route icon, preview
    /// and the last message.
    #[allow(clippy::too_many_arguments)]
    fn draw_tab_content(
        &self,
        canvas: &mut Canvas,
        parts: &Image,
        tab: usize,
        offset: (f32, f32),
        glyphs: &mut GlyphLibrary,
        load: GlyphLoader<'_>,
    ) {
        let view = &self.tabs[tab];
        let rect = tab_rect(tab);
        let y = rect.y + offset.1;
        let base_x = rect.x + offset.0;
        // Data number, three digits from the right (`update_file`).
        let mut number = self.slot_of(tab) + 1;
        let mut x = base_x + 52.0 - 12.0;
        for _ in 0..3 {
            let digit = number % 10;
            canvas.draw_image_region(
                parts,
                Rect {
                    x: 281.0 + digit as f32 * 12.0,
                    y: 888.0,
                    width: 12.0,
                    height: 15.0,
                },
                Rect {
                    x,
                    y: y + 32.0,
                    width: 12.0,
                    height: 15.0,
                },
                255,
            );
            number /= 10;
            x -= 14.0;
        }
        // Day counter (`save_temp->var[VAR_DAY]`).
        if (1..=99).contains(&view.day) {
            canvas.draw_image_region(
                parts,
                Rect {
                    x: 281.0,
                    y: 840.0,
                    width: 45.0,
                    height: 26.0,
                },
                Rect {
                    x: base_x + 21.0,
                    y: y + 60.0,
                    width: 45.0,
                    height: 26.0,
                },
                255,
            );
            let day = view.day;
            canvas.draw_image_region(
                parts,
                Rect {
                    x: 281.0 + (day % 10) as f32 * 16.0,
                    y: 866.0,
                    width: 16.0,
                    height: 22.0,
                },
                Rect {
                    x: base_x + 43.0,
                    y: y + 88.0,
                    width: 16.0,
                    height: 22.0,
                },
                255,
            );
            if day >= 10 {
                canvas.draw_image_region(
                    parts,
                    Rect {
                        x: 281.0 + (day / 10) as f32 * 16.0,
                        y: 866.0,
                        width: 16.0,
                        height: 22.0,
                    },
                    Rect {
                        x: base_x + 27.0,
                        y: y + 88.0,
                        width: 16.0,
                        height: 22.0,
                    },
                    255,
                );
            }
        }
        // Save date, digit cells of `draw_save_date`.
        canvas.draw_image_region(
            parts,
            Rect {
                x: 326.0,
                y: 840.0,
                width: 115.0,
                height: 11.0,
            },
            Rect {
                x: base_x + 85.0,
                y: y + 199.0,
                width: 115.0,
                height: 11.0,
            },
            255,
        );
        if let Some(time) = view.time {
            let text = format!(
                "{:04}/{:02}/{:02} {:02}:{:02}:{:02}",
                time.year, time.month, time.day, time.hour, time.minute, time.second
            );
            let mut pen = base_x + 84.0;
            for ch in text.chars() {
                if let Some(index) = "0123456789/:".find(ch) {
                    canvas.draw_image_region(
                        parts,
                        Rect {
                            x: 281.0 + index as f32 * 7.0,
                            y: 903.0,
                            width: 7.0,
                            height: 11.0,
                        },
                        Rect {
                            x: pen,
                            y: y + 214.0,
                            width: 7.0,
                            height: 11.0,
                        },
                        255,
                    );
                    pen += 8.0;
                } else {
                    pen += 5.0;
                }
            }
        }
        // Route icon (`save_temp->var[VAR_ROUTE]`).
        if (1..=8).contains(&view.route) {
            canvas.draw_image_region(
                parts,
                Rect {
                    x: (view.route - 1) as f32 * 60.0,
                    y: 968.0,
                    width: 60.0,
                    height: 60.0,
                },
                Rect {
                    x: base_x + 20.0,
                    y: y + 200.0,
                    width: 60.0,
                    height: 60.0,
                },
                255,
            );
        }
        // Preview thumbnail.
        if let Some(preview) = &view.preview {
            canvas.draw_image_region(
                preview,
                Rect {
                    x: 0.0,
                    y: 0.0,
                    width: FILE_PREVIEW_W as f32,
                    height: FILE_PREVIEW_H as f32,
                },
                Rect {
                    x: base_x + 73.0,
                    y: y + 25.0,
                    width: FILE_PREVIEW_W as f32,
                    height: FILE_PREVIEW_H as f32,
                },
                255,
            );
        }
        // Last message, 16 px with a 21 px margin (`print(&mess)`).
        if !view.message.is_empty() {
            let mut text = String::new();
            if !view.speaker.is_empty() {
                text.push_str(&view.speaker);
                text.push_str(": ");
            }
            text.push_str(&view.message);
            draw_wrapped_text(
                canvas,
                glyphs,
                &text,
                (base_x + 21.0) as i64,
                (y + 124.0) as i64,
                (FILE_TAB_W - 42.0) as i64,
                16,
                load,
            );
        }
    }
}

/// True when `a` is the newer timestamp (`update_new_file`'s compare).
fn newer_time(a: SaveTime, b: SaveTime) -> bool {
    (a.year, a.month, a.day, a.hour, a.minute, a.second)
        > (b.year, b.month, b.day, b.hour, b.minute, b.second)
}

/// Blit a canvas at a level (`gcopy` with `ALPHA`).
fn blit_canvas(canvas: &mut Canvas, source: &Canvas, x: i64, y: i64, level: u8) {
    let image = Image {
        width: source.width,
        height: source.height,
        pixels: source.pixels.clone(),
    };
    canvas.draw_image(
        &image,
        Rect {
            x: x as f32,
            y: y as f32,
            width: source.width as f32,
            height: source.height as f32,
        },
        level,
    );
}

/// Native `ease_out_sine`: `sin(t * pi / 2)`.
fn ease_out_sine(t: f32) -> f32 {
    (t * std::f32::consts::FRAC_PI_2).sin()
}

/// Word-wrap a line of text into the tab's message box.
fn draw_wrapped_text(
    canvas: &mut Canvas,
    glyphs: &mut GlyphLibrary,
    text: &str,
    x: i64,
    y: i64,
    width: i64,
    size: u32,
    load: GlyphLoader<'_>,
) {
    let mut pen_y = y;
    let mut line = String::new();
    let mut line_width = 0i64;
    let mut flush = |glyphs: &mut GlyphLibrary, line: &str, pen_y: i64| {
        draw_text_line(canvas, glyphs, x, pen_y, size, line, load);
    };
    for ch in text.chars() {
        let advance = raster::glyph_advance(ch, size) as i64;
        if line_width + advance > width && !line.is_empty() {
            flush(glyphs, &line, pen_y);
            pen_y += size as i64 + 1;
            line.clear();
            line_width = 0;
        }
        line.push(ch);
        line_width += advance;
    }
    if !line.is_empty() {
        flush(glyphs, &line, pen_y);
    }
}

/// One line of text through the generic [`GlyphLibrary::draw_text`].
fn draw_text_line(
    canvas: &mut Canvas,
    glyphs: &mut GlyphLibrary,
    x: i64,
    y: i64,
    size: u32,
    text: &str,
    load: GlyphLoader<'_>,
) {
    glyphs.draw_text(
        canvas,
        x,
        y,
        size,
        text,
        [0, 0, 0, 255],
        None,
        255,
        &mut |face, row| load(face, row),
    );
}

/// Decoded sheets of the screen, loaded once per open (`gload` of
/// `init_storage`).
#[derive(Debug, Default)]
pub struct FileAssets {
    pub parts: Option<Image>,
    pub index: Option<Image>,
    pub help: Option<Image>,
    pub quit: Option<Image>,
    pub save_bg: Option<Image>,
    pub load_bg: Option<Image>,
    pub save_title: Option<Image>,
    pub load_title: Option<Image>,
    pub confirm_frame: Option<Arc<Image>>,
    pub confirm_parts: Option<Arc<Image>>,
    pub localize: Option<Arc<Localize>>,
}

impl FileAssets {
    /// Read the sheets out of `gfx.bin`.
    pub fn load(load: &mut dyn FnMut(&str) -> Option<Vec<u8>>) -> Self {
        let mut decode = |name: &str| load(name).and_then(|data| Image::from_png(&data).ok());
        Self {
            parts: decode(ASSET_PARTS),
            index: decode(ASSET_INDEX),
            help: decode(ASSET_HELP),
            quit: decode(ASSET_QUIT),
            save_bg: decode(ASSET_SAVE_BG),
            load_bg: decode(ASSET_LOAD_BG),
            save_title: decode(ASSET_SAVE_TITLE),
            load_title: decode(ASSET_LOAD_TITLE),
            confirm_frame: None,
            confirm_parts: None,
            localize: None,
        }
    }

    pub fn set_confirm_sheets(&mut self, frame: Arc<Image>, parts: Arc<Image>) {
        self.confirm_frame = Some(frame);
        self.confirm_parts = Some(parts);
    }

    pub fn set_localize(&mut self, localize: Arc<Localize>) {
        self.localize = Some(localize);
    }

    /// Localised text of `db_localize.bin`.
    pub fn text(&self, id: u32) -> String {
        self.localize
            .as_ref()
            .map(|table| table.text(id).to_string())
            .unwrap_or_default()
    }
}

/// Build the last-message line of a save record (`get_save_data_message` of
/// `sys/file.c`): the speaker name, the message with its reference values and
/// a surrounding bracket pair stripped.
pub fn record_message(record: &SaveRecord, view: &FileView<'_>) -> String {
    let image = &record.image;
    if image.msg_count == 0 {
        // `sprintf(text, loc_text(LT_DAT_CLEARD_DATA), to_zen_num(...))`
        let cleared = view
            .localize
            .map(|table| table.text(text_id::DAT_CLEARD_DATA).to_string())
            .filter(|text| !text.is_empty())
            .unwrap_or_else(|| "クリアデータ%s".to_string());
        let number = to_zen_num(image.clear_count);
        return cleared.replace("%s", &number).replace("%d", &number);
    }
    let msg = &image.msg[0];
    let mut text = String::new();
    if msg.name > 0 {
        if let Some(name) = (view.name)(msg.name as i32) {
            text.push_str(&name);
            text.push_str(": ");
        }
    }
    if let Some(raw) = (view.message)(msg.mess) {
        let expanded = crate::script::expand_text_values(&raw, &msg.val);
        let stripped = remove_tag(&expanded);
        text.push_str(&trim_bracket_pair(&stripped));
    }
    text
}

/// `to_zen_num`: the digits of `n` in full width.
fn to_zen_num(value: u32) -> String {
    value
        .to_string()
        .chars()
        .map(|ch| char::from_u32('０' as u32 + ch.to_digit(10).unwrap_or(0)).unwrap_or(ch))
        .collect()
}

/// `remove_tag` of `lithium.c`: strip `<...>` markup, keeping `<img`.
fn remove_tag(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '<' {
            out.push(ch);
            continue;
        }
        // `<img` survives (`*dest++ = '<'` and the scan continues at `i`).
        let rest: String = chars.clone().take(3).collect();
        if rest == "img" {
            out.push('<');
            continue;
        }
        let _ = &rest;
        for skip in chars.by_ref() {
            if skip == '>' {
                break;
            }
        }
    }
    out
}

/// The trailing `check_bracket` block of `get_save_data_message`: when the
/// text opens with a bracket its closer closes, drop both.
fn trim_bracket_pair(text: &str) -> &str {
    const OPENERS: &str = "「『（〈《【〔";
    const CLOSERS: &str = "」』〉》】〕";
    let mut chars = text.chars();
    let Some(first) = chars.next() else {
        return text;
    };
    let Some(pair) = OPENERS.find(first).map(|at| {
        CLOSERS
            .chars()
            .nth(at)
            .unwrap_or(first)
    }) else {
        return text;
    };
    let mut trimmed = text;
    if trimmed.ends_with(pair) {
        trimmed = &trimmed[..trimmed.len() - pair.len_utf8()];
    }
    &trimmed[first.len_utf8()..]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::savefile::SaveImage;

    /// Geometry of `init_storage`.
    #[test]
    fn widget_rects_follow_the_native_layout() {
        let tab = tab_rect(0);
        assert_eq!((tab.x, tab.y), (11.0, 83.0));
        assert_eq!((tab.width, tab.height), (250.0, 280.0));
        let tab5 = tab_rect(5);
        assert_eq!((tab5.x, tab5.y), (11.0, 365.0));
        let swap = swap_rect(0);
        assert_eq!((swap.x, swap.y), (94.0, 312.0));
        let page = page_rect(0);
        assert_eq!((page.x, page.y), (376.0, 2.0));
        let page20 = page_rect(20);
        assert_eq!((page20.x, page20.y), (1036.0, 41.0));
        let mode = mode_rect();
        assert_eq!((mode.x, mode.y), (1143.0, 2.0));
        let title = title_rect();
        assert_eq!((title.x, title.y), (10.0, 4.0));
        let help = help_bubble_rect();
        assert_eq!((help.x, help.y), (21.0, 646.0));
        let exits = exit_entry_rects();
        assert_eq!((exits[0].x, exits[0].y), (275.0, 305.0));
        assert_eq!((exits[1].x, exits[1].y), (402.0, 305.0));
        assert_eq!((exits[2].x, exits[2].y), (518.0, 305.0));
    }

    /// Page tabs select their page; the spinner wraps.
    #[test]
    fn pages_move_like_the_event_handlers() {
        let mut screen = FileScreen::new();
        screen.open(OpenMode::Load, None);
        screen.tick(OPEN_MS);
        let spins = spin_rects();
        let right = &spins[1];
        screen.press(right.x + 1.0, right.y + 1.0);
        screen.release(right.x + 1.0, right.y + 1.0);
        assert_eq!(screen.page, 1);
        let left = &spins[0];
        screen.press(left.x + 1.0, left.y + 1.0);
        screen.release(left.x + 1.0, left.y + 1.0);
        assert_eq!(screen.page, 0);
        // Clicking a page tab switches to it.
        let page3 = page_rect(3);
        screen.press(page3.x + 1.0, page3.y + 1.0);
        screen.release(page3.x + 1.0, page3.y + 1.0);
        assert_eq!(screen.page, 3);
    }

    /// Escape closes the screen through phase 5.
    #[test]
    fn cancel_closes_through_phase_5() {
        let mut screen = FileScreen::new();
        screen.open(OpenMode::Load, None);
        screen.tick(OPEN_MS);
        screen.key(KeyCode(WinitKeyCode::Escape));
        assert!(screen.is_open() && screen.closing);
        screen.tick(300);
        assert!(!screen.is_open());
        assert_eq!(screen.take_action(), Some(FileAction::Closed));
    }

    /// The confirm dialogs of the save and load flows.
    #[test]
    fn file_tabs_ask_before_they_touch_a_save() {
        let mut screen = FileScreen::new();
        screen.open(OpenMode::Save, None);
        screen.tick(OPEN_MS);
        let mut tabs: Vec<FileTabView> = (0..FILE_TAB_MAX).map(|_| FileTabView::default()).collect();
        tabs[2].exists = true;
        tabs[2].message = "屋敷が気になる".into();
        screen.refresh_tabs(&tabs, [false; FILE_TAB_MAX]);
        // An existing file asks YN_OVERWRITE_DATA, a free one YN_SAVE_DATA.
        let rect = tab_rect(2);
        screen.press(rect.x + 1.0, rect.y + 1.0);
        screen.release(rect.x + 1.0, rect.y + 1.0);
        assert_eq!(screen.confirm, Some((Question::Overwrite, 2)));
        // The dialog answers YES with the shared painter's buttons.
        screen.confirm = Some((Question::Save, 5));
        let yes = crate::config_screen::CONFIRM_YES_RECT;
        screen.press(yes.x + 1.0, yes.y + 1.0);
        screen.release(yes.x + 1.0, yes.y + 1.0);
        assert_eq!(screen.take_action(), Some(FileAction::Save(5)));

        // Load mode refuses free files and asks YN_LOAD_DATA for existing ones.
        let mut screen = FileScreen::new();
        screen.open(OpenMode::Load, None);
        screen.tick(OPEN_MS);
        screen.refresh_tabs(&tabs, [false; FILE_TAB_MAX]);
        let rect = tab_rect(5);
        screen.press(rect.x + 1.0, rect.y + 1.0);
        screen.release(rect.x + 1.0, rect.y + 1.0);
        assert!(screen.confirm.is_none());
        let rect = tab_rect(2);
        screen.press(rect.x + 1.0, rect.y + 1.0);
        screen.release(rect.x + 1.0, rect.y + 1.0);
        assert_eq!(screen.confirm, Some((Question::Load, 2)));
    }

    /// Locked files refuse writes, deletes and moves.
    #[test]
    fn locked_files_are_protected() {
        let mut screen = FileScreen::new();
        screen.open(OpenMode::Save, None);
        screen.tick(OPEN_MS);
        let mut tabs: Vec<FileTabView> = (0..FILE_TAB_MAX).map(|_| FileTabView::default()).collect();
        tabs[1].exists = true;
        let mut locks = [false; FILE_TAB_MAX];
        locks[1] = true;
        screen.refresh_tabs(&tabs, locks);
        let rect = tab_rect(1);
        screen.press(rect.x + 1.0, rect.y + 1.0);
        screen.release(rect.x + 1.0, rect.y + 1.0);
        assert!(screen.confirm.is_none());
        let delete = delete_rect(1);
        screen.press(delete.x + 1.0, delete.y + 1.0);
        screen.release(delete.x + 1.0, delete.y + 1.0);
        assert!(screen.confirm.is_none());
    }

    /// The move mode: pick a source, pick a target, report the swap.
    #[test]
    fn swap_mode_reports_the_two_slots() {
        let mut screen = FileScreen::new();
        screen.open(OpenMode::Load, None);
        screen.tick(OPEN_MS);
        let mut tabs: Vec<FileTabView> = (0..FILE_TAB_MAX).map(|_| FileTabView::default()).collect();
        tabs[0].exists = true;
        tabs[3].exists = true;
        screen.refresh_tabs(&tabs, [false; FILE_TAB_MAX]);
        let swap = swap_rect(0);
        screen.press(swap.x + 1.0, swap.y + 1.0);
        screen.release(swap.x + 1.0, swap.y + 1.0);
        assert_eq!(screen.edit_source, Some(0));
        let target = tab_rect(3);
        screen.press(target.x + 1.0, target.y + 1.0);
        screen.release(target.x + 1.0, target.y + 1.0);
        assert_eq!(screen.take_action(), Some(FileAction::Swap(0, 3)));
        assert!(screen.edit_source.is_none());
    }

    /// The exit menu raises its dialogs and BACK closes.
    #[test]
    fn exit_menu_follows_phase_4() {
        let mut screen = FileScreen::new();
        screen.open(OpenMode::Load, None);
        screen.tick(OPEN_MS);
        let entries = exit_entry_rects();
        let back = &entries[2];
        screen.press(back.x + 1.0, back.y + 1.0);
        screen.release(back.x + 1.0, back.y + 1.0);
        assert!(screen.closing);
        let mut screen = FileScreen::new();
        screen.open(OpenMode::Load, None);
        screen.tick(OPEN_MS);
        let title = &entries[0];
        screen.press(title.x + 1.0, title.y + 1.0);
        screen.release(title.x + 1.0, title.y + 1.0);
        assert_eq!(screen.confirm, Some((Question::Title, 0)));
    }

    /// The mode button flips save/load without touching `FILE_ONLY` screens.
    #[test]
    fn mode_switch_follows_mode_change_task() {
        let mut screen = FileScreen::new();
        screen.open(OpenMode::Load, None);
        screen.tick(OPEN_MS);
        let rect = mode_rect();
        screen.press(rect.x + 1.0, rect.y + 1.0);
        screen.release(rect.x + 1.0, rect.y + 1.0);
        assert_eq!(screen.mode, ScreenMode::Save);
        let mut screen = FileScreen::new();
        screen.open(OpenMode::LoadOnly, None);
        screen.tick(OPEN_MS);
        let rect = mode_rect();
        screen.press(rect.x + 1.0, rect.y + 1.0);
        screen.release(rect.x + 1.0, rect.y + 1.0);
        assert_eq!(screen.mode, ScreenMode::Load);
    }

    /// The lock button toggles its bit and reports the slot.
    #[test]
    fn lock_button_toggles_the_bit() {
        let mut screen = FileScreen::new();
        screen.open(OpenMode::Load, None);
        screen.tick(OPEN_MS);
        let mut tabs: Vec<FileTabView> = (0..FILE_TAB_MAX).map(|_| FileTabView::default()).collect();
        tabs[4].exists = true;
        screen.refresh_tabs(&tabs, [false; FILE_TAB_MAX]);
        let lock = lock_rect(4);
        screen.press(lock.x + 1.0, lock.y + 1.0);
        screen.release(lock.x + 1.0, lock.y + 1.0);
        assert!(screen.locks[4]);
        assert_eq!(screen.take_action(), Some(FileAction::Lock(4, true)));
    }

    /// `get_save_data_message`: name prefix, reference values, tags and
    /// brackets.
    #[test]
    fn record_message_follows_get_save_data_message() {
        let mut record = SaveRecord {
            image: SaveImage::new(),
            preview: Vec::new(),
        };
        record.image.msg[0].name = 1;
        record.image.msg[0].mess = 24 * crate::script::SCR_LINE_MAX + 3;
        record.image.msg[0].val[0] = 12;
        record.image.msg_count = 1;
        let view = FileView {
            localize: None,
            message: &|mess| {
                if mess == 24 * crate::script::SCR_LINE_MAX + 3 {
                    Some("「残り%0個」".to_string())
                } else {
                    None
                }
            },
            name: &|id| (id == 1).then(|| "籠女".to_string()),
        };
        let text = record_message(&record, &view);
        assert_eq!(text, "籠女: 残り12個");

        // A cleared save names the ending count in full width.
        record.image.msg_count = 0;
        record.image.clear_count = 3;
        let text = record_message(&record, &view);
        assert!(text.contains('３'), "{text}");
    }

    /// `remove_tag` keeps `<img` and drops other markup.
    #[test]
    fn remove_tag_keeps_img() {
        assert_eq!(remove_tag("a<r>b</r>c"), "abc");
        // `<img` survives with everything after it.
        assert_eq!(remove_tag("a<img x>b"), "a<img x>b");
    }
}
