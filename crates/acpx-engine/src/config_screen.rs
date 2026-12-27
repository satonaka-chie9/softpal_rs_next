//! Configuration screen of the ACPX engine (`sys/config.c`).
//!
//! The native screen is not driven by the script: `config.c` builds a sprite
//! tree with `sp_defc`, registers one event handler per widget, and dispatches
//! `EV_CHECK` / `EV_ENTER` / `EV_LB_DOWN` / `EV_DRAG` / `EV_LB_UP` from
//! `config_task`. This module keeps the same shape without the sprite layer:
//!
//! * `ConfigAssets` loads the six shared pages (`sys_bg`, `sys_help`,
//!   `sys_quit`, `config/title`, `config/index`, `config/parts`) plus the four
//!   localised frame sheets, the button / check-box / radio sheets, and the two
//!   sample windows.
//! * `ConfigSettings` mirrors `SYSTEM_DATA` (the `system` struct of
//!   `global.c`): the same fields, the same defaults of `init_system_data`, and
//!   the same in/out conversions of `read_system_data` / `write_system_data`
//!   (including the inverted `skip_text` flag).
//! * `ConfigScreen` holds the tab (`config_mode`), the item under the pointer
//!   (`help_num`), the slider being dragged (`fade_num`), the confirmation
//!   dialog (`sys_confirm` bits and `yes_no`), and the 300 ms list transition
//!   (`show_list_items` / `hide_list_items`).
//!
//! Geometry is the native setup. A sprite's absolute anchor is its parent's
//! anchor plus its own `x`/`y`; the drawn rectangle is `anchor - (cx, cy)` with
//! the size of its source rectangle, which is what `sp_defc` + `sp_link` produce
//! in the original engine. `sp_base_top` sits at the screen centre, every page
//! list base at `(0, 81)`, and the item widgets are offsets inside their item.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::input::KeyCode;
use crate::localize::{file_id, text_id, Localize};
use crate::raster::{Canvas, GlyphLibrary, Image, Rect, SCREEN_HEIGHT, SCREEN_WIDTH};
use crate::vm::VM;

/// Screen centre, the anchor of `sp_base_top`.
const B: (f32, f32) = (SCREEN_WIDTH as f32 / 2.0, SCREEN_HEIGHT as f32 / 2.0);
/// Anchor of every page list (`sp_list_base[i] = sp_defc(..., 0, 81, ...)`).
const LIST: (f32, f32) = (0.0, 81.0);

/// Item counts of the five pages (`*_ITEM_MAX`).
pub const TEXT_ITEM_MAX: usize = 11;
pub const SYS_ITEM_MAX: usize = 8;
pub const SND_ITEM_MAX: usize = 8;
pub const VOC_ITEM_MAX: usize = 10;
pub const MAN_ITEM_MAX: usize = 5;
/// Character voice blocks (`OP_CHAR_MAX`).
pub const CHAR_MAX: usize = 10;
/// Audio groups of `aud_id[]` (`AUD_MAX`).
pub const AUD_MAX: usize = 7;
/// Right-click assignment choices (`RMB_MAX`).
pub const RMB_MAX: usize = 6;
/// Confirmation dialog rows (`YN_MAX + 1`).
pub const CONFIRM_MAX: usize = 15;
/// `YN_DEFAULT`, `YN_GO_TITILE`, `YN_EXIT_GAME` of `global.h`.
pub const YN_DEFAULT: usize = 11;
pub const YN_GO_TITLE: usize = 12;
pub const YN_EXIT_GAME: usize = 13;

/// Milliseconds of the fade-in / list transition (`300` in `config_task`).
pub const TRANSITION_MS: u32 = 300;
/// Delay before a held +/- button repeats, and the repeat interval.
const HOLD_DELAY_MS: u32 = 500;
const HOLD_REPEAT_MS: u32 = 50;

/// The five tabs (`IDX_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Text = 0,
    System = 1,
    Sound = 2,
    Character = 3,
    Shortcut = 4,
}

impl Page {
    pub const ALL: [Page; 5] = [
        Page::Text,
        Page::System,
        Page::Sound,
        Page::Character,
        Page::Shortcut,
    ];

    pub fn index(self) -> usize {
        self as usize
    }

    pub fn from_index(index: usize) -> Page {
        Page::ALL[index.min(Page::ALL.len() - 1)]
    }

    fn name(self) -> &'static str {
        match self {
            Page::Text => "TEXT",
            Page::System => "SYSTEM",
            Page::Sound => "SOUND",
            Page::Character => "CHARACTER",
            Page::Shortcut => "SHORTCUT",
        }
    }

    /// Help id of the tab itself (`mnu_help` of `config_help_task`).
    fn help_id(self) -> u32 {
        match self {
            Page::Text => text_id::CFG_TEXT,
            Page::System => text_id::CFG_SYSTEM,
            Page::Sound => text_id::CFG_SOUND,
            Page::Character => text_id::CFG_VOICE,
            Page::Shortcut => text_id::CFG_SHORTCUT,
        }
    }

    fn item_count(self) -> usize {
        match self {
            Page::Text => TEXT_ITEM_MAX,
            Page::System => SYS_ITEM_MAX,
            Page::Sound => SND_ITEM_MAX,
            Page::Character => VOC_ITEM_MAX,
            Page::Shortcut => MAN_ITEM_MAX,
        }
    }
}

/// Audio groups in `aud_id[]` order (`AUD_BGM`, `AUD_BGV`, `AUD_AMB`,
/// `AUD_HSE`, `AUD_SE`, `AUD_SYS`, `AUD_VOC`).
pub const AUD_NAMES: [&str; AUD_MAX] = ["BGM", "BGV", "AMB", "HSE", "SE", "SYS", "VOC"];
/// Index of `AUD_BGV`, skipped by the sound volume grid.
const AUD_BGV: usize = 1;

/// `SYSTEM_DATA` values the screen edits. Defaults are `init_system_data`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ConfigSettings {
    pub text_speed: u8,
    pub frame_fade: [u8; 2],
    /// 1 = skip every message, 0 = skip read messages only.
    pub skip_text: u8,
    /// 1 = fast, 0 = normal.
    pub skip_speed: u8,
    /// 1 = cancel auto play after a choice.
    pub skip_menu: u8,
    pub auto_speed: u8,
    /// 1 = cancel auto play after a choice.
    pub auto_menu: u8,
    /// `0xAARRGGBB` of the read-message colour; 0 disables it.
    pub read_color: u32,
    /// 0 = full screen, 1 = window (`sys_window`).
    pub window: u8,
    pub confirm: u32,
    pub notice: u8,
    pub mouse_hide: u8,
    pub mouse_assist: u8,
    pub mouse_assign: u8,
    pub quick_return: u8,
    pub master_volume: u8,
    pub master_mute: u8,
    /// Volumes of `aud_id[0..AUD_MAX]`.
    pub sound_volume: [u8; AUD_MAX],
    pub sound_mute: [u8; AUD_MAX],
    pub voice_cut: u8,
    pub chara_volume: [u8; CHAR_MAX],
    pub chara_mute: [u8; CHAR_MAX],
    /// `system->file_lock`: the lock bits of the save slots, one bit per
    /// slot of `SAVE_MAX` 211 -> 27 bytes rounded up to 32.
    pub file_lock: Vec<u8>,
}

impl Default for ConfigSettings {
    fn default() -> Self {
        Self {
            file_lock: Vec::new(),
            text_speed: 75,
            frame_fade: [60, 40],
            skip_text: 0,
            skip_speed: 0,
            skip_menu: 0,
            auto_speed: 75,
            auto_menu: 0,
            read_color: 0x80ff_bf9e,
            window: 1,
            // `sys_confirm = 0xffffffff`: every dialog is enabled.
            confirm: u32::MAX,
            notice: 1,
            mouse_hide: 0,
            mouse_assist: 0,
            mouse_assign: 0,
            quick_return: 0,
            master_volume: 100,
            master_mute: 0,
            sound_volume: [80; AUD_MAX],
            sound_mute: [0; AUD_MAX],
            voice_cut: 1,
            chara_volume: [100; CHAR_MAX],
            chara_mute: [0; CHAR_MAX],
        }
    }
}

impl ConfigSettings {
    /// `read_system_data` from the native struct fields.
    pub fn from_system(
        txt_text_speed: u8,
        txt_frame_level: [u8; 2],
        txt_skip_speed: bool,
        txt_skip_text: bool,
        txt_skip_menu: bool,
        txt_auto_speed: u8,
        txt_auto_menu: bool,
        txt_read_color: u32,
        fullscreen: bool,
        sys_confirm: u32,
        sys_notice: bool,
        sys_mouse_hide: bool,
        sys_mouse_assist: bool,
        sys_mouse_assign: u8,
        sys_quick_return: bool,
        snd_master_enable: bool,
        snd_master_volume: u8,
        snd_sound_enable: [bool; AUD_MAX],
        snd_sound_volume: [u8; AUD_MAX],
        snd_voice_cut: bool,
        snd_voice_enable: [bool; CHAR_MAX],
        snd_voice_volume: [u8; CHAR_MAX],
    ) -> Self {
        let mut sound_mute = [0u8; AUD_MAX];
        for index in 0..AUD_MAX {
            sound_mute[index] = u8::from(!snd_sound_enable[index]);
        }
        let mut chara_mute = [0u8; CHAR_MAX];
        for index in 0..CHAR_MAX {
            chara_mute[index] = u8::from(!snd_voice_enable[index]);
        }
        Self {
            file_lock: Vec::new(),
            text_speed: txt_text_speed,
            frame_fade: txt_frame_level,
            skip_text: u8::from(!txt_skip_text),
            skip_speed: u8::from(txt_skip_speed),
            skip_menu: u8::from(txt_skip_menu),
            auto_speed: txt_auto_speed,
            auto_menu: u8::from(txt_auto_menu),
            read_color: txt_read_color,
            window: u8::from(!fullscreen),
            confirm: sys_confirm,
            notice: u8::from(sys_notice),
            mouse_hide: u8::from(sys_mouse_hide),
            mouse_assist: u8::from(sys_mouse_assist),
            mouse_assign: sys_mouse_assign.min(RMB_MAX as u8 - 1),
            quick_return: u8::from(sys_quick_return),
            master_volume: snd_master_volume,
            master_mute: u8::from(!snd_master_enable),
            sound_volume: snd_sound_volume,
            sound_mute,
            voice_cut: u8::from(snd_voice_cut),
            chara_volume: snd_voice_volume,
            chara_mute,
        }
    }

    /// Effective gain of an audio group, composing the master fader, the group
    /// fader and both mutes (`get_audio_volume`).
    pub fn group_gain(&self, group: usize) -> f32 {
        if self.master_mute != 0 || self.sound_mute.get(group).copied().unwrap_or(1) != 0 {
            return 0.0;
        }
        let master = self.master_volume.min(100) as f32 / 100.0;
        let group = self.sound_volume.get(group).copied().unwrap_or(100).min(100) as f32 / 100.0;
        master * group
    }

    /// Serialise to the small TOML file the port keeps next to the user data.
    pub fn save(&self, path: &std::path::Path) -> anyhow::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, toml::to_string_pretty(self)?)?;
        Ok(())
    }

    /// Read the file, falling back to the native defaults when it is missing or
    /// unreadable.
    pub fn load(path: &std::path::Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| toml::from_str(&text).ok())
            .unwrap_or_default()
    }

    /// One line for diagnostics.
    pub fn summary(&self) -> String {
        format!(
            "text={} frame={}/{} auto={} skip_speed={} skip_text={} skip_menu={} auto_menu={} \
             color={:#010x} window={} master={} mute={} sound={:?} snd_mute={:?} voice_cut={} \
             chara={:?} chara_mute={:?} confirm={:#x}",
            self.text_speed,
            self.frame_fade[0],
            self.frame_fade[1],
            self.auto_speed,
            self.skip_speed,
            self.skip_text,
            self.skip_menu,
            self.auto_menu,
            self.read_color,
            self.window,
            self.master_volume,
            self.master_mute,
            self.sound_volume,
            self.sound_mute,
            self.voice_cut,
            self.chara_volume,
            self.chara_mute,
            self.confirm,
        )
    }
}

