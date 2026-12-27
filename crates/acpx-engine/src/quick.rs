//! ADV quick menu bar (`ctrl_frame_task` of `adv/text.inc`).
//!
//! The native engine keeps a row of control buttons under the text window.
//! `move_ctrl_frame` slides the row in from 20 px below the bottom edge while
//! fading it from 0 to 255 over 200 ms, and `ctrl_frame_task` decides when the
//! row is on display: the pointer inside the bottom 45 pixels of the screen
//! arms a 90-frame counter, so the row stays visible briefly after the pointer
//! leaves, and `system->txt_frame_lock` (the pin button) keeps it out
//! permanently.
//!
//! Geometry comes from `init_adv_text`: the frame is anchored at
//! `(SCREEN_W, SCREEN_H)` and every button is a child at the offsets below,
//! drawn from `sys\adv\text_ctrl.png`. Pattern rows 0..3 of that sheet are
//! disabled / normal / hover / pressed, which `sp_pat_y(button, 0, mode)`
//! selects. The volume button carries a 100 px track whose filled part is the
//! `838,14` region of the same row and a 14x14 knob at `944`.
//!
//! This module models the input and drawing state only; the engine dispatches
//! the buttons it can implement and logs the rest.

use crate::raster::{self, Canvas, GlyphLibrary, Image, Rect};

/// Sheet the native build loads as `BT_ADV_CONTROL`.
pub const CONTROL_ASSET: &str = "sys\\adv\\text_ctrl.png";

/// Height of the bottom strip that reveals the bar (`RC(0,SCREEN_H-45,...)`).
pub const REVEAL_ZONE: f32 = 45.0;
/// Frames the bar stays out after the pointer leaves the reveal zone.
pub const HIDE_DELAY_FRAMES: i32 = 90;
/// Duration of the slide/fade (`move_ctrl_frame` uses 200 ms).
pub const ANIM_MS: f32 = 200.0;
/// Vertical offset while fully hidden (`move_ctrl_frame`: `SCREEN_H+lerp(20,0,f)`).
pub const HIDDEN_OFFSET: f32 = 20.0;
/// Top edge of the 32 px button row when fully shown.
pub const BAR_TOP: f32 = 687.0;
/// Left edge of the volume track (`sp_adv_vol_fade->update.left`).
pub const VOLUME_TRACK_LEFT: f32 = 334.0;
/// Localisation row of the first hint (`LT_ADV_REPLAY`); the enum below is in
/// the native `CB_*` order, so hint ids are `HINT_ID_BASE + index`.
pub const HINT_ID_BASE: u32 = 5;

/// One button of the bar, in the native `CB_*` order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Control {
    Voice,
    VoiceSave,
    VoiceEdit,
    Volume,
    Menu,
    PrevMenu,
    NextMenu,
    Config,
    Save,
    Load,
    QSave,
    QLoad,
    Log,
    Auto,
    Skip,
    Title,
    Hide,
    Pin,
}

impl Control {
    /// Every button, in the order the native `sp_adv_ctrl` array stores them.
    pub const ALL: [Control; 18] = [
        Control::Voice,
        Control::VoiceSave,
        Control::VoiceEdit,
        Control::Volume,
        Control::Menu,
        Control::PrevMenu,
        Control::NextMenu,
        Control::Config,
        Control::Save,
        Control::Load,
        Control::QSave,
        Control::QLoad,
        Control::Log,
        Control::Auto,
        Control::Skip,
        Control::Title,
        Control::Hide,
        Control::Pin,
    ];

    /// Index in the native button array.
    pub fn index(self) -> usize {
        self as usize
    }

    /// Localisation row of the button's help text (`updat_adv_hint`).
    pub fn hint_id(self) -> u32 {
        HINT_ID_BASE + self.index() as u32
    }

