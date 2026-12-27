//! Choice menu (`adv/menu.inc`).
//!
//! The native menu is a task (`adv_menu_task`) that shows one frame sprite per
//! entry and waits for `ev_adv_menu` to report a selection. This module models
//! the part a host can observe without the sprite layer: which entries are
//! shown and in which order, where their frames sit on the 1280x720 screen, the
//! cursor / hover / press state that the event handler maintains, and the
//! fade-in values the task applies every frame.
//!
//! Geometry is copied from the task setup:
//!
//! ```c
//! sp_adv_menu_frame[i] = sp_defc(frame_prio, SP_ON, 640, 192+i*78,
//!                                BT_ADV_MENU_FRAME, RC(0,0,1038,78), 519, 39, NULL);
//! sp_adv_menu_text[i]  = sp_defc(..., 0, 0, BT_ADV_MENU_TEXT,
//!                                RC(0,i*24,w,h), w/2, h/2, sp_adv_menu_frame[i]);
//! ```
//!
//! Both hot spots are centers, so a frame occupies
//! `x in 640 +/- 519` and `y in 192+i*78 +/- 39`.

/// Largest number of entries `set_adv_menu` accepts (`ADV_MENU_MAX`).
pub const ADV_MENU_MAX: usize = 7;

/// Frame sprite width (`RC(0,0,1038,78)`).
pub const FRAME_WIDTH: f32 = 1038.0;
/// Frame sprite height.
pub const FRAME_HEIGHT: f32 = 78.0;
/// Horizontal center of every frame.
pub const FRAME_CENTER_X: f32 = 640.0;
/// Vertical center of the first frame.
pub const FRAME_FIRST_CENTER_Y: f32 = 192.0;
/// Vertical distance between two frames.
pub const FRAME_PITCH: f32 = 78.0;
/// Horizontal travel of the slide-in animation (`lerp(100, 0, ...)`).
pub const SLIDE_DISTANCE: f32 = 100.0;
/// Fade time of one entry in milliseconds.
pub const FADE_MS: u64 = 300;
/// Delay added per entry in milliseconds.
pub const STAGGER_MS: u64 = 50;
/// Width of the text texture (`galloc(BT_ADV_MENU_TEXT, 934, 24*count, 32)`).
pub const TEXT_WIDTH: f32 = 934.0;
/// Height of one text line.
pub const TEXT_HEIGHT: f32 = 24.0;

/// Axis-aligned rectangle in screen coordinates.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.width && y >= self.y && y < self.y + self.height
    }
}

/// One entry collected by `set_adv_menu`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuItem {
    /// Option id pushed by the script (`adv_menu[].id`).
    pub id: i32,
    /// Message text of the entry (`adv_menu[].text`).
    pub text: String,
    /// Byte offset of the branch target (`adv_menu[].pc`).
    pub target: i32,
    /// Selection flag (`adv_menu[].enable`).
    pub enabled: bool,
}

/// One entry as it is drawn this frame.
#[derive(Debug, Clone, PartialEq)]
pub struct MenuFrame {
    /// Position in display order.
    pub display: usize,
    /// Position in the order the script pushed it (`adv_menu_order[n]`).
    pub original: usize,
    pub id: i32,
    pub text: String,
    pub enabled: bool,
    /// Frame rectangle, including the slide-in offset.
    pub rect: Rect,
    /// Text rectangle, centered on the frame like the child sprite.
    pub text_rect: Rect,
    /// Fade level of the frame (`sp_chg_level`, 0-255).
    pub alpha: u8,
    /// Fade level of the text; disabled entries use `alpha / 3`.
    pub text_alpha: u8,
    /// The keyboard cursor sits on this entry.
    pub cursor: bool,
    /// The mouse hovers this entry (`sp_pat_y(..., 1)`).
    pub hovered: bool,
    /// The mouse holds this entry down (`sp_pat_y(..., 2)`).
    pub pressed: bool,
}

/// Snapshot of the menu for one frame.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MenuDraw {
    /// Fade level of the shared backdrop (`sys_shadow`).
    pub shadow_alpha: u8,
    /// Frames in display order.
    pub frames: Vec<MenuFrame>,
}

