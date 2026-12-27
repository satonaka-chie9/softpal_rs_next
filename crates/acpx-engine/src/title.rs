//! Title screen of the ACPX engine (`sys/title.c`).
//!
//! The native title is not a script: `title.c` builds a small sprite scene and
//! runs three tasks over it.
//!
//! * `title_view_task` fades the layers in over 2.5 s: the `MOT` background
//!   zooms from 7/6 to 1 while the logo shadow, base, light source and text
//!   appear one after the other (500 ms apart), then the menu rows unfold
//!   vertically and the copyright appears.
//! * `light_task` scrolls a band of `light.png` over the logo, masked by
//!   `logo_mask.png` and added on top, every 6 s plus a random pause.
//! * `title_task` polls the seven menu rows and dispatches the chosen entry.
//!
//! The geometry below is the native sprite setup (`main()` of `title.c`);
//! `menu_text.png` holds the four 58 px rows of every entry (disabled, normal,
//! hover, pressed), so the menu needs no font rendering.

use std::sync::Arc;

use crate::input::KeyCode;
use crate::mot::{Mot, MotPlayer};
use crate::raster::{Canvas, Image, Rect, SCREEN_HEIGHT, SCREEN_WIDTH};
use crate::vm::VM;

/// Number of menu rows (`MENU_MAX`).
pub const MENU_MAX: usize = 7;
/// Height of one row of `menu_text.png`.
const MENU_ROW_HEIGHT: f32 = 58.0;
/// Anchor x of every menu row; the row is right-aligned to it (`cx = width`).
const MENU_CENTER_X: f32 = 1256.0;
/// Anchor y of the first row.
const MENU_TOP_Y: f32 = 246.0;
/// Vertical pitch between rows.
const MENU_PITCH: f32 = 59.0;
/// The native rows use `cy = 34`, so a zoomed row grows around that anchor.
const MENU_ANCHOR_Y: f32 = 34.0;
/// Row rectangles of `menu_text.png` in the native menu order: the sheet is
/// one horizontal strip of the seven entries (`rect[MENU_MAX][4]` of
/// `title.c`), left/right pairs being 0/196, 196/390, ... 1039/1148.
const MENU_LEFTS: [f32; MENU_MAX] = [0.0, 196.0, 390.0, 498.0, 642.0, 777.0, 1039.0];
/// Row widths, `right - left` of the same rectangles.
const MENU_WIDTHS: [f32; MENU_MAX] = [196.0, 194.0, 108.0, 144.0, 135.0, 262.0, 109.0];

/// Anchor of the logo sprite chain.
const LOGO_ORIGIN: (f32, f32) = (656.0, 320.0);
const LOGO_SHADOW_CENTER: (f32, f32) = (108.0, 290.0);
const LOGO_BASE_CENTER: (f32, f32) = (90.0, 273.0);
const LOGO_LIGHT_CENTER: (f32, f32) = (90.0, 272.0);
const LOGO_TEXT_CENTER: (f32, f32) = (101.0, 256.0);
const COPYRIGHT_ORIGIN: (f32, f32) = (640.0, 704.0);
const COPYRIGHT_CENTER: (f32, f32) = (178.0, 7.0);

/// Milliseconds the native intro takes before the menu is fully visible.
const INTRO_MS: u32 = 2500;
/// Milliseconds the fade-to-black of a chosen entry takes.
const FADE_OUT_MS: u32 = 1000;
/// One sweep of the logo shine.
const SHINE_SWEEP_MS: u32 = 6000;

/// Menu rows, in the native order (`MENU_*` of `title.c`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TitleEntry {
    Continue = 0,
    NewGame = 1,
    Load = 2,
    Config = 3,
    Extra = 4,
    WebSite = 5,
    Quit = 6,
}

/// Feedback sounds the title requests (`SNDPLAY` of `ev_menu`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TitleSound {
    Cursor,
    Click,
    Start,
}

/// What the player picked on the title screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TitleAction {
    Continue,
    NewGame,
    Load,
    Config,
    Extra,
    WebSite,
    Quit,
}