    /// Name used in diagnostics, matching the `CB_*` constant.
    pub fn name(self) -> &'static str {
        match self {
            Control::Voice => "CB_VOICE",
            Control::VoiceSave => "CB_VOICE_SAVE",
            Control::VoiceEdit => "CB_VOICE_EDIT",
            Control::Volume => "CB_VOLUME",
            Control::Menu => "CB_MENU",
            Control::PrevMenu => "CB_PREV_MENU",
            Control::NextMenu => "CB_NEXT_MENU",
            Control::Config => "CB_CONFIG",
            Control::Save => "CB_SAVE",
            Control::Load => "CB_LOAD",
            Control::QSave => "CB_QSAVE",
            Control::QLoad => "CB_QLOAD",
            Control::Log => "CB_LOG",
            Control::Auto => "CB_AUTO",
            Control::Skip => "CB_SKIP",
            Control::Title => "CB_TITLE",
            Control::Hide => "CB_HIDE",
            Control::Pin => "CB_PIN",
        }
    }
}

/// Placement and source region of one button.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ButtonGeometry {
    /// Screen rect when the bar is fully shown.
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    /// Column of the icon inside one pattern row.
    pub src_x: f32,
}

/// `init_adv_text`: frame at `(1280,720)`, children at the native offsets with
/// their sprite centres `(20,16)` (the volume track `(56,16)`).
pub const BUTTONS: [ButtonGeometry; 18] = [
    ButtonGeometry { x: 279.0, y: BAR_TOP, width: 40.0, height: 32.0, src_x: 480.0 },
    ButtonGeometry { x: 449.0, y: BAR_TOP, width: 40.0, height: 32.0, src_x: 520.0 },
    ButtonGeometry { x: 497.0, y: BAR_TOP, width: 40.0, height: 32.0, src_x: 560.0 },
    ButtonGeometry { x: 328.0, y: BAR_TOP, width: 112.0, height: 32.0, src_x: 720.0 },
    ButtonGeometry { x: 622.0, y: BAR_TOP, width: 40.0, height: 32.0, src_x: 0.0 },
    ButtonGeometry { x: 672.0, y: BAR_TOP, width: 40.0, height: 32.0, src_x: 40.0 },
    ButtonGeometry { x: 722.0, y: BAR_TOP, width: 40.0, height: 32.0, src_x: 80.0 },
    ButtonGeometry { x: 772.0, y: BAR_TOP, width: 40.0, height: 32.0, src_x: 280.0 },
    ButtonGeometry { x: 823.0, y: BAR_TOP, width: 40.0, height: 32.0, src_x: 120.0 },
    ButtonGeometry { x: 872.0, y: BAR_TOP, width: 40.0, height: 32.0, src_x: 160.0 },
    ButtonGeometry { x: 922.0, y: BAR_TOP, width: 40.0, height: 32.0, src_x: 200.0 },
    ButtonGeometry { x: 973.0, y: BAR_TOP, width: 40.0, height: 32.0, src_x: 240.0 },
    ButtonGeometry { x: 1020.0, y: BAR_TOP, width: 40.0, height: 32.0, src_x: 320.0 },
    ButtonGeometry { x: 1061.0, y: BAR_TOP, width: 40.0, height: 32.0, src_x: 360.0 },
    ButtonGeometry { x: 1102.0, y: BAR_TOP, width: 40.0, height: 32.0, src_x: 400.0 },
    ButtonGeometry { x: 1144.0, y: BAR_TOP, width: 40.0, height: 32.0, src_x: 440.0 },
    ButtonGeometry { x: 1185.0, y: BAR_TOP, width: 40.0, height: 32.0, src_x: 680.0 },
    ButtonGeometry { x: 1223.0, y: BAR_TOP, width: 40.0, height: 32.0, src_x: 600.0 },
];

/// Pattern row of a button (`sp_pat_y`).
pub const ROW_DISABLED: u32 = 0;
pub const ROW_NORMAL: u32 = 1;
pub const ROW_HOVER: u32 = 2;
pub const ROW_PRESSED: u32 = 3;