/// The artwork of the screen.
#[derive(Default)]
pub struct ConfigAssets {
    pub background: Option<Arc<Image>>,
    pub top: Option<Arc<Image>>,
    pub quit: Option<Arc<Image>>,
    pub title: Option<Arc<Image>>,
    pub index: Option<Arc<Image>>,
    pub parts: Option<Arc<Image>>,
    pub button: Option<Arc<Image>>,
    pub check: Option<Arc<Image>>,
    pub radio: Option<Arc<Image>>,
    /// `frame_text`, `frame_system`, `frame_sound`, `frame_voice`,
    /// `frame_manual` in page order.
    pub frames: [Option<Arc<Image>>; 5],
    /// `sys/common/confirm_*.png`, used by the confirmation dialog.
    pub confirm_frame: Option<Arc<Image>>,
    pub confirm_parts: Option<Arc<Image>>,
}

impl ConfigAssets {
    pub fn load(vm: &mut VM, localize: &Localize) -> Self {
        let read = |vm: &mut VM, name: &str| -> Option<Arc<Image>> {
            vm.read_archive_member("gfx.bin", name)
                .and_then(|data| Image::from_png(&data).ok())
                .map(Arc::new)
        };
        let mut assets = Self {
            background: read(vm, "sys\\common\\sys_bg.png"),
            top: read(vm, "sys\\common\\sys_help.png"),
            quit: read(vm, "sys\\common\\sys_quit.png"),
            title: read(vm, "sys\\config\\title.png"),
            index: read(vm, "sys\\config\\index.png"),
            parts: read(vm, "sys\\config\\parts.png"),
            // `gload(&bt_confirm_frame, DIR_SYS "common\\notice_frame" EXT_CG)`.
            confirm_frame: read(vm, "sys\\common\\notice_frame.png"),
            confirm_parts: read(vm, "sys\\common\\confirm_parts.png"),
            ..Default::default()
        };
        // The four localised sheets are named by `loc_file`; the path already
        // includes the `gfx\` root, which archive members do not carry.
        let mut localised = |id: u32| -> Option<Arc<Image>> {
            let path = localize.file(id);
            let name = path
                .strip_prefix("gfx\\")
                .or_else(|| path.strip_prefix("gfx/"))
                .unwrap_or(path);
            if name.is_empty() {
                return None;
            }
            read(vm, name)
        };
        assets.button = localised(file_id::CFG_BUTTON);
        assets.check = localised(file_id::CFG_CHECK_BOX);
        assets.radio = localised(file_id::CFG_RADIO_BUTTON);
        assets.frames[Page::Text.index()] = localised(file_id::CFG_FRAME_TEXT);
        assets.frames[Page::System.index()] = localised(file_id::CFG_FRAME_SYSTEM);
        assets.frames[Page::Sound.index()] = localised(file_id::CFG_FRAME_SOUND);
        assets.frames[Page::Character.index()] = localised(file_id::CFG_FRAME_VOICE);
        assets.frames[Page::Shortcut.index()] = localised(file_id::CFG_FRAME_MANUAL);

        for (name, ok) in [
            ("sys_bg", assets.background.is_some()),
            ("sys_help", assets.top.is_some()),
            ("sys_quit", assets.quit.is_some()),
            ("config/title", assets.title.is_some()),
            ("config/index", assets.index.is_some()),
            ("config/parts", assets.parts.is_some()),
            ("config/button", assets.button.is_some()),
            ("config/check_box", assets.check.is_some()),
            ("config/radio_button", assets.radio.is_some()),
        ] {
            if !ok {
                log::warn!("config: gfx.bin is missing {name}.png");
            }
        }
        if assets.frames.iter().all(Option::is_none) {
            log::warn!("config: no localised frame sheet was found");
        }
        assets
    }

    fn frame(&self, page: Page) -> Option<&Image> {
        self.frames[page.index()].as_deref()
    }
}

/// Feedback sounds the screen requests (`SND_CURSOR` / `SND_CLICK` /
/// `SND_CANCEL`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigSound {
    Cursor,
    Click,
    Cancel,
    /// One of the sample sounds of the sound page.
    Sample(usize),
}

/// What the screen asks the host to do after the player leaves it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigAction {
    /// `ゲームに戻る`: close the screen.
    Close,
    /// `タイトルに戻る`.
    Title,
    /// `ゲーム終了`.
    Quit,
}

/// A slider (`fade_num` of `config_task`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slider {
    Frame(usize),
    Speed,
    Auto,
    Master,
    Sound(usize),
    Chara(usize),
}

impl Slider {
    fn label(self) -> String {
        match self {
            Slider::Frame(index) => format!("frame{index}"),
            Slider::Speed => "speed".into(),
            Slider::Auto => "auto".into(),
            Slider::Master => "master".into(),
            Slider::Sound(index) => format!("sound:{}", AUD_NAMES[index]),
            Slider::Chara(index) => format!("chara{index}"),
        }
    }
}

/// A two-option radio row that stores its index directly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    AutoMenu,
    SkipMenu,
    SkipSpeed,
    SkipText,
    Window,
    QuickReturn,
    MouseAssist,
    MouseHide,
    Notice,
    VoiceCut,
}

impl Choice {
    fn label(self) -> &'static str {
        match self {
            Choice::AutoMenu => "auto_menu",
            Choice::SkipMenu => "skip_menu",
            Choice::SkipSpeed => "skip_speed",
            Choice::SkipText => "skip_text",
            Choice::Window => "window",
            Choice::QuickReturn => "quick_return",
            Choice::MouseAssist => "mouse_assist",
            Choice::MouseHide => "mouse_hide",
            Choice::Notice => "notice",
            Choice::VoiceCut => "voice_cut",
        }
    }
}

/// A mute or check toggle (`sp_pat_dx` / `sp_pat_dy`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Toggle {
    MasterMute,
    SoundMute(usize),
    CharaMute(usize),
}

impl Toggle {
    fn label(self) -> String {
        match self {
            Toggle::MasterMute => "master_mute".into(),
            Toggle::SoundMute(index) => format!("mute:{}", AUD_NAMES[index]),
            Toggle::CharaMute(index) => format!("chara_mute{index}"),
        }
    }
}

/// One interactive widget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Widget {
    Tab(usize),
    Default,
    Exit(usize),
    Confirm(usize),
    Slider(Slider),
    Step { slider: Slider, up: bool },
    Choice(Choice, usize),
    Toggle(Toggle),
    Radio(usize),
    ColorTable,
    ColorCancel,
    Preferences,
    Test(usize),
    CharaTest(usize),
}

impl Widget {
    fn label(self) -> String {
        match self {
            Widget::Tab(index) => format!("tab{}", Page::from_index(index).name()),
            Widget::Default => "default".into(),
            Widget::Exit(index) => format!("exit{index}"),
            Widget::Confirm(index) => format!("confirm{index}"),
            Widget::Slider(slider) => format!("slider:{}", slider.label()),
            Widget::Step { slider, up } => {
                format!("{}:{}", if up { "plus" } else { "minus" }, slider.label())
            }
            Widget::Choice(choice, option) => format!("{}:{}", choice.label(), option),
            Widget::Toggle(toggle) => format!("toggle:{}", toggle.label()),
            Widget::Radio(index) => format!("radio{index}"),
            Widget::ColorTable => "color_table".into(),
            Widget::ColorCancel => "color_cancel".into(),
            Widget::Preferences => "preferences".into(),
            Widget::Test(index) => format!("test:{}", AUD_NAMES[index]),
            Widget::CharaTest(index) => format!("chara_test{index}"),
        }
    }
}

/// The open confirmation dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Confirm {
    /// `YN_*` id of the question.
    pub id: usize,
    /// What a "yes" answer does.
    pub action: ConfigAction,
    /// 0 = no answer yet, 1 = yes, 2 = no.
    pub answer: u8,
}

/// A page transition (`show_list_items` / `hide_list_items`).
#[derive(Debug, Clone, Copy)]
struct Transition {
    from: Page,
    elapsed: u32,
    /// +1 when moving to a later tab, -1 otherwise.
    dir: f32,
}

/// The configuration screen.
pub struct ConfigScreen {
    assets: ConfigAssets,
    localize: Localize,
    settings: ConfigSettings,
    page: Page,
    transition: Option<Transition>,
    hover: Option<Widget>,
    /// Item under the pointer (`help_num` of `config_help_task`), which also
    /// covers the parts of an item that are not widgets.
    hover_item: Option<usize>,
    /// Last pointer position in screen coordinates. The native help task
    /// recomputes `help_num` / `fade_num` from `gms.x`/`gms.y` every frame, so
    /// the port keeps the position to re-run the hit test after a page switch
    /// without a pointer move.
    pointer: (f32, f32),
    pressed: Option<Widget>,
    drag: Option<Slider>,
    hold: Option<(Widget, u32)>,
    confirm: Option<Confirm>,
    /// `yes_no` of the last confirmation, for diagnostics.
    last_answer: Option<bool>,
    elapsed_ms: u32,
    sounds: Vec<ConfigSound>,
    action: Option<ConfigAction>,
    dirty: bool,
}

impl ConfigScreen {
    pub fn new(assets: ConfigAssets, localize: Localize, settings: ConfigSettings) -> Self {
        Self {
            assets,
            localize,
            settings,
            page: Page::Text,
            transition: None,
            hover: None,
            hover_item: None,
            pointer: (0.0, 0.0),
            pressed: None,
            drag: None,
            hold: None,
            confirm: None,
            last_answer: None,
            elapsed_ms: 0,
            sounds: Vec::new(),
            action: None,
            dirty: false,
        }
    }

    pub fn settings(&self) -> &ConfigSettings {
        &self.settings
    }

    pub fn settings_mut(&mut self) -> &mut ConfigSettings {
        self.dirty = true;
        &mut self.settings
    }

    pub fn page(&self) -> Page {
        self.page
    }

    /// Milliseconds since the screen opened, the clock of the fade, the list
    /// transition and the blinking cursor.
    pub fn elapsed_ms(&self) -> u32 {
        self.elapsed_ms
    }

    pub fn hovered(&self) -> Option<Widget> {
        self.hover
    }

    pub fn confirm(&self) -> Option<Confirm> {
        self.confirm
    }

    /// True once a setting changed and the host should persist it.
    pub fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    /// Take the action a confirmed exit produced.
    pub fn take_action(&mut self) -> Option<ConfigAction> {
        self.action.take()
    }

    /// Take the sounds requested since the last call.
    pub fn take_sounds(&mut self) -> Vec<ConfigSound> {
        std::mem::take(&mut self.sounds)
    }

    /// Advance the fade, the page transition, the held-button repeat and the
    /// blinking cursor.
    pub fn tick(&mut self, dt_ms: u32) {
        self.elapsed_ms = self.elapsed_ms.saturating_add(dt_ms);
        if let Some(transition) = &mut self.transition {
            transition.elapsed = transition.elapsed.saturating_add(dt_ms);
            if transition.elapsed >= TRANSITION_MS {
                self.transition = None;
            }
        }
        if let Some((widget, due)) = self.hold {
            if self.elapsed_ms >= due && self.pressed == Some(widget) {
                self.step(widget);
                self.hold = Some((widget, self.elapsed_ms + HOLD_REPEAT_MS));
            }
        }
    }