/// Decoded title artwork.
pub struct TitleAssets {
    logo_shadow: Option<Image>,
    logo_base: Option<Image>,
    logo_mask: Option<Image>,
    logo_text: Option<Image>,
    menu_text: Option<Image>,
    copyright: Option<Image>,
    light: Option<Image>,
    background: Option<TitleBackground>,
}

enum TitleBackground {
    Mot(MotPlayer),
    Picture(Arc<Image>),
}

impl TitleAssets {
    /// Load the artwork from the archives the native build reads: the title
    /// sprites live in `gfx.bin`, the animated backdrop in `bg.bin`.
    pub fn load(vm: &mut VM) -> anyhow::Result<Self> {
        let (logo_shadow, logo_base, logo_mask, logo_text, menu_text, copyright, light) = {
            let mut read = |name: &str| -> Option<Image> {
                vm.read_archive_member("gfx.bin", name)
                    .and_then(|data| Image::from_png(&data).ok())
            };
            (
                read("sys\\title\\logo_shadow.png"),
                read("sys\\title\\logo_base.png"),
                read("sys\\title\\logo_mask.png"),
                read("sys\\title\\logo_text.png"),
                read("sys\\title\\menu_text.png"),
                read("sys\\title\\copyright.png"),
                read("sys\\title\\light.png"),
            )
        };
        for (name, present) in [
            ("logo_shadow", logo_shadow.is_some()),
            ("logo_base", logo_base.is_some()),
            ("logo_mask", logo_mask.is_some()),
            ("logo_text", logo_text.is_some()),
            ("menu_text", menu_text.is_some()),
            ("copyright", copyright.is_some()),
            ("light", light.is_some()),
        ] {
            if !present {
                log::warn!("title: sys\\title\\{name}.png is missing from gfx.bin");
            }
        }
        let background = load_background(vm);
        if background.is_none() {
            log::warn!("title: no backdrop was loaded from bg.bin");
        }
        Ok(Self {
            logo_shadow,
            logo_base,
            logo_mask,
            logo_text,
            menu_text,
            copyright,
            light,
            background,
        })
    }
}

/// `update_bg(0)`: the backdrop depends on the hour of the day. The port has no
/// timezone database, so the hour is read from the UTC clock.
fn title_background_name() -> &'static str {
    let hour = utc_hour();
    if (6..17).contains(&hour) {
        "bg_タイトルa"
    } else if hour == 17 {
        "bg_タイトルb"
    } else {
        "bg_タイトルc"
    }
}

fn utc_hour() -> u32 {
    use std::time::{SystemTime, UNIX_EPOCH};
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0);
    ((seconds / 3600) % 24) as u32
}

/// Resolve the backdrop through the image database, like `load_bg` does: the
/// `option` column selects a `MOT` animation, anything else a still image.
fn load_background(vm: &mut VM) -> Option<TitleBackground> {
    let name = title_background_name();
    let id = vm.image_id(name)?;
    let info = vm.image_info(id)?;
    log::info!(
        "title: backdrop {name:?} -> file={:?} option={:?}",
        info.file,
        info.option
    );
    if info.option.eq_ignore_ascii_case("mot") {
        let member = vm.resolve_member("bg.bin", &format!("{}.mot", info.file))?;
        let data = vm.read_archive_member("bg.bin", &member)?;
        let mot = match Mot::parse(&data) {
            Ok(mot) => Arc::new(mot),
            Err(err) => {
                log::warn!("title: {} is not a usable MOT: {err:#}", info.file);
                return None;
            }
        };
        let mut images = Vec::with_capacity(mot.bmps.len());
        for index in 0..mot.bmps.len() {
            let image = mot
                .image_name(index as u16)
                .and_then(|file| vm.resolve_member("bg.bin", &file))
                .and_then(|member| vm.read_archive_member("bg.bin", &member))
                .and_then(|data| Image::from_png(&data).ok())
                .map(Arc::new);
            if image.is_none() {
                log::warn!("title: MOT bitmap {index} is missing from bg.bin");
            }
            images.push(image);
        }
        log::info!(
            "title: {} patterns, {} bitmaps",
            mot.patterns.len(),
            mot.bmps.len()
        );
        return Some(TitleBackground::Mot(MotPlayer::new(mot, images)));
    }
    let member = vm.resolve_member("bg.bin", &format!("{}.png", info.file))?;
    let data = vm.read_archive_member("bg.bin", &member)?;
    let image = Image::from_png(&data).ok()?;
    Some(TitleBackground::Picture(Arc::new(image)))
}