/// Quick menu state: reveal clock, hover/press state and the master volume the
/// slider edits.
#[derive(Debug, Clone, PartialEq)]
pub struct QuickMenu {
    /// 0 = fully hidden, 1 = fully shown (`lerp(0,255,f)` is derived from it).
    shown: f32,
    /// Native `counter`: frames the bar stays out after the pointer leaves.
    hold: i32,
    /// Whether the row should be on display this frame.
    target: bool,
    hovered: Option<Control>,
    pressed: Option<Control>,
    /// `system->txt_frame_lock`, toggled by `CB_PIN`.
    pub pinned: bool,
    /// Master volume the slider edits, 0..=100.
    pub volume: u8,
    /// Volume button drag in progress (`EV_DRAG`).
    dragging: bool,
    /// Last pointer position in logical screen coordinates.
    cursor: (f32, f32),
    /// Button released over the bar, for the engine to dispatch.
    activated: Option<Control>,
}

impl Default for QuickMenu {
    fn default() -> Self {
        Self {
            shown: 0.0,
            hold: 0,
            target: false,
            hovered: None,
            pressed: None,
            pinned: false,
            volume: 100,
            dragging: false,
            cursor: (0.0, 0.0),
            activated: None,
        }
    }
}

impl QuickMenu {
    /// Current display level, 0..=255.
    pub fn level(&self) -> u8 {
        (self.shown * 255.0).round() as u8
    }

    /// Whether any part of the bar is drawn.
    pub fn is_visible(&self) -> bool {
        self.shown > 0.0
    }

    /// Vertical offset of the sliding row (20 px while hidden, 0 when shown).
    pub fn offset_y(&self) -> f32 {
        HIDDEN_OFFSET * (1.0 - self.shown)
    }

    /// Button the pointer rests on, if the bar is on display.
    pub fn hovered(&self) -> Option<Control> {
        self.hovered
    }

    pub fn pressed(&self) -> Option<Control> {
        self.pressed
    }

    /// Pointer position in logical coordinates.
    pub fn set_pointer(&mut self, x: f32, y: f32) {
        self.cursor = (x, y);
    }

    /// True while the pointer is in the bottom reveal strip.
    fn pointer_in_reveal_zone(&self) -> bool {
        let (_, y) = self.cursor;
        y >= raster::SCREEN_HEIGHT as f32 - REVEAL_ZONE
    }

    /// Advance the reveal clock.
    ///
    /// `text_visible` is `save_temp->var[VAR_FRAME_MENU]`: the native task
    /// never shows the row before a text window has been opened.
    pub fn tick(&mut self, dt_ms: f32, text_visible: bool) {
        let inside = text_visible && self.pointer_in_reveal_zone();
        if !text_visible {
            self.hold = 0;
            self.target = false;
        } else if self.pinned || self.hold > 0 || self.dragging {
            // `if(txt_frame_lock || (counter > 0) || hold_adv_ctrl)` keeps the
            // row out and spends one frame of the leave delay.
            self.hold = (self.hold - 1).max(0);
            self.target = true;
        } else if inside {
            self.hold = HIDE_DELAY_FRAMES;
            self.target = true;
        } else {
            self.target = false;
        }

        let step = if ANIM_MS > 0.0 { dt_ms / ANIM_MS } else { 1.0 };
        if self.target {
            self.shown = (self.shown + step).min(1.0);
        } else {
            self.shown = (self.shown - step).max(0.0);
        }
        if !self.target && self.shown == 0.0 {
            // Once the row is gone nothing can be hovered or held.
            self.hovered = None;
            if self.pressed.is_some() && !self.dragging {
                self.pressed = None;
            }
        }
    }

    /// Button under `(x, y)`, searched from the last entry like
    /// `sp_hit(sp_adv_ctrl, CB_MAX)`.
    pub fn hit(&self, x: f32, y: f32) -> Option<Control> {
        if !self.is_visible() {
            return None;
        }
        let offset = self.offset_y();
        for control in Control::ALL.iter().rev() {
            let button = BUTTONS[control.index()];
            let top = button.y + offset;
            if x >= button.x
                && x < button.x + button.width
                && y >= top
                && y < top + button.height
            {
                return Some(*control);
            }
        }
        None
    }