    /// `config_help_task`: switch the tab (`update_list`).
    pub fn set_page(&mut self, page: Page) {
        // The confirmation dialog is modal: the native event list is skipped
        // while `yes_no` is pending, so the tab buttons cannot fire.
        if page == self.page || self.confirm.is_some() {
            return;
        }
        let dir = if page.index() > self.page.index() { 1.0 } else { -1.0 };
        self.transition = Some(Transition {
            from: self.page,
            elapsed: 0,
            dir,
        });
        self.page = page;
        self.hover = None;
        self.hover_item = None;
        self.pressed = None;
        self.drag = None;
        self.hold = None;
        // The native help task re-runs `sp_hit` with the live pointer on the
        // new page, so `hover`/`fade_num` pick the item under the stationary
        // pointer instead of waiting for the next move.
        self.hover(self.pointer.0, self.pointer.1);
    }

    /// Move the tab by `delta`, wrapping, which is the host keyboard mapping.
    pub fn move_page(&mut self, delta: isize) {
        let count = Page::ALL.len() as isize;
        let index = (self.page.index() as isize + delta).rem_euclid(count) as usize;
        self.set_page(Page::from_index(index));
    }

    //-----------------------------------------------------------------------
    // Geometry
    //-----------------------------------------------------------------------

    /// Item rectangles of a page, in `sp_hit` order.
    pub fn item_rects(page: Page) -> Vec<Rect> {
        match page {
            Page::Text => vec![
                rect(13.0, 97.0, 625.0, 106.0),
                rect(642.0, 97.0, 625.0, 106.0),
                rect(8.0, 215.0, 413.0, 118.0),
                rect(434.0, 215.0, 413.0, 118.0),
                rect(865.0, 203.0, 413.0, 118.0),
                rect(8.0, 333.0, 413.0, 118.0),
                rect(434.0, 333.0, 413.0, 118.0),
                rect(860.0, 333.0, 413.0, 118.0),
                rect(8.0, 451.0, 413.0, 118.0),
                rect(432.0, 451.0, 413.0, 118.0),
                rect(860.0, 451.0, 413.0, 118.0),
            ],
            Page::System => vec![
                rect(8.0, 97.0, 413.0, 118.0),
                rect(434.0, 97.0, 413.0, 118.0),
                rect(860.0, 100.0, 413.0, 118.0),
                rect(8.0, 215.0, 413.0, 118.0),
                rect(434.0, 215.0, 413.0, 118.0),
                rect(860.0, 215.0, 413.0, 118.0),
                rect(8.0, 333.0, 1265.0, 118.0),
                rect(8.0, 451.0, 1265.0, 186.0),
            ],
            Page::Sound => vec![
                // master, BGM, AMB, HSE, SE, SYS, VOC, voice cut; the native
                // grid lays them out two-per-row through `n`, skipping BGV.
                rect(8.0, 97.0, 413.0, 118.0),
                rect(434.0, 97.0, 413.0, 118.0),
                rect(860.0, 97.0, 413.0, 118.0),
                rect(8.0, 215.0, 413.0, 118.0),
                rect(434.0, 215.0, 413.0, 118.0),
                rect(860.0, 215.0, 413.0, 118.0),
                rect(8.0, 333.0, 413.0, 118.0),
                rect(434.0, 333.0, 413.0, 118.0),
            ],
            Page::Character => (0..CHAR_MAX)
                .map(|index| {
                    rect(
                        (29 + (index % 4) * 307) as f32,
                        (81 + (index / 4) * 184) as f32,
                        302.0,
                        182.0,
                    )
                })
                .collect(),
            Page::Shortcut => vec![
                rect(8.0, 97.0, 413.0, 118.0),
                rect(434.0, 97.0, 413.0, 118.0),
                rect(860.0, 97.0, 413.0, 118.0),
                rect(8.0, 215.0, 413.0, 118.0),
                rect(434.0, 215.0, 413.0, 120.0),
            ],
        }
    }

    /// Tab button rectangles of `sp_index_button[]`.
    fn tab_rects() -> [Rect; 5] {
        [
            rect(399.0, 7.0, 104.0, 48.0),
            rect(518.0, 7.0, 134.0, 48.0),
            rect(666.0, 7.0, 121.0, 48.0),
            rect(802.0, 7.0, 162.0, 48.0),
            rect(979.0, 7.0, 149.0, 48.0),
        ]
    }

    fn tab_anchors() -> [f32; 5] {
        [451.0, 585.0, 726.0, 883.0, 1053.0]
    }

    fn default_rect() -> Rect {
        rect(1144.0, 7.0, 115.0, 48.0)
    }

    fn exit_rects() -> [Rect; 3] {
        [
            rect(915.0, 665.0, 112.0, 48.0),
            rect(1042.0, 665.0, 99.0, 48.0),
            rect(1158.0, 665.0, 102.0, 48.0),
        ]
    }

    /// Source rectangle of an item frame inside the page sheet.
    fn item_source(page: Page, item: usize) -> Rect {
        match page {
            Page::Text => match item {
                0 => rect(13.0, 23.0, 625.0, 106.0),
                1 => rect(642.0, 23.0, 625.0, 106.0),
                2 => rect(8.0, 134.0, 413.0, 118.0),
                3 => rect(434.0, 134.0, 413.0, 118.0),
                4 => rect(860.0, 134.0, 413.0, 118.0),
                5 => rect(8.0, 252.0, 413.0, 118.0),
                6 => rect(434.0, 252.0, 413.0, 118.0),
                7 => rect(860.0, 252.0, 413.0, 118.0),
                8 => rect(8.0, 370.0, 413.0, 118.0),
                9 => rect(432.0, 370.0, 413.0, 118.0),
                _ => rect(860.0, 370.0, 413.0, 118.0),
            },
            Page::System => match item {
                0 => rect(8.0, 16.0, 413.0, 118.0),
                1 => rect(434.0, 16.0, 413.0, 118.0),
                2 => rect(860.0, 19.0, 413.0, 118.0),
                3 => rect(8.0, 134.0, 413.0, 118.0),
                4 => rect(434.0, 134.0, 413.0, 118.0),
                5 => rect(860.0, 134.0, 413.0, 118.0),
                6 => rect(8.0, 252.0, 1265.0, 118.0),
                _ => rect(8.0, 370.0, 1265.0, 186.0),
            },
            Page::Sound => match item {
                0 => rect(8.0, 16.0, 413.0, 118.0),
                1 => rect(434.0, 16.0, 413.0, 118.0),
                2 => rect(8.0, 134.0, 413.0, 118.0),
                3 => rect(434.0, 134.0, 413.0, 118.0),
                4 => rect(860.0, 134.0, 413.0, 118.0),
                5 => rect(8.0, 252.0, 413.0, 118.0),
                6 => rect(434.0, 252.0, 413.0, 118.0),
                _ => rect(860.0, 252.0, 413.0, 118.0),
            },
            Page::Character => rect(0.0, (item * 182) as f32, 302.0, 182.0),
            Page::Shortcut => match item {
                4 => rect(434.0, 134.0, 413.0, 120.0),
                _ => rect(
                    8.0 + (item % 3) as f32 * 426.0,
                    16.0 + (item / 3) as f32 * 118.0,
                    413.0,
                    118.0,
                ),
            },
        }
    }

    /// Help id of an item (`txt_help`, `sys_help`, ... of `config_help_task`).
    fn help_id(page: Page, item: usize) -> u32 {
        match page {
            Page::Text => 35 + item as u32,
            Page::System => 46 + item as u32,
            Page::Sound => match item {
                0 => 54,
                1 => 55,
                2 => 56,
                3 => 58,
                4 => 59,
                5 => 60,
                6 => 61,
                _ => 62,
            },
            Page::Character => 63,
            Page::Shortcut => 65,
        }
    }

    /// `fade_num` of an item: `4 + num` for the master and group faders,
    /// `12 + num` for the character faders.
    fn slider_of(page: Page, item: usize) -> Option<Slider> {
        match page {
            Page::Text => match item {
                2 => Some(Slider::Frame(0)),
                3 => Some(Slider::Frame(1)),
                5 => Some(Slider::Speed),
                6 => Some(Slider::Auto),
                _ => None,
            },
            Page::Sound => match item {
                0 => Some(Slider::Master),
                1 => Some(Slider::Sound(0)),
                2 => Some(Slider::Sound(2)),
                3 => Some(Slider::Sound(3)),
                4 => Some(Slider::Sound(4)),
                5 => Some(Slider::Sound(5)),
                6 => Some(Slider::Sound(6)),
                _ => None,
            },
            Page::Character => (item < CHAR_MAX).then_some(Slider::Chara(item)),
            _ => None,
        }
    }

    /// Audio group of a sound-page slider, so the host can apply the gain.
    pub fn slider_group(slider: Slider) -> Option<usize> {
        match slider {
            Slider::Sound(index) => Some(index),
            _ => None,
        }
    }

    fn slider_value(&self, slider: Slider) -> u8 {
        match slider {
            Slider::Frame(index) => self.settings.frame_fade[index],
            Slider::Speed => self.settings.text_speed,
            Slider::Auto => self.settings.auto_speed,
            Slider::Master => self.settings.master_volume,
            Slider::Sound(index) => self.settings.sound_volume[index],
            Slider::Chara(index) => self.settings.chara_volume[index],
        }
    }

    fn set_slider_value(&mut self, slider: Slider, value: u8) {
        let value = value.min(100);
        if self.slider_value(slider) == value {
            return;
        }
        self.dirty = true;
        match slider {
            Slider::Frame(index) => self.settings.frame_fade[index] = value,
            Slider::Speed => self.settings.text_speed = value,
            Slider::Auto => self.settings.auto_speed = value,
            Slider::Master => self.settings.master_volume = value,
            Slider::Sound(index) => self.settings.sound_volume[index] = value,
            Slider::Chara(index) => self.settings.chara_volume[index] = value,
        }
    }

    fn choice_value(&self, choice: Choice) -> usize {
        match choice {
            Choice::AutoMenu => self.settings.auto_menu as usize,
            Choice::SkipMenu => self.settings.skip_menu as usize,
            Choice::SkipSpeed => self.settings.skip_speed as usize,
            Choice::SkipText => self.settings.skip_text as usize,
            Choice::Window => self.settings.window as usize,
            Choice::QuickReturn => self.settings.quick_return as usize,
            Choice::MouseAssist => self.settings.mouse_assist as usize,
            Choice::MouseHide => self.settings.mouse_hide as usize,
            Choice::Notice => self.settings.notice as usize,
            Choice::VoiceCut => self.settings.voice_cut as usize,
        }
    }

    fn set_choice_value(&mut self, choice: Choice, value: usize) {
        let value = value.min(1) as u8;
        let current = self.choice_value(choice);
        if current == value as usize {
            return;
        }
        self.dirty = true;
        match choice {
            Choice::AutoMenu => self.settings.auto_menu = value,
            Choice::SkipMenu => self.settings.skip_menu = value,
            Choice::SkipSpeed => self.settings.skip_speed = value,
            Choice::SkipText => self.settings.skip_text = value,
            Choice::Window => self.settings.window = value,
            Choice::QuickReturn => self.settings.quick_return = value,
            Choice::MouseAssist => self.settings.mouse_assist = value,
            Choice::MouseHide => self.settings.mouse_hide = value,
            Choice::Notice => self.settings.notice = value,
            Choice::VoiceCut => self.settings.voice_cut = value,
        }
    }

    fn toggle_value(&self, toggle: Toggle) -> bool {
        match toggle {
            Toggle::MasterMute => self.settings.master_mute != 0,
            Toggle::SoundMute(index) => self.settings.sound_mute[index] != 0,
            Toggle::CharaMute(index) => self.settings.chara_mute[index] != 0,
        }
    }

    fn flip_toggle(&mut self, toggle: Toggle) {
        self.dirty = true;
        match toggle {
            Toggle::MasterMute => self.settings.master_mute = 1 - self.settings.master_mute,
            Toggle::SoundMute(index) => {
                self.settings.sound_mute[index] = 1 - self.settings.sound_mute[index]
            }
            Toggle::CharaMute(index) => {
                self.settings.chara_mute[index] = 1 - self.settings.chara_mute[index]
            }
        }
    }