/// The title screen: artwork, fade timeline, menu state.
pub struct TitleScreen {
    assets: TitleAssets,
    /// Time since the title was entered, in milliseconds.
    elapsed_ms: u32,
    enabled: [bool; MENU_MAX],
    hover: Option<usize>,
    pressed: Option<usize>,
    /// Action to run as soon as `take_action` is polled.
    action: Option<TitleAction>,
    /// Entry that started its fade-out, with the time it started.
    pending: Option<(TitleAction, u32)>,
    /// Sounds requested since the host last polled them.
    sounds: Vec<TitleSound>,
    light_x: f32,
    light_pause: u32,
}

impl TitleScreen {
    /// Build the screen; entries the player cannot use yet are disabled like
    /// `update_continue` does (no save file, game not cleared).
    pub fn new(assets: TitleAssets, has_save: bool, cleared: bool) -> Self {
        let mut enabled = [true; MENU_MAX];
        enabled[TitleEntry::Continue as usize] = has_save;
        enabled[TitleEntry::Load as usize] = has_save;
        // `sys/title.c`: EXTRA is disabled until any ending cleared the game
        // (`system->game_clear != 0`).
        enabled[TitleEntry::Extra as usize] = cleared;
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.subsec_nanos())
            .unwrap_or(12_345);
        Self {
            assets,
            elapsed_ms: 0,
            enabled,
            hover: None,
            pressed: None,
            action: None,
            pending: None,
            sounds: Vec::new(),
            // `light_task`: the sweep starts at `rand() % (332 - 290)`.
            light_x: (seed % 42) as f32,
            light_pause: 4000 + (seed / 42) % 2000,
        }
    }

    /// Advance the intro, the backdrop and the shine.
    pub fn tick(&mut self, dt_ms: u32) {
        self.elapsed_ms = self.elapsed_ms.saturating_add(dt_ms);
        if let Some(TitleBackground::Mot(player)) = &mut self.assets.background {
            player.advance(dt_ms);
        }
        if let Some((action, start)) = self.pending {
            if self.elapsed_ms.saturating_sub(start) >= FADE_OUT_MS {
                self.pending = None;
                self.action = Some(action);
            }
        }
    }

    /// Take the action a selection produced, if any.
    pub fn take_action(&mut self) -> Option<TitleAction> {
        self.action.take()
    }

    /// Take the feedback sounds requested since the last call.
    pub fn take_sounds(&mut self) -> Vec<TitleSound> {
        std::mem::take(&mut self.sounds)
    }

    /// Milliseconds the screen has been visible.
    pub fn elapsed_ms(&self) -> u32 {
        self.elapsed_ms
    }

    /// True while the menu rows are still folding in.
    pub fn intro_running(&self) -> bool {
        self.elapsed_ms < INTRO_MS
    }

    /// `title_view_task` skips the intro when the player presses a key.
    pub fn skip_intro(&mut self) {
        if self.elapsed_ms < INTRO_MS {
            self.elapsed_ms = INTRO_MS;
        }
    }

    /// Whether a menu row can be chosen.
    pub fn enabled(&self, index: usize) -> bool {
        self.enabled.get(index).copied().unwrap_or(false)
    }

    /// Vertical scale of the menu rows (`sp_chg_zy`): 0 at 2 s, 1 at 2.5 s.
    fn menu_zoom(&self) -> f32 {
        (self.elapsed_ms.saturating_sub(2000) as f32 / 500.0).min(1.0)
    }

    /// Row under the pointer, front-most last-drawn row first (`sp_hit`).
    pub fn hit(&self, x: f32, y: f32) -> Option<usize> {
        let zoom = self.menu_zoom();
        if zoom <= 0.0 {
            return None;
        }
        for index in (0..MENU_MAX).rev() {
            let width = MENU_WIDTHS[index];
            let left = MENU_CENTER_X - width;
            let top = MENU_TOP_Y + index as f32 * MENU_PITCH - MENU_ANCHOR_Y * zoom;
            if x >= left && x < left + width && y >= top && y < top + MENU_ROW_HEIGHT * zoom {
                return Some(index);
            }
        }
        None
    }

    /// Track the pointer (`EV_CHECK`): only enabled rows take the hover.
    pub fn hover(&mut self, x: f32, y: f32) -> Option<usize> {
        let hit = self.hit(x, y).filter(|index| self.enabled(*index));
        if hit != self.hover {
            if hit.is_some() {
                // `EV_ENTER` plays `tit_cursor`.
                self.sounds.push(TitleSound::Cursor);
            }
            self.hover = hit;
        }
        hit
    }

    /// Left button pressed on a row (`EV_LB_DOWN`).
    pub fn press(&mut self, x: f32, y: f32) {
        if self.pending.is_some() {
            return;
        }
        self.hover(x, y);
        self.pressed = self.hover;
    }

    /// Left button released (`EV_LB_UP`): the click counts when the pointer is
    /// still over the row that was pressed.
    pub fn release(&mut self, x: f32, y: f32) {
        let Some(pressed) = self.pressed.take() else {
            return;
        };
        let hit = self.hit(x, y).filter(|index| self.enabled(*index));
        if hit == Some(pressed) {
            self.select(pressed);
        }
    }

    /// Choose a row, starting the native fade-out for entries that change mode.
    pub fn select(&mut self, index: usize) {
        if !self.enabled(index) || self.pending.is_some() {
            return;
        }
        // `EV_LB_UP` inside the row: the first two entries announce the game,
        // the other screens only click.
        self.sounds.push(if index < 2 {
            TitleSound::Start
        } else {
            TitleSound::Click
        });
        let action = match index {
            value if value == TitleEntry::Continue as usize => TitleAction::Continue,
            value if value == TitleEntry::NewGame as usize => TitleAction::NewGame,
            value if value == TitleEntry::Load as usize => TitleAction::Load,
            value if value == TitleEntry::Config as usize => TitleAction::Config,
            value if value == TitleEntry::Extra as usize => TitleAction::Extra,
            value if value == TitleEntry::WebSite as usize => TitleAction::WebSite,
            _ => TitleAction::Quit,
        };
        match action {
            // `title_task` fills the screen black over 1 s before switching.
            TitleAction::NewGame | TitleAction::Continue | TitleAction::Quit => {
                self.pending = Some((action, self.elapsed_ms));
            }
            _ => self.action = Some(action),
        }
    }

    /// Keyboard: cursor keys move the hover, enter decides. The native title is
    /// mouse-only; this is the host keyboard mapping for desktop and handheld
    /// builds (Enter with no hover starts a new game, which is what a reader
    /// without a pointer expects).
    pub fn key(&mut self, key: KeyCode) {
        use winit::keyboard::KeyCode as WinitKeyCode;
        match key.0 {
            WinitKeyCode::ArrowUp | WinitKeyCode::ArrowLeft => self.move_cursor(-1),
            WinitKeyCode::ArrowDown | WinitKeyCode::ArrowRight => self.move_cursor(1),
            WinitKeyCode::Enter | WinitKeyCode::NumpadEnter | WinitKeyCode::Space => match self.hover
            {
                Some(index) => self.select(index),
                None => self.select(TitleEntry::NewGame as usize),
            },
            _ => {}
        }
    }

    fn move_cursor(&mut self, delta: isize) {
        let count = MENU_MAX as isize;
        let start = match self.hover {
            Some(index) => index as isize,
            None if delta > 0 => -1,
            None => count,
        };
        let mut index = start;
        for _ in 0..count {
            index = (index + delta).rem_euclid(count);
            if self.enabled(index as usize) {
                if self.hover != Some(index as usize) {
                    self.sounds.push(TitleSound::Cursor);
                }
                self.hover = Some(index as usize);
                return;
            }
        }
    }

    /// Hash of everything the compositor draws, so an unchanged title frame can
    /// skip the recompose.
    pub fn hash_state<H: std::hash::Hasher>(&self, hasher: &mut H) {
        use std::hash::Hash;
        self.elapsed_ms.hash(hasher);
        self.hover.hash(hasher);
        self.pressed.hash(hasher);
        self.pending.map(|(_, start)| start).hash(hasher);
        if let Some(TitleBackground::Mot(player)) = &self.assets.background {
            player.now().hash(hasher);
        }
    }

    /// One line of state for diagnostics.
    pub fn describe(&self) -> String {
        let live = match &self.assets.background {
            Some(TitleBackground::Mot(player)) => player.live(),
            _ => 0,
        };
        format!(
            "elapsed={}ms hover={:?} pressed={:?} pending={:?} enabled={:?} sprites={live}",
            self.elapsed_ms, self.hover, self.pressed, self.pending, self.enabled
        )
    }

    /// Draw the whole screen.
    pub fn draw(&self, canvas: &mut Canvas) {
        let tick = self.elapsed_ms;
        // `show_bg_task`: the backdrop zooms from 7/6 to 1 and fades in over
        // 500 ms, both eased with `ease_out_pow`.
        if let Some(background) = &self.assets.background {
            let f = ease_out_pow(ramp(tick, 0, 500));
            let scale = 7.0 / 6.0 + (1.0 - 7.0 / 6.0) * f;
            let level = (255.0 * f) as u8;
            match background {
                TitleBackground::Mot(player) => player.draw_into(
                    canvas,
                    (SCREEN_WIDTH as f32 / 2.0, SCREEN_HEIGHT as f32 / 2.0),
                    scale,
                    level,
                ),
                TitleBackground::Picture(image) => {
                    let width = SCREEN_WIDTH as f32 * scale;
                    let height = SCREEN_HEIGHT as f32 * scale;
                    canvas.draw_image(
                        image,
                        Rect {
                            x: (SCREEN_WIDTH as f32 - width) / 2.0,
                            y: (SCREEN_HEIGHT as f32 - height) / 2.0,
                            width,
                            height,
                        },
                        level,
                    );
                }
            }
        }
        let base = (255.0 * ramp(tick, 1000, 500)) as u8;
        draw_sprite(
            canvas,
            self.assets.logo_shadow.as_ref(),
            LOGO_ORIGIN,
            LOGO_SHADOW_CENTER,
            (255.0 * ramp(tick, 500, 500)) as u8,
        );
        draw_sprite(
            canvas,
            self.assets.logo_base.as_ref(),
            LOGO_ORIGIN,
            LOGO_BASE_CENTER,
            base,
        );
        // The light page is a child of the logo base and was created before the
        // text, so the shine sits under the glyphs (`sp_chg_level` of
        // `sp_logo_light` is `n/2`).
        self.draw_shine(canvas, base / 2);
        draw_sprite(
            canvas,
            self.assets.logo_text.as_ref(),
            LOGO_ORIGIN,
            LOGO_TEXT_CENTER,
            (255.0 * ramp(tick, 1500, 500)) as u8,
        );

        let zoom = self.menu_zoom();
        let alpha = (255.0 * ramp(tick, 2000, 500)) as u8;
        if let Some(sheet) = &self.assets.menu_text {
            for index in 0..MENU_MAX {
                let row = if !self.enabled[index] {
                    0
                } else if self.pressed == Some(index) {
                    3
                } else if self.hover == Some(index) {
                    2
                } else {
                    1
                };
                let width = MENU_WIDTHS[index];
                canvas.draw_image_region(
                    sheet,
                    Rect {
                        x: MENU_LEFTS[index],
                        y: row as f32 * MENU_ROW_HEIGHT,
                        width,
                        height: MENU_ROW_HEIGHT,
                    },
                    Rect {
                        x: MENU_CENTER_X - width,
                        y: MENU_TOP_Y + index as f32 * MENU_PITCH - MENU_ANCHOR_Y * zoom,
                        width,
                        height: MENU_ROW_HEIGHT * zoom,
                    },
                    alpha,
                );
            }
        }
        draw_sprite(
            canvas,
            self.assets.copyright.as_ref(),
            COPYRIGHT_ORIGIN,
            COPYRIGHT_CENTER,
            alpha,
        );

        if let Some((_, start)) = self.pending {
            let fade = ((self.elapsed_ms.saturating_sub(start)) as f32 / FADE_OUT_MS as f32)
                .min(1.0);
            fill_black(canvas, (255.0 * fade) as u8);
        }
    }

    /// `light_task`: compose `logo_mask.png` with `light.png` and add the result
    /// over the logo. The native page is 180x544 with the light texture placed
    /// at `(-x-110, y+68)`, so page pixel `(px, py)` samples it at
    /// `(px + x + 110, py - y - 68)`.
    fn draw_shine(&self, canvas: &mut Canvas, level: u8) {
        if level == 0 {
            return;
        }
        let (Some(mask), Some(light)) = (&self.assets.logo_mask, &self.assets.light) else {
            return;
        };
        let cycle = (SHINE_SWEEP_MS + self.light_pause).max(1);
        let phase = self.elapsed_ms % cycle;
        if phase >= SHINE_SWEEP_MS {
            return;
        }
        let y = 612.0 + (-616.0 - 612.0) * (phase as f32 / SHINE_SWEEP_MS as f32);
        let x = self.light_x;
        let page_x = (LOGO_ORIGIN.0 - LOGO_LIGHT_CENTER.0).round() as i64;
        let page_y = (LOGO_ORIGIN.1 - LOGO_LIGHT_CENTER.1).round() as i64;
        let width = mask.width.min(180);
        let height = mask.height.min(544);
        for py in 0..height {
            let light_y = py as f32 - y - 68.0;
            if light_y < 0.0 || light_y >= light.height as f32 {
                continue;
            }
            let dy = page_y + py as i64;
            if dy < 0 || dy >= canvas.height as i64 {
                continue;
            }
            for px in 0..width {
                let light_x = px as f32 + x + 110.0;
                if light_x < 0.0 || light_x >= light.width as f32 {
                    continue;
                }
                let dx = page_x + px as i64;
                if dx < 0 || dx >= canvas.width as i64 {
                    continue;
                }
                let mask_pixel = mask.pixel(px, py);
                if mask_pixel[0] == 0 && mask_pixel[1] == 0 && mask_pixel[2] == 0 {
                    continue;
                }
                let light_pixel = light.pixel(light_x as u32, light_y as u32);
                // `MUL(255)`: the page pixel is the product of both sheets.
                let target = (dy as usize * canvas.width as usize + dx as usize) * 4;
                for channel in 0..3 {
                    let tint = (mask_pixel[channel] as u32 * light_pixel[channel] as u32) / 255;
                    let add = (tint * level as u32) / 255;
                    let dst = canvas.pixels[target + channel] as u32;
                    canvas.pixels[target + channel] = (dst + add).min(255) as u8;
                }
            }
        }
    }
}