    /// Pointer moved: update the hovered button (`EV_CHECK` / `EV_ENTER` /
    /// `EV_LEAVE`) and act like `EV_DRAG` while the volume is held.
    pub fn hover(&mut self, x: f32, y: f32) {
        self.set_pointer(x, y);
        let hit = self.hit(x, y);
        self.hovered = hit;
        if self.dragging {
            self.drag_volume(x);
        }
    }

    /// Left button pressed on the bar. Returns true when the press belongs to
    /// the bar, so the engine keeps it away from the ADV click wait.
    pub fn press(&mut self, x: f32, y: f32) -> bool {
        self.set_pointer(x, y);
        let Some(control) = self.hit(x, y) else {
            return false;
        };
        self.hovered = Some(control);
        self.pressed = Some(control);
        if control == Control::Volume {
            self.dragging = true;
            self.drag_volume(x);
        }
        true
    }

    /// Pointer moved while the left button is held.
    pub fn drag(&mut self, x: f32, y: f32) {
        self.set_pointer(x, y);
        if self.dragging {
            self.drag_volume(x);
        }
    }

    /// Left button released. Returns true when the bar consumed it.
    ///
    /// A release over the pressed button activates it (`EV_LB_UP`), except for
    /// the volume, whose value is already applied by the drag.
    pub fn release(&mut self, x: f32, y: f32) -> bool {
        self.set_pointer(x, y);
        let pressed = self.pressed.take();
        self.dragging = false;
        let Some(control) = pressed else {
            return false;
        };
        let inside = self.hit(x, y) == Some(control);
        if inside && control != Control::Volume {
            if control == Control::Pin {
                self.pinned = !self.pinned;
                self.hold = HIDE_DELAY_FRAMES;
            }
            self.activated = Some(control);
        }
        // A press that started on the bar owns the release even when it ends
        // outside, like the native event list (`cancel_event`).
        true
    }

    /// Button the engine still has to dispatch.
    pub fn take_activated(&mut self) -> Option<Control> {
        self.activated.take()
    }

    /// `clamp(mouse_x - sp_adv_vol_fade->update.left, 0, 100)`.
    fn drag_volume(&mut self, x: f32) {
        let value = (x - VOLUME_TRACK_LEFT).clamp(0.0, 100.0);
        self.volume = value as u8;
    }

    /// Change the volume from outside the slider (the CONFIG screen).
    pub fn set_volume(&mut self, volume: u8) {
        self.volume = volume.min(100);
    }