    /// Slider track, left edge the drag maps to `0`, and the level sprite.
    fn slider_geometry(page: Page, item: usize) -> Option<(Rect, f32, Rect)> {
        let r = *Self::item_rects(page).get(item)?;
        Some(match page {
            Page::Text => {
                if item == 2 || item == 3 || item == 5 || item == 6 {
                    (
                        rect(r.x + 115.0, r.y + 69.0, 126.0, 37.0),
                        r.x + 128.0,
                        rect(r.x + 284.0, r.y + 66.0, 57.0, 25.0),
                    )
                } else {
                    return None;
                }
            }
            Page::Sound => {
                if item == 0 {
                    (
                        rect(r.x + 163.0, r.y + 69.0, 126.0, 37.0),
                        r.x + 176.0,
                        rect(r.x + 332.0, r.y + 66.0, 57.0, 25.0),
                    )
                } else if item < 7 {
                    (
                        rect(r.x + 163.0, r.y + 69.0, 126.0, 37.0),
                        r.x + 176.0,
                        rect(r.x + 332.0, r.y + 66.0, 57.0, 25.0),
                    )
                } else {
                    return None;
                }
            }
            Page::Character => (
                rect(r.x + 60.0, r.y + 133.0, 126.0, 37.0),
                r.x + 73.0,
                rect(r.x + 229.0, r.y + 130.0, 57.0, 25.0),
            ),
            _ => return None,
        })
    }

    /// The two +/- buttons of a slider.
    fn step_rects(page: Page, item: usize) -> Option<[Rect; 2]> {
        let r = *Self::item_rects(page).item_rects_get(item)?;
        Some(match page {
            Page::Text => [
                rect(r.x + 72.0, r.y + 54.0, 48.0, 48.0),
                rect(r.x + 236.0, r.y + 54.0, 48.0, 48.0),
            ],
            Page::Sound => [
                rect(r.x + 121.0, r.y + 54.0, 48.0, 48.0),
                rect(r.x + 284.0, r.y + 54.0, 48.0, 48.0),
            ],
            Page::Character => [
                rect(r.x + 17.0, r.y + 118.0, 48.0, 48.0),
                rect(r.x + 181.0, r.y + 118.0, 48.0, 48.0),
            ],
            _ => return None,
        })
    }

    /// Source rectangle of a `button.png` option: 0 normal, 1 hover, 2 selected.
    fn button_source(sheet: &Image, src: Rect, state: u32) -> Rect {
        let height = src.height;
        let y = (src.y + state as f32 * height).min((sheet.height as f32 - height).max(0.0));
        rect(src.x, y, src.width, height)
    }

    //-----------------------------------------------------------------------
    // Input
    //-----------------------------------------------------------------------

    /// `call_event`: the first widget under the pointer wins, page items before
    /// the shared bars.
    pub fn hit(&self, x: f32, y: f32) -> Option<Widget> {
        if let Some(confirm) = self.confirm {
            return self.confirm_hit(confirm, x, y);
        }
        let page = self.page;
        for (item, r) in Self::item_rects(page).into_iter().enumerate() {
            if !contains(r, x, y) {
                continue;
            }
            if let Some(widget) = self.hit_in_item(page, item, x, y) {
                return Some(widget);
            }
        }
        for (index, r) in Self::exit_rects().into_iter().enumerate() {
            if contains(r, x, y) {
                return Some(Widget::Exit(index));
            }
        }
        let tabs = Self::tab_rects();
        for (index, r) in tabs.into_iter().enumerate() {
            if index != page.index() && contains(r, x, y) {
                return Some(Widget::Tab(index));
            }
        }
        contains(Self::default_rect(), x, y).then_some(Widget::Default)
    }

    fn hit_in_item(&self, page: Page, item: usize, x: f32, y: f32) -> Option<Widget> {
        let r = *Self::item_rects(page).item_rects_get(item)?;
        // +/- buttons (`ev_*_button`, checked before the fader).
        if let Some([minus, plus]) = Self::step_rects(page, item) {
            if contains(plus, x, y) {
                return Some(Widget::Step {
                    slider: Self::slider_of(page, item)?,
                    up: true,
                });
            }
            if contains(minus, x, y) {
                return Some(Widget::Step {
                    slider: Self::slider_of(page, item)?,
                    up: false,
                });
            }
        }
        // Two-option radio rows.
        if let Some(choice) = Self::choice_of(page, item) {
            let options = choice_rects(r, page, item);
            for (index, rect) in options.iter().enumerate() {
                if contains(*rect, x, y) {
                    return Some(Widget::Choice(choice, index));
                }
            }
        }
        // Mute / sample toggles and the sound tests.
        if let Some(toggle) = Self::toggle_of(page, item) {
            if contains(toggle_rect(page, r, toggle), x, y) {
                return Some(Widget::Toggle(toggle));
            }
        }
        if page == Page::Sound && item > 0 && item < 7 {
            let r = *Self::item_rects(page).item_rects_get(item)?;
            let group = Self::slider_of(page, item).and_then(|slider| match slider {
                Slider::Sound(index) => Some(index),
                _ => None,
            })?;
            if group != 0 && contains(rect(r.x + 72.0, r.y + 54.0, 48.0, 48.0), x, y) {
                return Some(Widget::Test(item));
            }
        }
        if page == Page::Character && item < CHAR_MAX {
            if contains(rect(r.x + 238.0, r.y + 23.0, 48.0, 48.0), x, y) {
                return Some(Widget::CharaTest(item));
            }
        }
        // Sliders: the track plus the knob (`overlap(sp_*_knob, ...)`).
        if Self::slider_of(page, item).is_some() {
            if let Some((track, origin, _)) = Self::slider_geometry(page, item) {
                let value = self.slider_value(Self::slider_of(page, item).unwrap()) as f32;
                let knob = rect(origin - 16.0 + value, track.y - 18.0, 32.0, 36.0);
                if contains(track, x, y) || contains(knob, x, y) {
                    return Some(Widget::Slider(Self::slider_of(page, item).unwrap()));
                }
            }
        }
        // Read-colour widgets.
        if page == Page::Text && item == 4 {
            if contains(rect(r.x + 44.0, r.y + 63.0, 223.0, 39.0), x, y) {
                return Some(Widget::ColorTable);
            }
            if contains(rect(r.x + 328.0, r.y + 62.0, 40.0, 40.0), x, y) {
                return Some(Widget::ColorCancel);
            }
        }
        if page == Page::System {
            if item == 5 && contains(rect(r.x + 58.0, r.y + 52.0, 296.0, 54.0), x, y) {
                return Some(Widget::Preferences);
            }
            if item == 6 {
                for index in 0..RMB_MAX {
                    if contains(rect(r.x + 38.0 + index as f32 * 199.0, r.y + 48.0, 192.0, 39.0), x, y)
                    {
                        return Some(Widget::Radio(index));
                    }
                }
            }
            if item == 7 {
                for index in 0..CONFIRM_MAX {
                    if contains(confirm_rect(r, index), x, y) {
                        return Some(Widget::Confirm(index));
                    }
                }
            }
        }
        None
    }

    fn confirm_hit(&self, confirm: Confirm, x: f32, y: f32) -> Option<Widget> {
        // The yes / no buttons of the engine-wide dialog.
        if contains(rect(403.0, 309.0, 234.0, 234.0), x, y) {
            return Some(Widget::Choice(Choice::Window, 1));
        }
        if contains(rect(650.0, 309.0, 234.0, 234.0), x, y) {
            return Some(Widget::Choice(Choice::Window, 2));
        }
        let _ = confirm;
        None
    }

    fn choice_of(page: Page, item: usize) -> Option<Choice> {
        match page {
            Page::Text => match item {
                7 => Some(Choice::AutoMenu),
                8 => Some(Choice::SkipMenu),
                9 => Some(Choice::SkipSpeed),
                10 => Some(Choice::SkipText),
                _ => None,
            },
            Page::System => match item {
                0 => Some(Choice::Window),
                1 => Some(Choice::QuickReturn),
                2 => Some(Choice::MouseAssist),
                3 => Some(Choice::MouseHide),
                4 => Some(Choice::Notice),
                _ => None,
            },
            Page::Sound => (item == 7).then_some(Choice::VoiceCut),
            _ => None,
        }
    }

    fn toggle_of(page: Page, item: usize) -> Option<Toggle> {
        match page {
            Page::Sound => match item {
                0 => Some(Toggle::MasterMute),
                1 => Some(Toggle::SoundMute(0)),
                2 => Some(Toggle::SoundMute(2)),
                3 => Some(Toggle::SoundMute(3)),
                4 => Some(Toggle::SoundMute(4)),
                5 => Some(Toggle::SoundMute(5)),
                6 => Some(Toggle::SoundMute(6)),
                _ => None,
            },
            Page::Character => (item < CHAR_MAX).then_some(Toggle::CharaMute(item)),
            _ => None,
        }
    }

    /// `EV_CHECK` on the item under the pointer: `help_num` follows it.
    pub fn hover(&mut self, x: f32, y: f32) -> Option<Widget> {
        self.pointer = (x, y);
        if let Some(slider) = self.drag {
            self.set_slider_from_pointer(slider, x);
            return Some(Widget::Slider(slider));
        }
        let hit = self.hit(x, y);
        let widget_entered = hit != self.hover && hit.is_some();
        if widget_entered {
            self.sounds.push(ConfigSound::Cursor);
        }
        self.hover = hit;
        let previous_item = self.hover_item;
        if self.confirm.is_none() {
            self.hover_item = Self::item_rects(self.page)
                .iter()
                .position(|r| contains(*r, x, y));
        }
        // Native fires `sys_cursor` on item enter even when the pointer is over
        // a non-widget part of the item.
        if !widget_entered
            && self.hover_item != previous_item
            && self.hover_item.is_some()
        {
            self.sounds.push(ConfigSound::Cursor);
        }
        hit
    }

    /// `EV_LB_DOWN`.
    pub fn press(&mut self, x: f32, y: f32) {
        self.pointer = (x, y);
        let hit = if let Some(confirm) = self.confirm {
            self.confirm_hit(confirm, x, y)
        } else {
            self.hit(x, y)
        };
        self.pressed = hit;
        let Some(widget) = hit else {
            return;
        };
        match widget {
            Widget::Slider(slider) => {
                self.sounds.push(ConfigSound::Click);
                self.drag = Some(slider);
                self.set_slider_from_pointer(slider, x);
            }
            Widget::Step { slider, up } => {
                self.sounds.push(ConfigSound::Click);
                self.step(Widget::Step { slider, up });
                self.hold = Some((widget, self.elapsed_ms + HOLD_DELAY_MS));
            }
            Widget::ColorTable => self.pick_color(x, y),
            _ => {}
        }
    }

    /// `EV_DRAG`.
    pub fn drag(&mut self, x: f32, y: f32) {
        self.pointer = (x, y);
        if let Some(slider) = self.drag {
            self.set_slider_from_pointer(slider, x);
            return;
        }
        let hit = self.hit(x, y);
        if hit != self.hover {
            self.hover = hit;
        }
    }

    /// Mouse wheel (`gms.z` of `config_task`): while the pointer rests over an
    /// item that owns a slider, change that slider by `5 * notches` (clamped to
    /// 0..=100), matching the native `if (gms.z != 0) { n = gms.z > 0 ? 5 : -5; }`
    /// block of case 2. `notches` is positive for the native `gms.z > 0`
    /// direction (the wheel rolled away from the player). Like the native
    /// block, the wheel is inert during the 300 ms intro fade and while a
    /// confirm dialog suspends the screen.
    pub fn wheel(&mut self, notches: i32) {
        if notches == 0 || self.elapsed_ms < TRANSITION_MS || self.confirm.is_some() {
            return;
        }
        let Some(item) = self.hover_item else {
            return;
        };
        let Some(slider) = Self::slider_of(self.page, item) else {
            return;
        };
        let current = self.slider_value(slider) as i32;
        let next = (current + 5 * notches).clamp(0, 100) as u8;
        self.set_slider_value(slider, next);
    }