/// `SNDPLAY` calls of `ev_adv_menu`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuSound {
    /// `SND_CURSOR` (`sys_cursor`) when the pointer enters a row.
    Cursor,
    /// `SND_DECIDE` (`sys_yes`) when a row is pressed or the decide key
    /// activates one.
    Decide,
}

/// Repeating random number source used for the shuffle.
///
/// The native uses `rand()`, which cannot be reproduced; the menu therefore
/// takes an explicit seed so a headless run stays deterministic. A zero seed
/// disables the shuffle's randomness (the order is left alone).
#[derive(Debug, Clone, Copy)]
pub struct MenuRng(u32);

impl MenuRng {
    pub fn new(seed: u32) -> Self {
        // Avoid the fixed point of the xorshift generator.
        Self(if seed == 0 { 0x9e37_79b9 } else { seed })
    }

    pub fn next_u32(&mut self) -> u32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        x
    }
}

/// Menu state of the ADV view.
#[derive(Debug, Clone, Default)]
pub struct MenuState {
    /// Entries in the order the script pushed them.
    pub items: Vec<MenuItem>,
    /// Display order: `order[n]` is the index of the entry shown at row `n`.
    pub order: Vec<usize>,
    /// Row the keyboard cursor sits on (`n` of `ev_adv_menu`).
    pub cursor: Option<usize>,
    /// Row the mouse hovers (`EV_CHECK` result).
    pub hover: Option<usize>,
    /// Row the mouse holds down (`EV_LB_DOWN`).
    pub pressed: Option<usize>,
    /// Milliseconds since the menu opened, used for the fade and slide.
    pub elapsed_ms: u64,
    /// `task->phase 3`: a pick was made and the frames are fading out.
    pub closing: bool,
    /// Milliseconds since the fade out began.
    pub close_ms: u64,
    /// True while the menu is on screen.
    pub open: bool,
    /// `SNDPLAY` calls the host has to run.
    sounds: Vec<MenuSound>,
}

impl MenuState {
    /// Build the menu the way `adv_menu_task` phase 0 does: copy the display
    /// order, shuffle when requested, park the cursor on the first selectable
    /// entry and restart the fade.
    pub fn open(&mut self, items: Vec<MenuItem>, shuffle: bool, seed: u32) {
        self.items = items;
        self.order = (0..self.items.len()).collect();
        if shuffle && self.order.len() > 1 {
            let mut rng = MenuRng::new(seed);
            for i in 0..self.order.len() {
                let n = (rng.next_u32() as usize) % self.order.len();
                if i != n {
                    self.order.swap(i, n);
                }
            }
        }
        self.cursor = self.first_enabled();
        self.hover = None;
        self.pressed = None;
        self.elapsed_ms = 0;
        self.closing = false;
        self.close_ms = 0;
        self.sounds.clear();
        self.open = true;
    }

    /// `task->phase 3`: a pick was made; the frames fade out with the same
    /// staggered slide, mirrored, before the task ends.
    pub fn begin_close(&mut self) {
        if !self.open || self.closing {
            return;
        }
        self.closing = true;
        self.close_ms = 0;
        self.hover = None;
        self.pressed = None;
    }

    /// Close the menu (`task->phase = -1`).
    pub fn close(&mut self) {
        self.items.clear();
        self.order.clear();
        self.cursor = None;
        self.hover = None;
        self.pressed = None;
        self.elapsed_ms = 0;
        self.closing = false;
        self.close_ms = 0;
        self.sounds.clear();
        self.open = false;
    }

    /// Whether the menu is fading out (`task->phase 3`).
    pub fn is_closing(&self) -> bool {
        self.open && self.closing
    }

    /// Whether the fade out has run its full staggered duration.
    pub fn close_finished(&self) -> bool {
        !self.open || !self.closing || self.close_ms >= self.settle_ms()
    }

    /// Sounds queued since the last drain.
    pub fn take_sounds(&mut self) -> Vec<MenuSound> {
        std::mem::take(&mut self.sounds)
    }

    /// Queue a sound the host has to play (the keyboard decide path, which
    /// the native event system routes like `EV_LB_DOWN`).
    pub fn queue_sound(&mut self, sound: MenuSound) {
        self.sounds.push(sound);
    }

    /// First selectable row in display order.
    fn first_enabled(&self) -> Option<usize> {
        (0..self.order.len()).find(|&row| self.enabled_at(row))
    }