/// Draw a sprite at `origin - center`, its own size.
fn draw_sprite(
    canvas: &mut Canvas,
    image: Option<&Image>,
    origin: (f32, f32),
    center: (f32, f32),
    level: u8,
) {
    let Some(image) = image else {
        return;
    };
    if level == 0 {
        return;
    }
    canvas.draw_image(
        image,
        Rect {
            x: origin.0 - center.0,
            y: origin.1 - center.1,
            width: image.width as f32,
            height: image.height as f32,
        },
        level,
    );
}

/// Fade the surface towards black, the `sp_fill` of the native transition.
fn fill_black(canvas: &mut Canvas, alpha: u8) {
    if alpha == 0 {
        return;
    }
    let inverse = 255 - alpha as u32;
    for pixel in canvas.pixels.chunks_exact_mut(4) {
        for channel in 0..3 {
            pixel[channel] = (pixel[channel] as u32 * inverse / 255) as u8;
        }
        pixel[3] = 255;
    }
}

/// `clamp(t - start, 0, span) / span`.
fn ramp(tick: u32, start: u32, span: u32) -> f32 {
    if tick <= start || span == 0 {
        return 0.0;
    }
    ((tick - start) as f32 / span as f32).min(1.0)
}

/// Fast-start cubic used by the native `ease_out_pow`.
fn ease_out_pow(f: f32) -> f32 {
    // `ease_out_pow` of `misc/game.c`: `1 - pow(1 - p, 2.0f)`.
    let inverse = 1.0 - f.clamp(0.0, 1.0);
    1.0 - inverse * inverse
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(has_save: bool) -> TitleScreen {
        TitleScreen::new(
            TitleAssets {
                logo_shadow: None,
                logo_base: None,
                logo_mask: None,
                logo_text: None,
                menu_text: None,
                copyright: None,
                light: None,
                background: None,
            },
            has_save,
            false,
        )
    }

    fn cleared_screen(has_save: bool) -> TitleScreen {
        TitleScreen::new(
            TitleAssets {
                logo_shadow: None,
                logo_base: None,
                logo_mask: None,
                logo_text: None,
                menu_text: None,
                copyright: None,
                light: None,
                background: None,
            },
            has_save,
            true,
        )
    }

    #[test]
    fn extra_is_enabled_only_after_a_clear() {
        assert!(!screen(true).enabled(TitleEntry::Extra as usize));
        assert!(cleared_screen(true).enabled(TitleEntry::Extra as usize));
        assert!(cleared_screen(false).enabled(TitleEntry::Extra as usize));
    }

    #[test]
    fn without_a_save_continue_and_load_are_disabled() {
        let title = screen(false);
        assert!(!title.enabled(TitleEntry::Continue as usize));
        assert!(!title.enabled(TitleEntry::Load as usize));
        assert!(!title.enabled(TitleEntry::Extra as usize));
        assert!(title.enabled(TitleEntry::NewGame as usize));
        assert!(title.enabled(TitleEntry::Quit as usize));
    }

    #[test]
    fn selecting_a_row_requests_its_sound() {
        let mut title = screen(true);
        title.tick(3000);
        title.press(1150.0, 300.0);
        title.release(1150.0, 300.0);
        assert_eq!(
            title.take_sounds(),
            vec![TitleSound::Cursor, TitleSound::Start]
        );
        assert!(title.take_sounds().is_empty());
    }

    #[test]
    fn rows_are_hit_only_once_they_unfold() {
        let mut title = screen(true);
        // At 1 s the menu has not started to unfold.
        title.tick(1000);
        assert_eq!(title.hit(1150.0, 250.0), None);
        title.tick(2000);
        // NEW GAME is the second row: x 1062..1256, y 246+59-34 .. +58.
        assert_eq!(title.hit(1150.0, 300.0), Some(TitleEntry::NewGame as usize));
        assert_eq!(title.hit(10.0, 300.0), None);
    }

    #[test]
    fn click_on_a_row_starts_the_native_fade_out() {
        let mut title = screen(true);
        title.tick(3000);
        title.press(1150.0, 300.0);
        assert_eq!(title.pressed, Some(TitleEntry::NewGame as usize));
        title.release(1150.0, 300.0);
        assert!(title.pending.is_some());
        assert_eq!(title.take_action(), None, "the action waits for the fade");
        title.tick(FADE_OUT_MS);
        assert_eq!(title.take_action(), Some(TitleAction::NewGame));
    }

    #[test]
    fn disabled_rows_ignore_the_pointer() {
        let mut title = screen(false);
        title.tick(3000);
        title.press(1150.0, 246.0);
        assert_eq!(title.pressed, None);
        title.release(1150.0, 246.0);
        assert_eq!(title.take_action(), None);
    }

    #[test]
    fn keyboard_starts_a_new_game_without_a_pointer() {
        let mut title = screen(true);
        title.tick(3000);
        title.key(KeyCode::from(winit::keyboard::KeyCode::Enter));
        title.tick(FADE_OUT_MS);
        assert_eq!(title.take_action(), Some(TitleAction::NewGame));
    }
}