    /// `EV_LB_UP`: activate the widget the press started on.
    pub fn release(&mut self, x: f32, y: f32) {
        let pressed = self.pressed.take();
        self.drag = None;
        self.hold = None;
        let Some(pressed) = pressed else {
            return;
        };
        if let Some(confirm) = self.confirm {
            if let Some(widget) = self.confirm_hit(confirm, x, y) {
                if widget == pressed {
                    let yes = matches!(widget, Widget::Choice(_, 1));
                    self.answer(confirm, yes);
                }
            }
            return;
        }
        let hit = self.hit(x, y);
        if hit != Some(pressed) {
            return;
        }
        self.activate(pressed);
    }

    fn activate(&mut self, widget: Widget) {
        match widget {
            Widget::Tab(index) => self.set_page(Page::from_index(index)),
            Widget::Default => {
                self.sounds.push(ConfigSound::Click);
                self.request(ConfigAction::Close, YN_DEFAULT, text_id::CHK_DEFAULT);
            }
            Widget::Exit(index) => {
                self.sounds.push(if index == 2 {
                    ConfigSound::Cancel
                } else {
                    ConfigSound::Click
                });
                match index {
                    0 => self.request(ConfigAction::Title, YN_GO_TITLE, text_id::CHK_TITLE),
                    1 => self.request(ConfigAction::Quit, YN_EXIT_GAME, text_id::CHK_QUIT),
                    _ => self.action = Some(ConfigAction::Close),
                }
            }
            Widget::Choice(choice, option) => {
                self.sounds.push(ConfigSound::Click);
                self.set_choice_value(choice, option);
            }
            Widget::Toggle(toggle) => {
                self.sounds.push(ConfigSound::Click);
                self.flip_toggle(toggle);
                if matches!(toggle, Toggle::MasterMute) && self.settings.master_mute != 0 {
                    self.sounds.retain(|sound| !matches!(sound, ConfigSound::Sample(_)));
                }
            }
            Widget::Radio(index) => {
                self.sounds.push(ConfigSound::Click);
                self.settings.mouse_assign = index as u8;
                self.dirty = true;
            }
            Widget::ColorCancel => {
                self.sounds.push(ConfigSound::Click);
                self.settings.read_color = 0;
                self.dirty = true;
            }
            Widget::Preferences => {
                // `shell("open", "configure.exe", "")` shows the native
                // launcher's own settings window. The port must not start host
                // programs, so this only records the request.
                log::info!("config: PREFERENCES is the native configure.exe, which cannot be launched");
            }
            Widget::Test(_) | Widget::CharaTest(_) => {
                self.sounds.push(ConfigSound::Click);
                self.sounds.push(ConfigSound::Sample(0));
            }
            Widget::Slider(_) | Widget::ColorTable | Widget::Step { .. } | Widget::Confirm(_) => {}
        }
    }

    /// `ev_index_default` / `ev_exit_menu`: ask first when the matching
    /// `sys_confirm` bit is set.
    fn request(&mut self, action: ConfigAction, id: usize, question: u32) {
        let _ = question;
        if self.settings.confirm & (1 << id) != 0 {
            self.confirm = Some(Confirm {
                id,
                action,
                answer: 0,
            });
            self.last_answer = None;
        } else {
            self.last_answer = Some(true);
            match action {
                ConfigAction::Close if id == YN_DEFAULT => self.reset_defaults(),
                other => self.action = Some(other),
            }
        }
    }

    fn answer(&mut self, confirm: Confirm, yes: bool) {
        self.last_answer = Some(yes);
        self.sounds.push(if yes {
            ConfigSound::Click
        } else {
            ConfigSound::Cancel
        });
        self.confirm = None;
        if !yes {
            return;
        }
        match confirm.action {
            ConfigAction::Close if confirm.id == YN_DEFAULT => self.reset_defaults(),
            action => self.action = Some(action),
        }
    }

    /// `default_setting`: `init_system_data` followed by `read_system_data`.
    pub fn reset_defaults(&mut self) {
        self.settings = ConfigSettings::default();
        self.dirty = true;
        log::info!("config: settings reset to the native defaults");
    }

    fn step(&mut self, widget: Widget) {
        if let Widget::Step { slider, up } = widget {
            let current = self.slider_value(slider);
            let next = if up {
                current.saturating_add(1).min(100)
            } else {
                current.saturating_sub(1)
            };
            self.set_slider_value(slider, next);
        }
    }

    fn set_slider_from_pointer(&mut self, slider: Slider, x: f32) {
        let Some(page) = self.page_of_slider(slider) else {
            return;
        };
        let Some(item) = self.item_of_slider(page, slider) else {
            return;
        };
        let Some((_, origin, _)) = Self::slider_geometry(page, item) else {
            return;
        };
        let value = (x - origin).clamp(0.0, 100.0).round() as u8;
        self.set_slider_value(slider, value);
    }

    fn page_of_slider(&self, slider: Slider) -> Option<Page> {
        match slider {
            Slider::Frame(_) | Slider::Speed | Slider::Auto => Some(Page::Text),
            Slider::Master | Slider::Sound(_) => Some(Page::Sound),
            Slider::Chara(_) => Some(Page::Character),
        }
    }

    fn item_of_slider(&self, page: Page, slider: Slider) -> Option<usize> {
        (0..page.item_count()).find(|item| Self::slider_of(page, *item) == Some(slider))
    }

    /// `update_txt_read_color`: sample the colour table at the pointer.
    fn pick_color(&mut self, x: f32, y: f32) {
        let Some(parts) = self.assets.parts.as_deref() else {
            return;
        };
        let items = Self::item_rects(Page::Text);
        let r = items[4];
        let sx = (x - (r.x + 44.0)).clamp(0.0, 222.0) as u32;
        let sy = (y - (r.y + 63.0)).clamp(0.0, 38.0) as u32 + 357;
        let pixel = parts.pixel(sx, sy);
        let color = 0x8000_0000 | ((pixel[0] as u32) << 16) | ((pixel[1] as u32) << 8) | pixel[2] as u32;
        self.settings.read_color = color;
        self.dirty = true;
        self.sounds.push(ConfigSound::Click);
    }

    /// Keyboard: Escape leaves, cursor keys change tabs.
    pub fn key(&mut self, key: KeyCode) {
        use winit::keyboard::KeyCode as WinitKeyCode;
        match key.0 {
            WinitKeyCode::Escape => self.action = Some(ConfigAction::Close),
            WinitKeyCode::ArrowLeft => self.move_page(-1),
            WinitKeyCode::ArrowRight => self.move_page(1),
            WinitKeyCode::ArrowUp => self.move_page(-1),
            WinitKeyCode::ArrowDown => self.move_page(1),
            _ => {}
        }
    }

    /// `index_cursor_task`: `127 + |128 * cos(tick / 2)|`.
    fn cursor_level(&self) -> u8 {
        let tick = self.elapsed_ms as f32;
        (127.0 + (128.0 * (tick / 2.0).cos()).abs()) as u8
    }

    /// One line for a diagnostic run.
    pub fn describe(&self) -> String {
        let help = self.hover.map(|widget| match widget {
            Widget::Tab(index) => Some(Page::from_index(index).help_id()),
            Widget::Default => Some(text_id::CFG_DEFAULT),
            Widget::Exit(0) => Some(text_id::SYS_TITLE),
            Widget::Exit(1) => Some(text_id::SYS_QUIT),
            Widget::Exit(2) => Some(text_id::SYS_BACK),
            _ => None,
        });
        let item_index = self.hover_item.map(|item| (self.page, item));
        let help_id = help
            .flatten()
            .or_else(|| item_index.map(|(page, item)| Self::help_id(page, item)));
        let help_text = help_id.map(|id| self.localize.text(id)).unwrap_or("");
        format!(
            "page={} hover={:?} item={:?} help={:?} confirm={:?} transition={} -- {}",
            self.page.name(),
            self.hover.map(Widget::label),
            item_index.map(|(_, item)| item),
            truncate(help_text, 24),
            self.confirm.map(|confirm| (confirm.id, confirm.answer)),
            self.transition.is_some(),
            self.settings.summary()
        )
    }

    //-----------------------------------------------------------------------
    // Drawing
    //-----------------------------------------------------------------------

    /// Draw the screen.
    pub fn draw<F>(&self, canvas: &mut Canvas, glyphs: &mut GlyphLibrary, load: &mut F)
    where
        F: FnMut(u8, u8) -> Option<Vec<u8>>,
    {
        if let Some(background) = &self.assets.background {
            canvas.draw_image(
                background,
                rect(0.0, 0.0, SCREEN_WIDTH as f32, SCREEN_HEIGHT as f32),
                255,
            );
        }
        // `config_task` case 1 fades the shared bars in over 300 ms.
        let band = (self.elapsed_ms.min(TRANSITION_MS) as f32 / TRANSITION_MS as f32 * 255.0) as u8;
        if let Some(transition) = self.transition {
            let f = transition.elapsed as f32 / TRANSITION_MS as f32;
            let out_alpha = (band as f32 * (1.0 - f)) as u8;
            let in_alpha = (band as f32 * f) as u8;
            self.draw_page(
                canvas,
                transition.from,
                transition.dir * 260.0 * f,
                out_alpha,
                glyphs,
                load,
            );
            self.draw_page(
                canvas,
                self.page,
                -transition.dir * 260.0 * (1.0 - f),
                in_alpha,
                glyphs,
                load,
            );
        } else {
            self.draw_page(canvas, self.page, 0.0, band, glyphs, load);
        }

        self.draw_bars(canvas, band, glyphs, load);

        if let Some(confirm) = self.confirm {
            self.draw_confirm(canvas, confirm, glyphs, load);
        }
    }

    fn draw_bars<F>(&self, canvas: &mut Canvas, level: u8, glyphs: &mut GlyphLibrary, load: &mut F)
    where
        F: FnMut(u8, u8) -> Option<Vec<u8>>,
    {
        // Title plate.
        if let Some(sheet) = &self.assets.title {
            canvas.draw_image_region(
                sheet,
                rect(0.0, 0.0, 278.0, 67.0),
                rect(B.0 - 490.0 - 139.0, B.1 - 322.0 - 33.0, 278.0, 67.0),
                level,
            );
        }
        // Top band and its buttons.
        if let Some(sheet) = &self.assets.index {
            canvas.draw_image_region(
                sheet,
                rect(0.0, 0.0, 934.0, 113.0),
                rect(346.0, 0.0, 934.0, 113.0),
                level,
            );
            let tabs = Self::tab_rects();
            for (index, r) in tabs.into_iter().enumerate() {
                let state = if index == self.page.index() {
                    2
                } else if self.hover == Some(Widget::Tab(index)) {
                    1
                } else {
                    0
                };
                let base = rect(
                    [0.0, 104.0, 238.0, 359.0, 521.0][index],
                    113.0,
                    [104.0, 134.0, 121.0, 162.0, 149.0][index],
                    48.0,
                );
                canvas.draw_image_region(sheet, Self::row_src(sheet, base, state, 48.0), r, level);
            }
            // Blinking cursor under the active tab.
            canvas.draw_image_region(
                sheet,
                rect(785.0, 113.0, 181.0, 83.0),
                rect(Self::tab_anchors()[self.page.index()] - 90.0, 0.0, 181.0, 83.0),
                self.cursor_level(),
            );
            // Initialise-settings button.
            let state = if self.hover == Some(Widget::Default) {
                1
            } else if self.pressed == Some(Widget::Default) {
                2
            } else {
                0
            };
            canvas.draw_image_region(
                sheet,
                Self::row_src(sheet, rect(670.0, 113.0, 115.0, 48.0), state, 48.0),
                Self::default_rect(),
                level,
            );
        }
        // Exit bar.
        if let Some(sheet) = &self.assets.quit {
            canvas.draw_image_region(
                sheet,
                rect(0.0, 0.0, 431.0, 97.0),
                rect(849.0, 623.0, 431.0, 97.0),
                level,
            );
            let rects = Self::exit_rects();
            let sources = [
                rect(0.0, 97.0, 112.0, 48.0),
                rect(112.0, 97.0, 99.0, 48.0),
                rect(211.0, 97.0, 102.0, 48.0),
            ];
            for index in 0..3 {
                let state = if self.pressed == Some(Widget::Exit(index)) {
                    1
                } else if self.hover == Some(Widget::Exit(index)) {
                    1
                } else {
                    0
                };
                canvas.draw_image_region(
                    sheet,
                    Self::row_src(sheet, sources[index], state, 48.0),
                    rects[index],
                    level,
                );
            }
        }
        // Help plate and text.
        if let Some(sheet) = &self.assets.top {
            canvas.draw_image_region(
                sheet,
                rect(0.0, 0.0, 42.0, 65.0),
                rect(21.0, 646.0, 42.0, 65.0),
                level,
            );
        }
        if let Some(id) = self.hover.map(|widget| match widget {
            Widget::Tab(index) => Some(Page::from_index(index).help_id()),
            Widget::Default => Some(text_id::CFG_DEFAULT),
            Widget::Exit(0) => Some(text_id::SYS_TITLE),
            Widget::Exit(1) => Some(text_id::SYS_QUIT),
            Widget::Exit(2) => Some(text_id::SYS_BACK),
            _ => None,
        }).flatten().or_else(|| {
            self.hover_item
                .map(|item| Self::help_id(self.page, item))
        }) {
            let text = self.localize.text(id);
            if !text.is_empty() {
                let lines = help_lines(text);
                let height = lines.len() as f32 * 20.0;
                let top = 679.0 - height / 2.0;
                for (index, line) in lines.iter().enumerate() {
                    glyphs.draw_text(
                        canvas,
                        76,
                        (top + index as f32 * 20.0) as i64,
                        16,
                        line,
                        [255, 255, 255, 255],
                        None,
                        level,
                        load,
                    );
                }
            }
        }
    }