    /// Entry of display row `row`.
    pub fn item_at(&self, row: usize) -> Option<&MenuItem> {
        self.order.get(row).and_then(|&original| self.items.get(original))
    }

    /// Whether display row `row` can be selected.
    pub fn enabled_at(&self, row: usize) -> bool {
        self.item_at(row).map(|item| item.enabled).unwrap_or(false)
    }

    /// Time until every frame has faded in (`(count-1)*50 + 300`).
    pub fn settle_ms(&self) -> u64 {
        if self.order.is_empty() {
            0
        } else {
            (self.order.len() as u64 - 1) * STAGGER_MS + FADE_MS
        }
    }

    /// Advance the fade clock by `delta_ms`.
    pub fn tick(&mut self, delta_ms: u64) {
        if !self.open {
            return;
        }
        if self.closing {
            self.close_ms = self.close_ms.saturating_add(delta_ms);
            return;
        }
        self.elapsed_ms = self.elapsed_ms.saturating_add(delta_ms);
    }

    /// Fade factor of one row, 0..=1 (`clamp(tick - i*50, 0, 300) / 300`).
    fn fade_at(&self, row: usize) -> f32 {
        let tick = self.elapsed_ms.saturating_sub(row as u64 * STAGGER_MS);
        (tick.min(FADE_MS) as f32) / FADE_MS as f32
    }

    /// Fade factor of one row while the menu fades out (`task->phase 3`):
    /// the same staggered window, level running 255 -> 0.
    fn close_fade_at(&self, row: usize) -> f32 {
        let tick = self.close_ms.saturating_sub(row as u64 * STAGGER_MS);
        (tick.min(FADE_MS) as f32) / FADE_MS as f32
    }

    /// Whole-menu fade factor of the closing phase
    /// (`clamp(tick, 0, time) / time` of phase 3).
    fn close_shadow_f(&self) -> f32 {
        let time = self.settle_ms();
        if time == 0 {
            1.0
        } else {
            (self.close_ms.min(time) as f32) / time as f32
        }
    }

    /// Frame rectangle of a row at the current animation time.
    ///
    /// Even rows slide in from the left and odd rows from the right, and the
    /// whole stack eases into place over `FADE_MS`. The closing phase mirrors
    /// the slide (`x = 640 + lerp(0, 100, ...)` for even rows).
    pub fn rect_at(&self, row: usize) -> Rect {
        let eased = if self.closing {
            ease_out_pow(self.close_fade_at(row))
        } else {
            ease_out_pow(self.fade_at(row))
        };
        let offset = SLIDE_DISTANCE * (1.0 - eased);
        let center_x = if self.closing {
            // Phase 3: `640 + lerp(0,100,...)` for even rows, minus for odd.
            if row % 2 == 0 {
                FRAME_CENTER_X + (SLIDE_DISTANCE - offset)
            } else {
                FRAME_CENTER_X - (SLIDE_DISTANCE - offset)
            }
        } else if row % 2 == 0 {
            FRAME_CENTER_X - offset
        } else {
            FRAME_CENTER_X + offset
        };
        let center_y = FRAME_FIRST_CENTER_Y + row as f32 * FRAME_PITCH;
        Rect {
            x: center_x - FRAME_WIDTH / 2.0,
            y: center_y - FRAME_HEIGHT / 2.0,
            width: FRAME_WIDTH,
            height: FRAME_HEIGHT,
        }
    }

    /// Row under the mouse (`EV_CHECK`): the first selectable frame that
    /// contains the point, in display order.
    pub fn hit_test(&self, x: f32, y: f32) -> Option<usize> {
        (0..self.order.len()).find(|&row| self.enabled_at(row) && self.rect_at(row).contains(x, y))
    }

    /// Move the keyboard cursor by `delta` rows, skipping disabled entries and
    /// wrapping, which is what `EV_CURSOR` does for `KEY_LEFT`/`KEY_RIGHT`.
    pub fn move_cursor(&mut self, delta: isize) -> Option<usize> {
        let count = self.order.len();
        if count == 0 {
            return None;
        }
        let step = if delta < 0 { -1 } else { 1 };
        let mut row = self.cursor.unwrap_or(0) as isize;
        for _ in 0..count {
            row += step;
            if row < 0 {
                row = count as isize - 1;
            } else if row >= count as isize {
                row = 0;
            }
            if self.enabled_at(row as usize) {
                self.cursor = Some(row as usize);
                return self.cursor;
            }
        }
        None
    }