    /// Draw the bar over `canvas`.
    ///
    /// `hints` holds the localised help string per button (`updat_adv_hint`).
    pub fn draw<F>(
        &self,
        canvas: &mut Canvas,
        sheet: &Image,
        hints: &[String],
        glyphs: &mut GlyphLibrary,
        load: &mut F,
    ) where
        F: FnMut(u8, u8) -> Option<Vec<u8>>,
    {
        let level = self.level();
        if level == 0 {
            return;
        }
        let offset = self.offset_y();
        for control in Control::ALL {
            let button = BUTTONS[control.index()];
            let row = if self.pressed == Some(control) {
                ROW_PRESSED
            } else if self.hovered == Some(control) {
                ROW_HOVER
            } else {
                ROW_NORMAL
            };
            // `CB_PIN` selects its locked sprite column when the frame is
            // pinned (`sp_pat_x(sp_adv_ctrl[CB_PIN], 600, lock)`).
            let src_x = if control == Control::Pin && self.pinned {
                640.0
            } else {
                button.src_x
            };
            canvas.draw_image_region(
                sheet,
                Rect {
                    x: src_x,
                    y: (row * 32) as f32,
                    width: button.width,
                    height: button.height,
                },
                Rect {
                    x: button.x,
                    y: button.y + offset,
                    width: button.width,
                    height: button.height,
                },
                level,
            );
        }

        // Volume track: filled part of the `838,14` region plus the knob, both
        // children of the volume button (`set_ctrl_button(CB_VOLUME, ...)`).
        let volume_row = if self.pressed == Some(Control::Volume) {
            ROW_PRESSED
        } else if self.hovered == Some(Control::Volume) {
            ROW_HOVER
        } else {
            ROW_NORMAL
        };
        let volume = self.volume.min(100);
        if volume > 0 {
            canvas.draw_image_region(
                sheet,
                Rect {
                    x: 838.0,
                    y: (14 + volume_row * 32) as f32,
                    width: volume as f32,
                    height: 4.0,
                },
                Rect {
                    x: VOLUME_TRACK_LEFT,
                    y: self.volume_top() + offset,
                    width: volume as f32,
                    height: 4.0,
                },
                level,
            );
        }
        canvas.draw_image_region(
            sheet,
            Rect {
                x: 944.0,
                y: (volume_row * 32) as f32,
                width: 14.0,
                height: 14.0,
            },
            Rect {
                x: 327.0 + volume as f32,
                y: self.volume_top() + offset - 12.0,
                width: 14.0,
                height: 14.0,
            },
            level,
        );

        // Help bubble above the hovered button (`updat_adv_hint`).
        let Some(control) = self.hovered else {
            return;
        };
        let Some(text) = hints.get(control.index()) else {
            return;
        };
        if text.is_empty() {
            return;
        }
        let anchor_x = BUTTONS[control.index()].x + BUTTONS[control.index()].width / 2.0;
        let n = glyphs.measure(text, 14) as f32;
        let width = 25.0 + n + 25.0;
        let left = (anchor_x - width / 2.0)
            .clamp(0.0, raster::SCREEN_WIDTH as f32 - width)
            .round();
        let top = (self.hint_anchor_y() + offset - 13.0).round();
        canvas.draw_image_region(
            sheet,
            Rect {
                x: 0.0,
                y: 128.0,
                width: 25.0 + n,
                height: 26.0,
            },
            Rect {
                x: left,
                y: top,
                width: 25.0 + n,
                height: 26.0,
            },
            level,
        );
        canvas.draw_image_region(
            sheet,
            Rect {
                x: 275.0,
                y: 128.0,
                width: 25.0,
                height: 26.0,
            },
            Rect {
                x: left + 25.0 + n,
                y: top,
                width: 25.0,
                height: 26.0,
            },
            level,
        );
        glyphs.draw_text(
            canvas,
            (left + 25.0) as i64,
            (top + 6.0) as i64,
            14,
            text,
            [255, 255, 255, 255],
            None,
            level,
            load,
        );
    }

    /// Top of the volume track (`CB_VOLUME` anchor y 703 minus its centre 2).
    fn volume_top(&self) -> f32 {
        BAR_TOP + 14.0
    }