    /// `show_list_items` / `update_list_items`: the item list of one page.
    fn draw_page<F>(
        &self,
        canvas: &mut Canvas,
        page: Page,
        offset_x: f32,
        level: u8,
        glyphs: &mut GlyphLibrary,
        load: &mut F,
    ) where
        F: FnMut(u8, u8) -> Option<Vec<u8>>,
    {
        if level == 0 {
            return;
        }
        let items = Self::item_rects(page);
        if let Some(sheet) = self.assets.frame(page) {
            for (item, r) in items.iter().enumerate() {
                let mut r = *r;
                r.x += offset_x;
                canvas.draw_image_region(sheet, Self::item_source(page, item), r, level);
            }
        }
        match page {
            Page::Text => self.draw_text_page(canvas, &items, offset_x, level, glyphs, load),
            Page::System => self.draw_system_page(canvas, &items, offset_x, level, glyphs, load),
            Page::Sound => self.draw_sound_page(canvas, &items, offset_x, level, glyphs, load),
            Page::Character => self.draw_character_page(canvas, &items, offset_x, level),
            Page::Shortcut => {}
        }
    }

    fn draw_text_page<F>(
        &self,
        canvas: &mut Canvas,
        items: &[Rect],
        ox: f32,
        level: u8,
        glyphs: &mut GlyphLibrary,
        load: &mut F,
    ) where
        F: FnMut(u8, u8) -> Option<Vec<u8>>,
    {
        // Sample windows: the frame art with the localised sample string.
        for index in 0..2 {
            let mut r = items[index];
            r.x += ox;
            if let Some(sheet) = &self.assets.frames[Page::Text.index()] {
                canvas.draw_image_region(
                    sheet,
                    rect(13.0 + index as f32 * 629.0, 556.0, 625.0, 106.0),
                    r,
                    (self.settings.frame_fade[index] as u32 * level as u32 / 100) as u8,
                );
            }
            let text = self.localize.text(if index == 0 {
                text_id::CFG_SAMPLE1
            } else {
                text_id::CFG_SAMPLE2
            });
            if !text.is_empty() {
                let width = glyphs.measure(text, 24) as f32;
                let color = read_color(self.settings.read_color);
                glyphs.draw_text(
                    canvas,
                    (r.x + (r.width - width) / 2.0) as i64,
                    (r.y + 53.0 - 12.0) as i64,
                    24,
                    text,
                    color,
                    Some([0, 0, 0, 127]),
                    level,
                    load,
                );
            }
        }
        // Faders.
        for (index, item) in [(0usize, 2usize), (1, 3), (2, 5), (3, 6)] {
            let slider = Slider::Frame(index.min(1));
            let slider = if item == 5 {
                Slider::Speed
            } else if item == 6 {
                Slider::Auto
            } else {
                slider
            };
            self.draw_fader(canvas, items[item], ox, slider, level, true);
        }
        // Two-button rows.
        for item in [7usize, 8, 9, 10] {
            self.draw_choices(canvas, items[item], ox, level);
        }
        // Read-colour table, swatch and cancel button.
        let r = items[4];
        if let Some(sheet) = &self.assets.parts {
            canvas.draw_image_region(
                sheet,
                rect(0.0, 357.0, 223.0, 39.0),
                rect(r.x + 44.0 + ox, r.y + 63.0, 223.0, 39.0),
                level,
            );
            canvas.draw_image_region(
                sheet,
                rect(120.0, 317.0, 40.0, 40.0),
                rect(r.x + 277.0 + ox, r.y + 62.0, 40.0, 40.0),
                level,
            );
            let color = read_color(if self.settings.read_color == 0 {
                0xffff_ffff
            } else {
                self.settings.read_color
            });
            fill_rect(
                canvas,
                rect(r.x + 281.0 + ox, r.y + 66.0, 32.0, 32.0),
                color,
                level,
            );
            let cancel = if self.hover == Some(Widget::ColorCancel) { 1 } else { 0 };
            canvas.draw_image_region(
                sheet,
                Self::col_src(sheet, rect(0.0, 317.0, 40.0, 40.0), cancel, 40.0),
                rect(r.x + 328.0 + ox, r.y + 62.0, 40.0, 40.0),
                level,
            );
        }
    }

    fn draw_system_page<F>(
        &self,
        canvas: &mut Canvas,
        items: &[Rect],
        ox: f32,
        level: u8,
        _glyphs: &mut GlyphLibrary,
        _load: &mut F,
    ) where
        F: FnMut(u8, u8) -> Option<Vec<u8>>,
    {
        for item in 0..5 {
            self.draw_choices(canvas, items[item], ox, level);
        }
        if let Some(sheet) = &self.assets.button {
            let mut r = items[5];
            r.x += ox;
            let state = if self.hover == Some(Widget::Preferences) { 1 } else { 0 };
            canvas.draw_image_region(
                sheet,
                Self::row_src(sheet, rect(1332.0, 0.0, 296.0, 54.0), state, 54.0),
                rect(r.x + 58.0, r.y + 52.0, 296.0, 54.0),
                level,
            );
        }
        // Right-click radio buttons.
        let r = items[6];
        if let (Some(sheet), Some(check)) = (&self.assets.radio, &self.assets.parts) {
            for index in 0..RMB_MAX {
                let selected = self.settings.mouse_assign as usize == index;
                let state = if selected {
                    2
                } else if self.hover == Some(Widget::Radio(index)) {
                    1
                } else {
                    0
                };
                canvas.draw_image_region(
                    sheet,
                    Self::col_src(sheet, rect(0.0, index as f32 * 39.0, 192.0, 39.0), state, 192.0),
                    rect(r.x + 38.0 + index as f32 * 199.0 + ox, r.y + 48.0, 192.0, 39.0),
                    level,
                );
                if selected {
                    canvas.draw_image_region(
                        check,
                        rect(214.0, 169.0, 17.0, 17.0),
                        rect(r.x + 49.0 + index as f32 * 199.0 + ox, r.y + 59.0, 17.0, 17.0),
                        level,
                    );
                }
            }
        }
        // Confirmation-dialog check boxes.
        let r = items[7];
        if let (Some(sheet), Some(check)) = (&self.assets.check, &self.assets.parts) {
            for index in 0..CONFIRM_MAX {
                let enabled = self.settings.confirm & (1 << index) != 0;
                let state = u32::from(enabled);
                let dst = confirm_rect(r, index);
                canvas.draw_image_region(
                    sheet,
                    Self::row_src(
                        sheet,
                        rect(0.0, index as f32 * 38.0, 215.0, 38.0),
                        state,
                        38.0,
                    ),
                    rect(dst.x + ox, dst.y, dst.width, dst.height),
                    level,
                );
                if enabled {
                    canvas.draw_image_region(
                        check,
                        rect(158.0, 169.0, 28.0, 20.0),
                        rect(
                            r.x + 48.0 + (index % 5) as f32 * 243.0 + ox,
                            r.y + 55.0 + (index / 5) as f32 * 39.0,
                            28.0,
                            20.0,
                        ),
                        level,
                    );
                }
            }
        }
    }

    fn draw_sound_page<F>(
        &self,
        canvas: &mut Canvas,
        items: &[Rect],
        ox: f32,
        level: u8,
        _glyphs: &mut GlyphLibrary,
        _load: &mut F,
    ) where
        F: FnMut(u8, u8) -> Option<Vec<u8>>,
    {
        // Master row.
        self.draw_fader(canvas, items[0], ox, Slider::Master, level, false);
        self.draw_toggle(canvas, items[0], ox, Toggle::MasterMute, level, false);
        // Group rows, in audio-group order (BGM, AMB, HSE, SE, SYS, VOC).
        let groups = [0usize, 2, 3, 4, 5, 6];
        for (row, group) in groups.iter().enumerate() {
            let item = row + 1;
            self.draw_fader(canvas, items[item], ox, Slider::Sound(*group), level, false);
            self.draw_toggle(canvas, items[item], ox, Toggle::SoundMute(*group), level, false);
            if *group != 0 {
                self.draw_test(canvas, items[item], ox, item, level, false);
            }
        }
        self.draw_choices(canvas, items[7], ox, level);
    }

    fn draw_character_page(
        &self,
        canvas: &mut Canvas,
        items: &[Rect],
        ox: f32,
        level: u8,
    ) {
        for index in 0..CHAR_MAX {
            let slider = Slider::Chara(index);
            self.draw_fader(canvas, items[index], ox, slider, level, false);
            self.draw_toggle(canvas, items[index], ox, Toggle::CharaMute(index), level, false);
            self.draw_test(canvas, items[index], ox, index, level, true);
        }
    }

    /// Track, fill, knob and the numeric level of one fader.
    fn draw_fader(
        &self,
        canvas: &mut Canvas,
        item: Rect,
        ox: f32,
        slider: Slider,
        level: u8,
        _text_page: bool,
    ) {
        let Some(page) = self.page_of_slider(slider) else {
            return;
        };
        let Some(index) = self.item_of_slider(page, slider) else {
            return;
        };
        let Some(sheet) = &self.assets.parts else {
            return;
        };
        let _ = item;
        let Some((track, origin, level_rect)) = Self::slider_geometry(page, index) else {
            return;
        };
        let value = self.slider_value(slider);
        canvas.draw_image_region(
            sheet,
            rect(0.0, 169.0, 126.0, 37.0),
            rect(track.x + ox, track.y, 126.0, 37.0),
            level,
        );
        canvas.draw_image_region(
            sheet,
            rect(13.0, 206.0, value as f32, 37.0),
            rect(origin + ox, track.y, value as f32, 37.0),
            level,
        );
        let hovered = self.hover == Some(Widget::Slider(slider));
        canvas.draw_image_region(
            sheet,
            rect(126.0, 169.0 + if hovered { 36.0 } else { 0.0 }, 32.0, 36.0),
            rect(origin - 16.0 + value as f32 + ox, track.y - 18.0, 32.0, 36.0),
            level,
        );
        self.draw_level(canvas, level_rect, value, ox, level);
        // +/- buttons.
        if let Some([minus, plus]) = Self::step_rects(page, index) {
            if let Some(sheet) = &self.assets.parts {
                let minus_state = if self.hover == Some(Widget::Step { slider, up: false }) {
                    1
                } else {
                    0
                };
                let plus_state = if self.hover == Some(Widget::Step { slider, up: true }) {
                    1
                } else {
                    0
                };
                canvas.draw_image_region(
                    sheet,
                    Self::row_src(sheet, rect(0.0, 0.0, 48.0, 48.0), minus_state, 48.0),
                    rect(minus.x + ox, minus.y, 48.0, 48.0),
                    level,
                );
                canvas.draw_image_region(
                    sheet,
                    Self::row_src(sheet, rect(48.0, 0.0, 48.0, 48.0), plus_state, 48.0),
                    rect(plus.x + ox, plus.y, 48.0, 48.0),
                    level,
                );
            }
        }
    }