    /// Track the mouse position; returns the row under it.
    pub fn set_hover(&mut self, x: f32, y: f32) -> Option<usize> {
        if !self.open || self.closing {
            return None;
        }
        let hit = self.hit_test(x, y);
        // `EV_ENTER` fires when the pointer moves onto a row and plays
        // `SND_CURSOR`; `EV_LEAVE` only resets the pattern.
        if hit != self.hover && hit.is_some() {
            self.sounds.push(MenuSound::Cursor);
        }
        self.hover = hit;
        if let Some(row) = self.hover {
            self.cursor = Some(row);
        }
        self.hover
    }

    /// Press the left button at `(x, y)` (`EV_LB_DOWN`).
    pub fn press(&mut self, x: f32, y: f32) -> Option<usize> {
        if !self.open || self.closing {
            return None;
        }
        self.pressed = self.hit_test(x, y);
        self.hover = self.pressed;
        if let Some(row) = self.pressed {
            self.cursor = Some(row);
            // `EV_LB_DOWN`: `SNDPLAY(SND_DECIDE)` and the pressed pattern.
            self.sounds.push(MenuSound::Decide);
        }
        self.pressed
    }

    /// Release the left button; returns the row when the release happens on the
    /// same entry that was pressed (`is_event_area`).
    pub fn release(&mut self, x: f32, y: f32) -> Option<usize> {
        let pressed = self.pressed.take();
        if !self.open || self.closing {
            return None;
        }
        self.hover = self.hit_test(x, y);
        match (pressed, self.hover) {
            (Some(pressed), Some(released)) if pressed == released => Some(released),
            _ => None,
        }
    }

    /// Row the next decide input activates: the hovered entry when the mouse is
    /// over one, otherwise the keyboard cursor.
    pub fn active(&self) -> Option<usize> {
        self.hover.or(self.cursor)
    }

    /// Original (`adv_menu`) index of a display row.
    pub fn original_of(&self, row: usize) -> Option<usize> {
        self.order.get(row).copied()
    }

    /// Snapshot of the frames as they render this frame.
    pub fn draw(&self) -> MenuDraw {
        // Phase 1 fades the shadow in with the first row; phase 3 runs its
        // own whole-menu clock (`lerp(255, 0, clamp(tick,0,time)/time)`).
        let shadow_f = if self.closing {
            1.0 - self.close_shadow_f()
        } else {
            self.fade_at(0)
        };
        let shadow = (shadow_f * 255.0).round().clamp(0.0, 255.0) as u8;
        let mut frames = Vec::with_capacity(self.order.len());
        for row in 0..self.order.len() {
            let Some(item) = self.item_at(row) else {
                continue;
            };
            let rect = self.rect_at(row);
            let level = if self.closing {
                self.close_fade_at(row)
            } else {
                self.fade_at(row)
            };
            let alpha = ((if self.closing { 1.0 - level } else { level }) * 255.0)
                .round()
                .clamp(0.0, 255.0) as u8;
            let text_alpha = if item.enabled { alpha } else { alpha / 3 };
            frames.push(MenuFrame {
                display: row,
                original: self.order[row],
                id: item.id,
                text: item.text.clone(),
                enabled: item.enabled,
                rect,
                text_rect: Rect {
                    x: rect.x + (rect.width - TEXT_WIDTH) / 2.0,
                    y: rect.y + (rect.height - TEXT_HEIGHT) / 2.0,
                    width: TEXT_WIDTH,
                    height: TEXT_HEIGHT,
                },
                alpha,
                text_alpha,
                cursor: self.cursor == Some(row),
                hovered: self.hover == Some(row),
                pressed: self.pressed == Some(row),
            });
        }
        MenuDraw {
            shadow_alpha: shadow,
            frames,
        }
    }
}

fn ease_out_pow(f: f32) -> f32 {
    // `ease_out_pow` of `misc/game.c`: `1 - pow(1 - p, 2.0f)`.
    let t = f.clamp(0.0, 1.0);
    1.0 - (1.0 - t) * (1.0 - t)
}