    /// Hint anchor y: the `sp_adv_hint` child of the frame (`-48`, centre 13).
    fn hint_anchor_y(&self) -> f32 {
        raster::SCREEN_HEIGHT as f32 - 48.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown_bar() -> QuickMenu {
        let mut menu = QuickMenu::default();
        menu.set_pointer(640.0, 700.0);
        for _ in 0..20 {
            menu.tick(16.0, true);
        }
        menu
    }

    #[test]
    fn pointer_in_the_bottom_strip_reveals_the_bar() {
        let mut menu = QuickMenu::default();
        menu.set_pointer(640.0, 700.0);
        menu.tick(100.0, true);
        assert!(menu.is_visible());
        assert!((menu.shown - 0.5).abs() < 0.01);
        menu.tick(100.0, true);
        assert_eq!(menu.level(), 255);
        assert_eq!(menu.offset_y(), 0.0);
    }

    #[test]
    fn hidden_bar_slides_in_from_below_the_screen() {
        let mut menu = QuickMenu::default();
        menu.set_pointer(640.0, 700.0);
        menu.tick(0.0, true);
        assert_eq!(menu.offset_y(), HIDDEN_OFFSET);
        assert_eq!(menu.level(), 0);
    }

    #[test]
    fn the_bar_stays_out_for_the_native_leave_delay() {
        let mut menu = QuickMenu::default();
        menu.set_pointer(640.0, 700.0);
        // One frame in the strip arms the whole 90-frame counter.
        menu.tick(200.0, true);
        assert_eq!(menu.level(), 255);
        menu.set_pointer(640.0, 300.0);
        for _ in 0..HIDE_DELAY_FRAMES {
            menu.tick(0.0, true);
            assert!(menu.is_visible());
        }
        menu.tick(ANIM_MS, true);
        assert!(!menu.is_visible());
    }

    #[test]
    fn no_text_window_keeps_the_bar_hidden() {
        let mut menu = QuickMenu::default();
        menu.set_pointer(640.0, 700.0);
        for _ in 0..20 {
            menu.tick(16.0, false);
        }
        assert!(!menu.is_visible());
    }

    #[test]
    fn pinning_keeps_the_bar_out_after_the_pointer_leaves() {
        let mut menu = shown_bar();
        menu.pinned = true;
        menu.set_pointer(640.0, 300.0);
        for _ in 0..(HIDE_DELAY_FRAMES + 40) {
            menu.tick(16.0, true);
        }
        assert_eq!(menu.level(), 255);
    }

    #[test]
    fn hit_testing_follows_the_native_button_offsets() {
        let menu = shown_bar();
        assert_eq!(menu.hit(792.0, 700.0), Some(Control::Config));
        assert_eq!(menu.hit(1230.0, 700.0), Some(Control::Pin));
        assert_eq!(menu.hit(200.0, 700.0), None);
        assert_eq!(menu.hit(792.0, 400.0), None);
    }

    #[test]
    fn volume_drag_maps_the_track_to_percent() {
        let mut menu = shown_bar();
        assert!(menu.press(VOLUME_TRACK_LEFT, 700.0));
        assert_eq!(menu.volume, 0);
        menu.drag(VOLUME_TRACK_LEFT + 50.0, 700.0);
        assert_eq!(menu.volume, 50);
        menu.drag(VOLUME_TRACK_LEFT + 250.0, 700.0);
        assert_eq!(menu.volume, 100);
        menu.release(VOLUME_TRACK_LEFT + 250.0, 700.0);
        // The volume never reports an activation: its value was already set.
        assert_eq!(menu.take_activated(), None);
    }

    #[test]
    fn release_over_a_button_activates_it() {
        let mut menu = shown_bar();
        assert!(menu.press(792.0, 700.0));
        assert_eq!(menu.pressed(), Some(Control::Config));
        assert!(menu.release(792.0, 700.0));
        assert_eq!(menu.take_activated(), Some(Control::Config));
        assert_eq!(menu.take_activated(), None);
    }

    #[test]
    fn releasing_outside_the_button_cancels_it() {
        let mut menu = shown_bar();
        menu.press(792.0, 700.0);
        // The bar still owns the release (the native event is cancelled), but
        // the button only activates when the pointer is back over it.
        assert!(menu.release(792.0, 400.0));
        assert_eq!(menu.take_activated(), None);
    }

    #[test]
    fn pin_toggles_on_release() {
        let mut menu = shown_bar();
        menu.press(1230.0, 700.0);
        menu.release(1230.0, 700.0);
        assert!(menu.pinned);
        assert_eq!(menu.take_activated(), Some(Control::Pin));
    }

    #[test]
    fn hint_ids_start_at_the_native_localisation_row() {
        assert_eq!(Control::Voice.hint_id(), 5);
        assert_eq!(Control::Pin.hint_id(), 22);
    }
}