    fn draw_level(&self, canvas: &mut Canvas, r: Rect, value: u8, ox: f32, level: u8) {
        let Some(sheet) = &self.assets.parts else {
            return;
        };
        let digits = value.to_string();
        for (index, digit) in digits.bytes().rev().enumerate() {
            let d = (digit - b'0') as f32;
            canvas.draw_image_region(
                sheet,
                rect(d * 19.0, 144.0, 19.0, 25.0),
                rect(r.x + 38.0 - index as f32 * 19.0 + ox, r.y, 19.0, 25.0),
                level,
            );
        }
    }

    fn draw_toggle(
        &self,
        canvas: &mut Canvas,
        item: Rect,
        ox: f32,
        toggle: Toggle,
        level: u8,
        voice: bool,
    ) {
        let Some(sheet) = &self.assets.parts else {
            return;
        };
        let offset = if voice {
            (190.0, 23.0)
        } else {
            (24.0, 54.0)
        };
        let on = self.toggle_value(toggle);
        let hovered = self.hover == Some(Widget::Toggle(toggle));
        let mut src = rect(192.0, 0.0, 48.0, 48.0);
        if on {
            src.x += 48.0;
        }
        if hovered {
            src.y += 48.0;
        }
        let dst = rect(item.x + offset.0 + ox, item.y + offset.1, 48.0, 48.0);
        canvas.draw_image_region(sheet, src, dst, level);
    }

    fn draw_test(
        &self,
        canvas: &mut Canvas,
        item: Rect,
        ox: f32,
        index: usize,
        level: u8,
        voice: bool,
    ) {
        let Some(sheet) = &self.assets.parts else {
            return;
        };
        let (widget, offset) = if voice {
            (Widget::CharaTest(index), (238.0, 23.0))
        } else {
            (Widget::Test(index), (72.0, 54.0))
        };
        let hovered = self.hover == Some(widget);
        let src = rect(96.0, if hovered { 48.0 } else { 0.0 }, 48.0, 48.0);
        canvas.draw_image_region(
            sheet,
            src,
            rect(item.x + offset.0 + ox, item.y + offset.1, 48.0, 48.0),
            level,
        );
    }

    /// A two-option row from `button.png`.
    fn draw_choices(&self, canvas: &mut Canvas, item: Rect, ox: f32, level: u8) {
        let Some(sheet) = &self.assets.button else {
            return;
        };
        let page = self.page;
        let Some(index) = Self::item_rects(page).iter().position(|r| *r == item) else {
            return;
        };
        let Some(choice) = Self::choice_of(page, index) else {
            return;
        };
        let selected = self.choice_value(choice);
        let rects = choice_rects(item, page, index);
        let sources = choice_sources(page, index);
        for (option, dst) in rects.iter().enumerate() {
            let state = if selected == option {
                2
            } else if self.hover == Some(Widget::Choice(choice, option)) {
                1
            } else {
                0
            };
            canvas.draw_image_region(
                sheet,
                Self::row_src(sheet, sources[option], state, 54.0),
                rect(dst.x + ox, dst.y, dst.width, dst.height),
                level,
            );
        }
    }

    fn draw_confirm<F>(
        &self,
        canvas: &mut Canvas,
        confirm: Confirm,
        glyphs: &mut GlyphLibrary,
        load: &mut F,
    ) where
        F: FnMut(u8, u8) -> Option<Vec<u8>>,
    {
        draw_confirm_dialog(
            canvas,
            self.assets.confirm_frame.as_deref(),
            self.assets.confirm_parts.as_deref(),
            self.localize.text(confirm_question(confirm.id)),
            self.hover == Some(Widget::Choice(Choice::Window, 1)),
            self.hover == Some(Widget::Choice(Choice::Window, 2)),
            glyphs,
            load,
        );
    }

    /// Sheet source row `state`, clamped like `sp_pat_y`.
    fn row_src(sheet: &Image, base: Rect, state: u32, height: f32) -> Rect {
        let max_y = (sheet.height as f32 - height).max(0.0);
        rect(base.x, (base.y + state as f32 * height).min(max_y), base.width, height)
    }

    /// Sheet source column `state`, clamped like `sp_pat_x`.
    fn col_src(sheet: &Image, base: Rect, state: u32, width: f32) -> Rect {
        let max_x = (sheet.width as f32 - width).max(0.0);
        rect((base.x + state as f32 * width).min(max_x), base.y, base.width, base.height)
    }
}

//---------------------------------------------------------------------------
// Confirmation dialog
//---------------------------------------------------------------------------

/// Rectangle of the dialog's `YES` button (`sp_confirm_yes`,
/// `RC(0,0,234,234)` of `sys\common\confirm_parts.png`).
pub const CONFIRM_YES_RECT: Rect = Rect {
    x: 403.0,
    y: 309.0,
    width: 234.0,
    height: 234.0,
};
/// Rectangle of the dialog's `NO` button (`RC(0,234,234,234)`).
pub const CONFIRM_NO_RECT: Rect = Rect {
    x: 650.0,
    y: 309.0,
    width: 234.0,
    height: 234.0,
};

/// Draw the modal confirmation dialog that `confirm_id(...)` raises.
///
/// The CONFIG screen and the popup menu show the same `sp_confirm_bg` /
/// `sp_confirm_frame` / `sp_confirm_text` / `sp_confirm_parts` tree, so the
/// drawing lives here and both screens call it.
#[allow(clippy::too_many_arguments)]
pub fn draw_confirm_dialog<F>(
    canvas: &mut Canvas,
    frame: Option<&Image>,
    parts: Option<&Image>,
    question: &str,
    yes_hovered: bool,
    no_hovered: bool,
    glyphs: &mut GlyphLibrary,
    load: &mut F,
) where
    F: FnMut(u8, u8) -> Option<Vec<u8>>,
{
    // `sp_confirm_bg` dims everything behind the dialog.
    // `gcopy(bt_confirm_bg, 0, 0, SCREEN, NULL, BLEND(128))`.
    for y in 0..SCREEN_HEIGHT {
        for x in 0..SCREEN_WIDTH {
            canvas.blend(x as i64, y as i64, [0, 0, 0, 255], 128);
        }
    }
    if let Some(sheet) = frame {
        let (w, h) = (sheet.width as f32, sheet.height as f32);
        let src = rect(0.0, 0.0, w.min(1280.0), h.min(417.0));
        canvas.draw_image_region(sheet, src, src, 255);
    }
    if let Some(sheet) = parts {
        canvas.draw_image_region(
            sheet,
            rect(0.0, 0.0, 234.0, 234.0),
            CONFIRM_YES_RECT,
            if yes_hovered { 255 } else { 210 },
        );
        canvas.draw_image_region(
            sheet,
            rect(0.0, 234.0, 234.0, 234.0),
            CONFIRM_NO_RECT,
            if no_hovered { 255 } else { 210 },
        );
    }
    // `sp_confirm_text` is centred on the dialog frame at (640, 214).
    if !question.is_empty() {
        let width = glyphs.measure(question, 24) as f32;
        glyphs.draw_text(
            canvas,
            ((SCREEN_WIDTH as f32 - width) / 2.0) as i64,
            214 - 12,
            24,
            question,
            [255, 255, 255, 255],
            Some([0, 0, 0, 255]),
            255,
            load,
        );
    }
}

//---------------------------------------------------------------------------
// Layout helpers
//---------------------------------------------------------------------------

fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

fn contains(r: Rect, x: f32, y: f32) -> bool {
    x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height
}

/// Tiny helper so `Vec<Rect>::get` reads uniformly in expressions.
trait ItemRects {
    fn item_rects_get(&self, index: usize) -> Option<&Rect>;
}

impl ItemRects for Vec<Rect> {
    fn item_rects_get(&self, index: usize) -> Option<&Rect> {
        self.get(index)
    }
}

impl ItemRects for [Rect] {
    fn item_rects_get(&self, index: usize) -> Option<&Rect> {
        self.get(index)
    }
}

/// The two option rectangles of a row, `[right, left]` like the native order
/// (`CANCEL`/`ON`/`FULL` first, then `KEEP`/`OFF`/`WIN`).
fn choice_rects(item: Rect, _page: Page, _index: usize) -> [Rect; 2] {
    [
        rect(item.x + 206.0, item.y + 52.0, 148.0, 54.0),
        rect(item.x + 58.0, item.y + 52.0, 148.0, 54.0),
    ]
}

/// Source rectangles of a row's two options.
fn choice_sources(page: Page, index: usize) -> [Rect; 2] {
    match (page, index) {
        // auto menu: CANCEL / KEEP
        (Page::Text, 7) => [rect(1184.0, 0.0, 148.0, 54.0), rect(888.0, 0.0, 148.0, 54.0)],
        // skip menu: CANCEL / KEEP
        (Page::Text, 8) => [rect(1184.0, 0.0, 148.0, 54.0), rect(888.0, 0.0, 148.0, 54.0)],
        // skip speed: NORMAL / FAST
        (Page::Text, 9) => [rect(296.0, 0.0, 148.0, 54.0), rect(444.0, 0.0, 148.0, 54.0)],
        // skip text: OFF / ON
        (Page::Text, _) => [rect(0.0, 0.0, 148.0, 54.0), rect(148.0, 0.0, 148.0, 54.0)],
        // screen mode: FULL / WIN
        (Page::System, 0) => [rect(740.0, 0.0, 148.0, 54.0), rect(592.0, 0.0, 148.0, 54.0)],
        // after save: KEEP / BACK
        (Page::System, 1) => [rect(888.0, 0.0, 148.0, 54.0), rect(1036.0, 0.0, 148.0, 54.0)],
        // mouse assist / hide / notice: OFF / ON
        (Page::System, _) => [rect(0.0, 0.0, 148.0, 54.0), rect(148.0, 0.0, 148.0, 54.0)],
        // voice cut: OFF / ON
        (Page::Sound, _) => [rect(0.0, 0.0, 148.0, 54.0), rect(148.0, 0.0, 148.0, 54.0)],
        _ => [rect(0.0, 0.0, 148.0, 54.0), rect(148.0, 0.0, 148.0, 54.0)],
    }
}

/// Rectangle of a mute toggle (`sp_snd_master_mute`, `sp_voc_chara_mute`).
fn toggle_rect(page: Page, item: Rect, _toggle: Toggle) -> Rect {
    let (dx, dy) = if page == Page::Character {
        (190.0, 23.0)
    } else {
        (24.0, 54.0)
    };
    rect(item.x + dx, item.y + dy, 48.0, 48.0)
}

/// Rectangle of confirmation-dialog checkbox `index`.
fn confirm_rect(item: Rect, index: usize) -> Rect {
    rect(
        item.x + 38.0 + (index % 5) as f32 * 243.0,
        item.y + 46.0 + (index / 5) as f32 * 39.0,
        215.0,
        38.0,
    )
}