/// Line the headless driver prints for a menu.
pub fn describe(draw: &MenuDraw) -> String {
    let mut out = format!("shadow={}", draw.shadow_alpha);
    for frame in &draw.frames {
        out.push_str(&format!(
            " | row{} orig{} id{} \"{}\" at ({:.0},{:.0}) {:.0}x{:.0} alpha={} text={} enabled={}{}{}{}",
            frame.display,
            frame.original,
            frame.id,
            frame.text,
            frame.rect.x,
            frame.rect.y,
            frame.rect.width,
            frame.rect.height,
            frame.alpha,
            frame.text_alpha,
            frame.enabled,
            if frame.cursor { " CURSOR" } else { "" },
            if frame.hovered { " HOVER" } else { "" },
            if frame.pressed { " PRESSED" } else { "" },
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(count: usize) -> Vec<MenuItem> {
        (0..count)
            .map(|index| MenuItem {
                id: index as i32 + 1,
                text: format!("entry {index}"),
                target: 0,
                enabled: true,
            })
            .collect()
    }

    #[test]
    fn frames_settle_on_the_native_grid() {
        let mut menu = MenuState::default();
        menu.open(items(3), false, 1);
        // At t=0 the first frame is fully slid out to the left.
        let start = menu.rect_at(0);
        assert_eq!(start.x, 640.0 - 519.0 - SLIDE_DISTANCE);
        assert_eq!(start.y, 192.0 - 39.0);
        assert_eq!(start.width, 1038.0);
        assert_eq!(start.height, 78.0);
        // Nothing has faded in yet.
        assert_eq!(menu.draw().frames[0].alpha, 0);
        menu.tick(FADE_MS);
        let first = menu.rect_at(0);
        assert_eq!(first.x, 640.0 - 519.0);
        assert_eq!(first.y, 192.0 - 39.0);
        let third = menu.rect_at(2);
        assert_eq!(third.y, 192.0 + 2.0 * 78.0 - 39.0);
        assert_eq!(menu.draw().frames[0].alpha, 255);
    }

    #[test]
    fn fade_staggers_entries_by_fifty_ms() {
        let mut menu = MenuState::default();
        menu.open(items(3), false, 1);
        menu.tick(100);
        let draw = menu.draw();
        assert!(draw.frames[0].alpha > draw.frames[1].alpha);
        assert!(draw.frames[1].alpha > 0);
        // The third entry starts fading 100 ms after the first.
        assert_eq!(draw.frames[2].alpha, 0);
        menu.tick(400);
        let draw = menu.draw();
        assert_eq!(draw.frames[0].alpha, 255);
        assert_eq!(draw.frames[2].alpha, 255);
        // The slide-in ends at the resting rectangle.
        assert_eq!(draw.frames[1].rect.x, 640.0 - 519.0);
    }

    #[test]
    fn cursor_wraps_and_skips_disabled_entries() {
        let mut menu = MenuState::default();
        let mut entries = items(4);
        entries[2].enabled = false;
        menu.open(entries, false, 1);
        assert_eq!(menu.cursor, Some(0));
        assert_eq!(menu.move_cursor(1), Some(1));
        assert_eq!(menu.move_cursor(1), Some(3));
        assert_eq!(menu.move_cursor(1), Some(0));
        assert_eq!(menu.move_cursor(-1), Some(3));
    }

    #[test]
    fn hover_and_click_map_screen_points_to_rows() {
        let mut menu = MenuState::default();
        menu.open(items(3), false, 1);
        // Midpoint of the second frame.
        let rect = menu.rect_at(1);
        let point = (rect.x + 20.0, rect.y + 10.0);
        assert_eq!(menu.hit_test(point.0, point.1), Some(1));
        assert_eq!(menu.set_hover(point.0, point.1), Some(1));
        assert_eq!(menu.cursor, Some(1));
        assert_eq!(menu.press(point.0, point.1), Some(1));
        // Releasing outside the pressed frame does not select.
        assert_eq!(menu.release(5.0, 5.0), None);
        assert_eq!(menu.press(point.0, point.1), Some(1));
        assert_eq!(menu.release(point.0, point.1), Some(1));
    }

    #[test]
    fn disabled_entries_are_not_hit() {
        let mut menu = MenuState::default();
        let mut entries = items(2);
        entries[0].enabled = false;
        menu.open(entries, false, 1);
        // `open` parks the cursor on the first selectable row.
        assert_eq!(menu.cursor, Some(1));
        let rect = menu.rect_at(0);
        assert_eq!(menu.hit_test(rect.x + 5.0, rect.y + 5.0), None);
    }

    #[test]
    fn shuffle_keeps_every_entry_and_is_seeded() {
        let mut a = MenuState::default();
        a.open(items(7), true, 12345);
        let mut b = MenuState::default();
        b.open(items(7), true, 12345);
        assert_eq!(a.order, b.order);
        let mut sorted = a.order.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, (0..7).collect::<Vec<_>>());
        assert_ne!(a.order, (0..7).collect::<Vec<_>>());
    }

    #[test]
    fn settle_time_covers_the_last_entry() {
        let mut menu = MenuState::default();
        assert_eq!(menu.settle_ms(), 0);
        menu.open(items(3), false, 1);
        assert_eq!(menu.settle_ms(), 2 * 50 + 300);
    }

    #[test]
    fn close_clears_the_menu() {
        let mut menu = MenuState::default();
        menu.open(items(2), false, 1);
        menu.close();
        assert!(!menu.open);
        assert!(menu.items.is_empty());
        assert_eq!(menu.active(), None);
    }

    #[test]
    fn fade_out_mirrors_the_slide_and_finishes_on_the_stagger_clock() {
        let mut menu = MenuState::default();
        menu.open(items(3), false, 1);
        menu.tick(400); // fully faded in
        menu.begin_close();
        assert!(menu.is_closing());
        // The closing clock restarts at the resting rectangle.
        let start = menu.rect_at(0);
        assert_eq!(start.x, 640.0 - 519.0);
        assert_eq!(menu.draw().frames[0].alpha, 255);
        assert_eq!(menu.draw().shadow_alpha, 255);
        // Half way, even rows slide right out (`640 + lerp(0,100,...)`).
        menu.tick(150);
        let mid = menu.rect_at(0);
        assert!(mid.x > 640.0 - 519.0, "even rows slide right");
        assert!(menu.draw().frames[0].alpha < 255);
        assert!(menu.draw().shadow_alpha < 255);
        // The fade out runs the same `(count-1)*50 + 300` duration.
        assert_eq!(menu.settle_ms(), 2 * 50 + 300);
        menu.tick(400);
        assert!(menu.close_finished());
        // The last entry starts fading `i*50` late, so at the end it has
        // reached its own full window.
        assert_eq!(menu.draw().frames[2].alpha, 0);
    }

    #[test]
    fn input_is_ignored_while_the_menu_fades_out() {
        let mut menu = MenuState::default();
        menu.open(items(2), false, 1);
        menu.begin_close();
        let rect = menu.rect_at(1);
        assert_eq!(menu.set_hover(rect.x + 10.0, rect.y + 10.0), None);
        assert_eq!(menu.press(rect.x + 10.0, rect.y + 10.0), None);
        assert_eq!(menu.release(rect.x + 10.0, rect.y + 10.0), None);
        assert_eq!(menu.sounds.len(), 0);
    }

    #[test]
    fn hover_and_press_queue_the_native_sounds() {
        let mut menu = MenuState::default();
        menu.open(items(2), false, 1);
        let rect = menu.rect_at(0);
        let point = (rect.x + 10.0, rect.y + 10.0);
        // `EV_ENTER`: one cursor sound when the pointer moves onto a row.
        menu.set_hover(point.0, point.1);
        assert_eq!(menu.sounds, vec![MenuSound::Cursor]);
        // Hovering the same row again stays silent (`EV_ENTER` fired once).
        menu.set_hover(point.0, point.1);
        assert_eq!(menu.sounds.len(), 1);
        // `EV_LB_DOWN`: the decide sound.
        menu.press(point.0, point.1);
        assert_eq!(menu.sounds, vec![MenuSound::Cursor, MenuSound::Decide]);
        assert_eq!(menu.take_sounds(), vec![MenuSound::Cursor, MenuSound::Decide]);
        assert!(menu.take_sounds().is_empty());
    }
}