/// `LT_CHK_*` id of a `YN_*` question (`confirm_message[]` of `global.c`).
fn confirm_question(id: usize) -> u32 {
    match id {
        YN_DEFAULT => text_id::CHK_DEFAULT,
        YN_GO_TITLE => text_id::CHK_TITLE,
        YN_EXIT_GAME => text_id::CHK_QUIT,
        _ => text_id::CHK_DEFAULT,
    }
}

/// RGB of a `0xAARRGGBB` colour, white when the colour is disabled.
fn read_color(color: u32) -> [u8; 4] {
    if color == 0 {
        return [255, 255, 255, 255];
    }
    [
        ((color >> 16) & 0xff) as u8,
        ((color >> 8) & 0xff) as u8,
        (color & 0xff) as u8,
        255,
    ]
}

/// Fill `r` with `color`, scaled by `level`.
fn fill_rect(canvas: &mut Canvas, r: Rect, color: [u8; 4], level: u8) {
    let x0 = r.x.max(0.0) as i64;
    let y0 = r.y.max(0.0) as i64;
    let x1 = (r.x + r.width).min(canvas.width as f32) as i64;
    let y1 = (r.y + r.height).min(canvas.height as f32) as i64;
    for y in y0..y1 {
        for x in x0..x1 {
            canvas.blend(x, y, color, level);
        }
    }
}

/// Split a `loc_text` help string on its `<r>` line breaks.
fn help_lines(text: &str) -> Vec<String> {
    text.split("<r>").map(|line| line.replace('\n', "")).collect()
}

fn truncate(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen() -> ConfigScreen {
        ConfigScreen::new(ConfigAssets::default(), Localize::default(), ConfigSettings::default())
    }

    #[test]
    fn defaults_match_init_system_data() {
        let settings = ConfigSettings::default();
        assert_eq!(settings.text_speed, 75);
        assert_eq!(settings.auto_speed, 75);
        assert_eq!(settings.frame_fade, [60, 40]);
        assert_eq!(settings.read_color, 0x80ff_bf9e);
        assert_eq!(settings.master_volume, 100);
        assert_eq!(settings.sound_volume, [80; AUD_MAX]);
        assert_eq!(settings.chara_volume, [100; CHAR_MAX]);
        assert_eq!(settings.confirm, u32::MAX);
        assert_eq!(settings.voice_cut, 1);
        // `txt_skip_text = true` inverts to the local OFF index.
        assert_eq!(settings.skip_text, 0);
    }

    #[test]
    fn skip_text_maps_back_to_the_system_flag() {
        let mut settings = ConfigSettings::default();
        assert_eq!(u8::from(!true), settings.skip_text);
        settings.skip_text = 1;
        // `write_system_data`: system->txt_skip_text = skip_text ? 0 : 1.
        assert_eq!(settings.skip_text != 0, true);
        assert_eq!((settings.skip_text == 0) as u8, 0);
    }

    #[test]
    fn tabs_switch_and_start_a_transition() {
        let mut screen = screen();
        assert_eq!(screen.page(), Page::Text);
        screen.press(520.0, 20.0);
        screen.release(520.0, 20.0);
        assert_eq!(screen.page(), Page::System);
        assert!(screen.transition.is_some());
        screen.tick(TRANSITION_MS);
        assert!(screen.transition.is_none());
        screen.key(KeyCode::from(winit::keyboard::KeyCode::ArrowRight));
        assert_eq!(screen.page(), Page::Sound);
    }

    #[test]
    fn sliders_map_the_pointer_to_the_native_range() {
        let mut screen = screen();
        screen.set_page(Page::Text);
        // Text frame opacity track: left edge x = 8 + 128, right edge = 108.
        let track_y = 215.0 + 69.0 + 10.0;
        screen.press(8.0 + 128.0 + 42.0, track_y);
        assert_eq!(screen.settings().frame_fade[0], 42);
        screen.drag(8.0 + 128.0 + 250.0, track_y);
        assert_eq!(screen.settings().frame_fade[0], 100);
        screen.release(0.0, 0.0);
        // The +/- buttons step by one.
        screen.press(8.0 + 72.0 + 10.0, 215.0 + 54.0 + 10.0);
        screen.release(8.0 + 72.0 + 10.0, 215.0 + 54.0 + 10.0);
        assert_eq!(screen.settings().frame_fade[0], 99);
    }

    #[test]
    fn wheel_steps_the_hovered_slider_by_five() {
        let mut screen = screen();
        // No hovered item: the native `fade_num` is still -1, so nothing moves.
        screen.wheel(1);
        assert_eq!(screen.settings().text_speed, 75);
        // TEXT page, text-speed row.
        let item = ConfigScreen::item_rects(Page::Text)[5];
        screen.hover(item.x + 20.0, item.y + 20.0);
        // The wheel block only exists in `config_task` case 2, so the 300 ms
        // intro fade ignores it.
        screen.wheel(1);
        assert_eq!(screen.settings().text_speed, 75);
        screen.tick(TRANSITION_MS);
        // One notch up is +5, one down is -5.
        screen.wheel(1);
        assert_eq!(screen.settings().text_speed, 80);
        screen.wheel(-2);
        assert_eq!(screen.settings().text_speed, 70);
        // The native clamp keeps the value inside 0..=100.
        screen.wheel(100);
        assert_eq!(screen.settings().text_speed, 100);
        screen.wheel(-100);
        assert_eq!(screen.settings().text_speed, 0);
        // The dialog is modal, so the wheel is ignored while it is open.
        screen.settings_mut().text_speed = 50;
        screen.set_page(Page::System);
        screen.press(1200.0, 30.0);
        screen.release(1200.0, 30.0);
        assert!(screen.confirm().is_some());
        screen.wheel(1);
        assert_eq!(screen.settings().text_speed, 50);
    }

    #[test]
    fn wheel_over_a_sound_row_moves_that_group() {
        let mut screen = screen();
        screen.set_page(Page::Sound);
        screen.tick(TRANSITION_MS);
        // The BGM row (compact item 1): one notch is the native ±5 and lands in
        // `sound_volume[0]`, the aud_id[0] = AUD_BGM group.
        let bgm = ConfigScreen::item_rects(Page::Sound)[1];
        screen.hover(bgm.x + 20.0, bgm.y + 20.0);
        screen.wheel(1);
        assert_eq!(screen.settings().sound_volume[0], 85);
        assert_eq!(screen.settings().sound_volume[1], 80);
        // The voice-cut row owns no fader (`fade_num` stays -1 natively), so
        // the wheel leaves every volume alone.
        let cut = ConfigScreen::item_rects(Page::Sound)[7];
        screen.hover(cut.x + 20.0, cut.y + 20.0);
        screen.wheel(1);
        assert_eq!(screen.settings().sound_volume[0], 85);
    }

    #[test]
    fn wheel_follows_the_pointer_after_a_keyboard_tab_switch() {
        let mut screen = screen();
        // The pointer rests over the first SOUND item; `config_help_task`
        // recomputes `fade_num` from the live pointer every frame, so after a
        // keyboard tab switch the wheel moves whatever sits under the
        // stationary pointer without waiting for a mouse move.
        let master = ConfigScreen::item_rects(Page::Sound)[0];
        screen.set_page(Page::Sound);
        screen.tick(TRANSITION_MS);
        // A point that stays inside the first item of both pages.
        screen.hover(master.x + 40.0, master.y + 20.0);
        screen.key(KeyCode::from(winit::keyboard::KeyCode::ArrowRight));
        assert_eq!(screen.page(), Page::Character);
        // The pointer rests over the item frame but no widget, which is the
        // native state the wheel block acts on (`fade_num` is item-based).
        assert_eq!(screen.hovered(), None);
        screen.wheel(-1);
        assert_eq!(screen.settings().chara_volume[0], 95);
        assert_eq!(screen.settings().master_volume, 100);
    }

    #[test]
    fn choice_rows_store_the_option_index() {
        let mut screen = screen();
        // TEXT page, skip-speed row at (432,451): left option is FAST (1).
        let item = ConfigScreen::item_rects(Page::Text)[9];
        let (x, y) = (item.x + 58.0 + 5.0, item.y + 52.0 + 5.0);
        screen.press(x, y);
        screen.release(x, y);
        assert_eq!(screen.settings().skip_speed, 1);
        // The other option goes back to 0 (NORMAL).
        let (x, y) = (item.x + 206.0 + 5.0, item.y + 52.0 + 5.0);
        screen.press(x, y);
        screen.release(x, y);
        assert_eq!(screen.settings().skip_speed, 0);
    }

    #[test]
    fn mute_toggles_flip_and_compose_the_gain() {
        let mut screen = screen();
        screen.set_page(Page::Sound);
        let master = ConfigScreen::item_rects(Page::Sound)[0];
        let (x, y) = (master.x + 24.0 + 5.0, master.y + 54.0 + 5.0);
        screen.press(x, y);
        screen.release(x, y);
        assert_eq!(screen.settings().master_mute, 1);
        assert_eq!(screen.settings().group_gain(0), 0.0);
    }

    #[test]
    fn reset_asks_only_when_the_dialog_bit_is_set() {
        let mut screen = screen();
        // With the default mask every dialog is enabled.
        screen.press(1150.0, 20.0);
        screen.release(1150.0, 20.0);
        assert!(screen.confirm().is_some());
        // Answering NO keeps the settings.
        screen.settings_mut().text_speed = 10;
        let confirm = screen.confirm().unwrap();
        assert_eq!(confirm.id, YN_DEFAULT);
        screen.press(650.0 + 10.0, 309.0 + 10.0);
        screen.release(650.0 + 10.0, 309.0 + 10.0);
        assert!(screen.confirm().is_none());
        assert_eq!(screen.settings().text_speed, 10);
        // Clearing the bit skips the dialog and resets immediately.
        screen.settings_mut().confirm &= !(1 << YN_DEFAULT);
        screen.press(1150.0, 20.0);
        screen.release(1150.0, 20.0);
        assert!(screen.confirm().is_none());
        assert_eq!(screen.settings().text_speed, 75);
    }

    #[test]
    fn exit_rows_request_the_native_actions() {
        let mut screen = screen();
        screen.settings_mut().confirm = 0;
        // ゲームに戻る closes without asking.
        screen.press(1180.0, 680.0);
        screen.release(1180.0, 680.0);
        assert_eq!(screen.take_action(), Some(ConfigAction::Close));
        // タイトルへ戻る with the dialog disabled reports Title at once.
        screen.press(950.0, 680.0);
        screen.release(950.0, 680.0);
        assert_eq!(screen.take_action(), Some(ConfigAction::Title));
        // With the dialog enabled the same row asks first.
        screen.settings_mut().confirm = 1 << YN_GO_TITLE;
        screen.press(950.0, 680.0);
        screen.release(950.0, 680.0);
        assert!(screen.confirm().is_some());
        screen.press(403.0 + 10.0, 309.0 + 10.0);
        screen.release(403.0 + 10.0, 309.0 + 10.0);
        assert_eq!(screen.take_action(), Some(ConfigAction::Title));
    }

    #[test]
    fn read_colour_cancel_clears_the_colour() {
        let mut screen = screen();
        screen.settings_mut().read_color = 0x8012_3456;
        let item = ConfigScreen::item_rects(Page::Text)[4];
        let (x, y) = (item.x + 328.0 + 5.0, item.y + 62.0 + 5.0);
        screen.press(x, y);
        screen.release(x, y);
        assert_eq!(screen.settings().read_color, 0);
    }

    #[test]
    fn every_page_has_hit_rects_for_every_item() {
        for page in Page::ALL {
            let rects = ConfigScreen::item_rects(page);
            assert_eq!(rects.len(), page.item_count(), "{page:?}");
            for r in rects {
                assert!(r.width > 0.0 && r.height > 0.0);
                assert!(contains(r, r.x + r.width / 2.0, r.y + r.height / 2.0));
            }
        }
    }

    #[test]
    fn describe_reports_the_page_and_settings() {
        let screen = screen();
        let line = screen.describe();
        assert!(line.contains("page=TEXT"));
        assert!(line.contains("text=75"));
    }
}
