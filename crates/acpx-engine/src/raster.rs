//! CPU menu compositor.
//!
//! Everything here is recovered geometry and asset usage from `adv/menu.inc`
//! and `misc/text.c`:
//!
//! * Backdrop: `sys\common\sys_shadow.png` (1280x720, opaque), faded by
//!   `sp_chg_level(bg, n)`.
//! * Frames: `sys\adv\menu_frame.png` (1038x234 = three 78px pattern rows),
//!   where `sp_pat_y(frame, 0, 0|1|2)` selects normal / hover / pressed.
//! * Text: the embedded bitmap font `gfx\font\<face>\<code>.png`
//!   (`load_font_code`), where `face = clamp((size+1)/2, 6, 16) * 2`, the sheet
//!   holds 16x6 glyph cells of `width/16` pixels and each cell is a grayscale
//!   mask that `smooth(..., color_page, ...)` tints with the requested color.
//!   `init_user_font(24, 0xffffffff, 0xff000000, 0)` draws a white glyph with a
//!   black one-pixel edge.
//!
//! The compositor writes RGBA and is backend independent: the window path can
//! feed the buffer to its GPU backend, and `--headless-menu-png` writes it for
//! inspection.

use anyhow::{Context, Result};
use std::collections::HashMap;

use crate::menu::MenuDraw;
pub use crate::menu::Rect;

/// Logical screen size of the ADV view.
pub const SCREEN_WIDTH: u32 = 1280;
pub const SCREEN_HEIGHT: u32 = 720;

/// Texture of the menu backdrop.
pub const SHADOW_ASSET: &str = "sys\\common\\sys_shadow.png";
/// Texture holding the three frame pattern rows.
pub const FRAME_ASSET: &str = "sys\\adv\\menu_frame.png";
/// Height of one frame pattern row.
pub const FRAME_PATTERN_HEIGHT: u32 = 78;

/// Menu text size and colors (`init_user_font(24, 0xffffffff, 0xff000000, 0)`).
pub const TEXT_SIZE: u32 = 24;
pub const TEXT_COLOR: [u8; 4] = [255, 255, 255, 255];
pub const TEXT_EDGE: [u8; 4] = [0, 0, 0, 255];

/// Decoded RGBA image.
#[derive(Debug, Clone)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    /// Row-major RGBA8.
    pub pixels: Vec<u8>,
}

impl Image {
    /// Decode a PNG member of a game archive.
    pub fn from_png(data: &[u8]) -> Result<Self> {
        let image = image::load_from_memory_with_format(data, image::ImageFormat::Png)
            .context("decoding PNG member")?
            .to_rgba8();
        Ok(Self {
            width: image.width(),
            height: image.height(),
            pixels: image.into_raw(),
        })
    }

    /// A transparent image, used by tests.
    pub fn transparent(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            pixels: vec![0; (width * height * 4) as usize],
        }
    }

    /// One RGBA pixel; out-of-range coordinates read as transparent.
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        if x >= self.width || y >= self.height {
            return [0, 0, 0, 0];
        }
        let index = ((y * self.width + x) * 4) as usize;
        [
            self.pixels[index],
            self.pixels[index + 1],
            self.pixels[index + 2],
            self.pixels[index + 3],
        ]
    }
}

/// RGBA drawing surface in logical screen coordinates.
#[derive(Debug, Clone)]
pub struct Canvas {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl Canvas {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            pixels: vec![0; (width * height * 4) as usize],
        }
    }

    /// Fill the whole surface.
    pub fn clear(&mut self, color: [u8; 4]) {
        for chunk in self.pixels.chunks_exact_mut(4) {
            chunk.copy_from_slice(&color);
        }
    }

    /// Source-over blend of one pixel.
    pub fn blend(&mut self, x: i64, y: i64, color: [u8; 4], level: u8) {
        if x < 0 || y < 0 || x >= self.width as i64 || y >= self.height as i64 {
            return;
        }
        let alpha = (color[3] as u32 * level as u32 + 127) / 255;
        if alpha == 0 {
            return;
        }
        let index = ((y as u32 * self.width + x as u32) * 4) as usize;
        let inverse = 255 - alpha;
        for channel in 0..3 {
            let dst = self.pixels[index + channel] as u32;
            let src = color[channel] as u32;
            self.pixels[index + channel] =
                ((src * alpha + dst * inverse + 127) / 255) as u8;
        }
        let dst_a = self.pixels[index + 3] as u32;
        self.pixels[index + 3] = (alpha + (dst_a * inverse + 127) / 255).min(255) as u8;
    }

    /// Blit a whole image onto `dst`, sampling it to the destination size.
    ///
    /// `level` scales every source alpha, which is how `sp_chg_level` fades the
    /// backdrop and the frames in and out.
    pub fn draw_image(&mut self, image: &Image, dst: Rect, level: u8) {
        let src = Rect {
            x: 0.0,
            y: 0.0,
            width: image.width as f32,
            height: image.height as f32,
        };
        self.draw_image_region(image, src, dst, level);
    }

    /// Blit a sub-rectangle of `image` onto `dst`.
    pub fn draw_image_region(&mut self, image: &Image, src: Rect, dst: Rect, level: u8) {
        if level == 0 || dst.width <= 0.0 || dst.height <= 0.0 {
            return;
        }
        let src_x = src.x.max(0.0);
        let src_y = src.y.max(0.0);
        let src_w = src.width.min(image.width as f32 - src_x).max(0.0);
        let src_h = src.height.min(image.height as f32 - src_y).max(0.0);
        if src_w <= 0.0 || src_h <= 0.0 {
            return;
        }
        let dst_w = dst.width as i64;
        let dst_h = dst.height as i64;
        // 1:1 blit: the usual case for scene layers, the text window and the
        // cached message surface. Sampling every pixel with floats costs several
        // times more than copying the row directly.
        if dst.width.fract() == 0.0
            && dst.height.fract() == 0.0
            && src_x.fract() == 0.0
            && src_y.fract() == 0.0
            && dst_w == src_w as i64
            && dst_h == src_h as i64
        {
            self.blit_exact(image, src_x as i64, src_y as i64, dst.x as i64, dst.y as i64, dst_w, dst_h, level);
            return;
        }
        // Sampled scale: the source column of every destination column is
        // identical for all rows, so map the columns once and index both
        // buffers directly instead of calling `pixel`/`blend` per pixel
        // (a zoomed 1280x720 background runs this loop a million times).
        let mut columns = vec![0u32; dst_w as usize];
        for (column, mapped) in columns.iter_mut().enumerate() {
            let sx = (src_x + (column as f32 + 0.5) * src_w / dst_w as f32) as u32;
            *mapped = sx.min(image.width.saturating_sub(1));
        }
        let dst_x = dst.x as i64;
        let dst_y = dst.y as i64;
        let canvas_w = self.width as i64;
        let canvas_h = self.height as i64;
        let x_start = dst_x.max(0);
        let x_end = (dst_x + dst_w).min(canvas_w);
        for row in 0..dst_h {
            let dy = dst_y + row;
            if dy < 0 || dy >= canvas_h {
                continue;
            }
            let sy = (src_y + (row as f32 + 0.5) * src_h / dst_h as f32) as u32;
            let sy = sy.min(image.height.saturating_sub(1));
            let source_row =
                &image.pixels[(sy as usize * image.width as usize) * 4..][..image.width as usize * 4];
            for (column, &sx) in columns.iter().enumerate() {
                let dx = dst_x + column as i64;
                if dx < x_start || dx >= x_end {
                    continue;
                }
                let source = sx as usize * 4;
                let alpha = source_row[source + 3];
                if alpha == 0 {
                    continue;
                }
                let target = (dy as usize * self.width as usize + dx as usize) * 4;
                if alpha == 255 && level == 255 {
                    self.pixels[target..target + 4]
                        .copy_from_slice(&source_row[source..source + 4]);
                    continue;
                }
                let alpha = (alpha as u32 * level as u32 + 127) / 255;
                if alpha == 0 {
                    continue;
                }
                let inverse = 255 - alpha;
                for channel in 0..3 {
                    let dst_c = self.pixels[target + channel] as u32;
                    let src_c = source_row[source + channel] as u32;
                    self.pixels[target + channel] =
                        ((src_c * alpha + dst_c * inverse + 127) / 255) as u8;
                }
                let dst_a = self.pixels[target + 3] as u32;
                self.pixels[target + 3] = (alpha + (dst_a * inverse + 127) / 255).min(255) as u8;
            }
        }
    }

    /// Additive blit of a sub-rectangle (`BLT_ADD`).
    ///
    /// The particles of a `MOT` animation and the logo shine of the title
    /// screen are drawn this way: the source colour is added to the surface,
    /// so transparent source pixels leave the picture untouched.
    pub fn draw_image_region_add(&mut self, image: &Image, src: Rect, dst: Rect, level: u8) {
        if level == 0 || dst.width <= 0.0 || dst.height <= 0.0 {
            return;
        }
        let src_x = src.x.max(0.0);
        let src_y = src.y.max(0.0);
        let src_w = src.width.min(image.width as f32 - src_x).max(0.0);
        let src_h = src.height.min(image.height as f32 - src_y).max(0.0);
        if src_w <= 0.0 || src_h <= 0.0 {
            return;
        }
        let dst_w = dst.width as i64;
        let dst_h = dst.height as i64;
        let dst_x = dst.x as i64;
        let dst_y = dst.y as i64;
        let x_start = dst_x.max(0);
        let x_end = (dst_x + dst_w).min(self.width as i64);
        if x_end <= x_start {
            return;
        }
        let mut columns = vec![0u32; dst_w as usize];
        for (column, mapped) in columns.iter_mut().enumerate() {
            let sx = (src_x + (column as f32 + 0.5) * src_w / dst_w as f32) as u32;
            *mapped = sx.min(image.width.saturating_sub(1));
        }
        for row in 0..dst_h {
            let dy = dst_y + row;
            if dy < 0 || dy >= self.height as i64 {
                continue;
            }
            let sy = (src_y + (row as f32 + 0.5) * src_h / dst_h as f32) as u32;
            let sy = sy.min(image.height.saturating_sub(1));
            let source_row =
                &image.pixels[(sy as usize * image.width as usize) * 4..][..image.width as usize * 4];
            for (column, &sx) in columns.iter().enumerate() {
                let dx = dst_x + column as i64;
                if dx < x_start || dx >= x_end {
                    continue;
                }
                let source = sx as usize * 4;
                let alpha = (source_row[source + 3] as u32 * level as u32 + 127) / 255;
                if alpha == 0 {
                    continue;
                }
                let target = (dy as usize * self.width as usize + dx as usize) * 4;
                for channel in 0..3 {
                    let dst_c = self.pixels[target + channel] as u32;
                    let src_c = source_row[source + channel] as u32;
                    self.pixels[target + channel] = (dst_c + (src_c * alpha + 127) / 255).min(255) as u8;
                }
            }
        }
    }

    /// Rotated blit of a sub-rectangle (sprite rotation, `sp_chg_rot`).
    ///
    /// `dst` is the unrotated box of the sprite; the result turns around its
    /// centre by `angle` radians. `additive` selects the `BLT_ADD`
    /// compositing the `MOT` particles use.
    pub fn draw_image_region_rotated(
        &mut self,
        image: &Image,
        src: Rect,
        dst: Rect,
        angle: f32,
        level: u8,
        additive: bool,
    ) {
        let pivot = (dst.x + dst.width / 2.0, dst.y + dst.height / 2.0);
        self.draw_image_region_rotated_around(image, src, dst, angle, pivot, level, additive);
    }

    /// Rotated blit around an explicit canvas-space pivot. Layered `LSF`
    /// images use this with their common anchor, rather than rotating every
    /// part around its own centre.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_image_region_rotated_around(
        &mut self,
        image: &Image,
        src: Rect,
        dst: Rect,
        angle: f32,
        pivot: (f32, f32),
        level: u8,
        additive: bool,
    ) {
        if level == 0 || dst.width <= 0.0 || dst.height <= 0.0 {
            return;
        }
        let (sin, cos) = angle.sin_cos();
        let rotate = |x: f32, y: f32| {
            let x = x - pivot.0;
            let y = y - pivot.1;
            (
                pivot.0 + x * cos - y * sin,
                pivot.1 + x * sin + y * cos,
            )
        };
        let corners = [
            rotate(dst.x, dst.y),
            rotate(dst.x + dst.width, dst.y),
            rotate(dst.x, dst.y + dst.height),
            rotate(dst.x + dst.width, dst.y + dst.height),
        ];
        let x_start = corners
            .iter()
            .map(|point| point.0)
            .fold(f32::INFINITY, f32::min)
            .floor() as i64;
        let x_end = corners
            .iter()
            .map(|point| point.0)
            .fold(f32::NEG_INFINITY, f32::max)
            .ceil() as i64;
        let y_start = corners
            .iter()
            .map(|point| point.1)
            .fold(f32::INFINITY, f32::min)
            .floor() as i64;
        let y_end = corners
            .iter()
            .map(|point| point.1)
            .fold(f32::NEG_INFINITY, f32::max)
            .ceil() as i64;
        for dy in y_start.max(0)..y_end.min(self.height as i64) {
            for dx in x_start.max(0)..x_end.min(self.width as i64) {
                let rx = dx as f32 + 0.5 - pivot.0;
                let ry = dy as f32 + 0.5 - pivot.1;
                // Inverse rotation back into the unrotated sprite box.
                let u = rx * cos + ry * sin;
                let v = -rx * sin + ry * cos;
                let sx = src.x
                    + ((pivot.0 + u - dst.x) / dst.width * src.width).floor();
                let sy = src.y
                    + ((pivot.1 + v - dst.y) / dst.height * src.height).floor();
                if sx < src.x.max(0.0)
                    || sy < src.y.max(0.0)
                    || sx >= (src.x + src.width).min(image.width as f32)
                    || sy >= (src.y + src.height).min(image.height as f32)
                {
                    continue;
                }
                let source = ((sy as u32 * image.width + sx as u32) * 4) as usize;
                let alpha = (image.pixels[source + 3] as u32 * level as u32 + 127) / 255;
                if alpha == 0 {
                    continue;
                }
                let target = ((dy as u32 * self.width + dx as u32) * 4) as usize;
                if additive {
                    for channel in 0..3 {
                        let dst_c = self.pixels[target + channel] as u32;
                        let src_c = image.pixels[source + channel] as u32;
                        self.pixels[target + channel] =
                            (dst_c + (src_c * alpha + 127) / 255).min(255) as u8;
                    }
                    continue;
                }
                let inverse = 255 - alpha;
                for channel in 0..3 {
                    let dst_c = self.pixels[target + channel] as u32;
                    let src_c = image.pixels[source + channel] as u32;
                    self.pixels[target + channel] =
                        ((src_c * alpha + dst_c * inverse + 127) / 255) as u8;
                }
                let dst_a = self.pixels[target + 3] as u32;
                self.pixels[target + 3] = (alpha + (dst_a * inverse + 127) / 255).min(255) as u8;
            }
        }
    }

    /// Copy a source rectangle at its own size, blending only where the source
    /// or the fade level needs it.
    #[allow(clippy::too_many_arguments)]
    fn blit_exact(
        &mut self,
        image: &Image,
        src_x: i64,
        src_y: i64,
        dst_x: i64,
        dst_y: i64,
        width: i64,
        height: i64,
        level: u8,
    ) {
        let x_start = dst_x.max(0);
        let x_end = (dst_x + width).min(self.width as i64);
        if x_end <= x_start {
            return;
        }
        let skip = (x_start - dst_x) as usize;
        let count = (x_end - x_start) as usize;
        for row in 0..height {
            let y = dst_y + row;
            if y < 0 || y >= self.height as i64 {
                continue;
            }
            let source_row = ((src_y + row) as u32 * image.width) as usize;
            let mut source = (source_row + src_x as usize + skip) * 4;
            let mut target = ((y as u32 * self.width) as usize + x_start as usize) * 4;
            for _ in 0..count {
                let alpha = image.pixels[source + 3];
                if alpha != 0 {
                    if alpha == 255 && level == 255 {
                        self.pixels[target..target + 4]
                            .copy_from_slice(&image.pixels[source..source + 4]);
                    } else {
                        let alpha = (alpha as u32 * level as u32 + 127) / 255;
                        if alpha != 0 {
                            let inverse = 255 - alpha;
                            for channel in 0..3 {
                                let dst = self.pixels[target + channel] as u32;
                                let src = image.pixels[source + channel] as u32;
                                self.pixels[target + channel] =
                                    ((src * alpha + dst * inverse + 127) / 255) as u8;
                            }
                            let dst_alpha = self.pixels[target + 3] as u32;
                            self.pixels[target + 3] =
                                (alpha + (dst_alpha * inverse + 127) / 255).min(255) as u8;
                        }
                    }
                }
                source += 4;
                target += 4;
            }
        }
    }

    /// Blit a grayscale mask tinted with `color`.
    ///
    /// `smooth(dest, &rc0, mask, &rc1, -1)` uses the mask luminance as coverage;
    /// a fully black mask pixel is transparent.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_mask(
        &mut self,
        mask: &Image,
        src: Rect,
        dst_x: i64,
        dst_y: i64,
        dst_w: u32,
        dst_h: u32,
        color: [u8; 4],
        level: u8,
    ) {
        if dst_w == 0 || dst_h == 0 || level == 0 || color[3] == 0 {
            return;
        }
        let src_x = src.x.max(0.0);
        let src_y = src.y.max(0.0);
        let src_w = src.width.min(mask.width as f32 - src_x).max(0.0);
        let src_h = src.height.min(mask.height as f32 - src_y).max(0.0);
        if src_w <= 0.0 || src_h <= 0.0 {
            return;
        }
        for row in 0..dst_h as i64 {
            let sy = (src_y + (row as f32 + 0.5) * src_h / dst_h as f32) as u32;
            let sy = sy.min(mask.height.saturating_sub(1));
            for column in 0..dst_w as i64 {
                let sx = (src_x + (column as f32 + 0.5) * src_w / dst_w as f32) as u32;
                let sx = sx.min(mask.width.saturating_sub(1));
                let [r, g, b, a] = mask.pixel(sx, sy);
                // The sheets are grayscale masks; luminance carries coverage.
                let coverage = ((r as u32 * 30 + g as u32 * 59 + b as u32 * 11) / 100)
                    .min(a as u32);
                if coverage == 0 {
                    continue;
                }
                let alpha_level = ((coverage * level as u32) / 255) as u8;
                self.blend(
                    dst_x + column,
                    dst_y + row,
                    [color[0], color[1], color[2], color[3]],
                    alpha_level,
                );
            }
        }
    }

    /// Turn the surface into an [`Image`] (used for cached text layers).
    pub fn into_image(self) -> Image {
        Image {
            width: self.width,
            height: self.height,
            pixels: self.pixels,
        }
    }

    /// Encode the surface as PNG.
    pub fn to_png(&self) -> Result<Vec<u8>> {
        let buffer = image::RgbaImage::from_raw(self.width, self.height, self.pixels.clone())
            .ok_or_else(|| anyhow::anyhow!("canvas buffer size does not match its extent"))?;
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(buffer)
            .write_to(&mut out, image::ImageFormat::Png)
            .context("encoding menu PNG")?;
        Ok(out.into_inner())
    }
}

/// One glyph cell of the embedded bitmap font.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GlyphCell {
    /// Sheet index (`font\<face>\<row>.png`).
    pub row: u8,
    /// Cell index inside the sheet (16 columns, 6 rows).
    pub cell: u8,
    /// Half-width glyph (ASCII and half-width kana).
    pub half_width: bool,
}

/// Draw bitmap-font text onto an [`Image`], the surface type `MOT` pages use
/// (`P_TEXT` of `misc/anime.c`).
#[allow(clippy::too_many_arguments)]
pub fn draw_text_on_image<F>(
    glyphs: &mut GlyphLibrary,
    image: &mut Image,
    x: i64,
    y: i64,
    size: u32,
    text: &str,
    color: [u8; 4],
    level: u8,
    load: &mut F,
) where
    F: FnMut(u8, u8) -> Option<Vec<u8>>,
{
    let mut canvas = Canvas {
        width: image.width,
        height: image.height,
        pixels: std::mem::take(&mut image.pixels),
    };
    glyphs.draw_text(&mut canvas, x, y, size, text, color, None, level, load);
    image.pixels = canvas.pixels;
}

/// Bitmap-font folder for a text size (`get_emb_font_id`).
pub fn font_face(size: u32) -> u8 {
    let id = (((size + 1) / 2).clamp(6, 16)) * 2;
    id as u8
}

/// Shift-JIS to JIS row conversion (`sjis_to_jis` of `lib/string.c`).
fn sjis_to_jis(first: u8, second: u8) -> (u8, u8) {
    let mut c1 = first;
    let mut c2 = second;
    if c1 >= 0xe0 {
        c1 = c1.wrapping_sub(0x40);
    }
    if c2 >= 0x80 {
        c2 = c2.wrapping_sub(1);
    }
    if c2 >= 0x9e {
        (c1.wrapping_sub(0x70).wrapping_mul(2), c2 - 0x7d)
    } else {
        ((c1.wrapping_sub(0x70).wrapping_mul(2)).wrapping_sub(1), c2 - 0x1f)
    }
}

/// Glyph cell of `ch` in the embedded bitmap font (`put_char` of `text.c`).
pub fn glyph_cell(ch: char) -> Option<GlyphCell> {
    let mut buffer = [0u8; 4];
    let utf8 = ch.encode_utf8(&mut buffer);
    let (encoded, _, had_errors) = encoding_rs::SHIFT_JIS.encode(utf8);
    if had_errors || encoded.is_empty() {
        return None;
    }
    let bytes = encoded.as_ref();
    if bytes.len() >= 2 {
        // Double-byte character: index by JIS row and cell, both from 0x21.
        let (row, cell) = sjis_to_jis(bytes[0], bytes[1]);
        if row < 0x21 || cell < 0x21 {
            return None;
        }
        let row = row - 0x21;
        let cell = cell - 0x21;
        if row >= 94 || cell >= 94 {
            return None;
        }
        return Some(GlyphCell {
            row,
            cell,
            half_width: false,
        });
    }
    match bytes[0] {
        0x21..=0x7e => Some(GlyphCell {
            row: 94,
            cell: bytes[0] - 0x21,
            half_width: true,
        }),
        0xa1..=0xdf => Some(GlyphCell {
            row: 95,
            cell: bytes[0] - 0xa1,
            half_width: true,
        }),
        _ => None,
    }
}

/// Advance width of a glyph at `size`.
pub fn glyph_advance(ch: char, size: u32) -> u32 {
    match glyph_cell(ch) {
        Some(cell) if cell.half_width => (size + 1) / 2,
        Some(_) => size,
        None => (size + 1) / 2,
    }
}

/// Lazily loaded bitmap-font sheets.
#[derive(Debug, Default)]
pub struct GlyphLibrary {
    sheets: HashMap<(u8, u8), Option<Image>>,
}

impl GlyphLibrary {
    pub fn new() -> Self {
        Self::default()
    }

    /// Load sheet `face`/`row`, caching failures too.
    fn sheet<F>(&mut self, face: u8, row: u8, load: &mut F) -> Option<&Image>
    where
        F: FnMut(u8, u8) -> Option<Vec<u8>>,
    {
        let entry = self.sheets.entry((face, row)).or_insert_with(|| {
            let result = load(face, row).and_then(|data| Image::from_png(&data).ok());
            if result.is_none() {
                log::warn!("glyph sheet missing: face={face} row={row}");
            }
            result
        });
        entry.as_ref()
    }

    /// Width the text occupies at `size`.
    pub fn measure(&self, text: &str, size: u32) -> u32 {
        text.chars().map(|ch| glyph_advance(ch, size)).sum()
    }

    /// Draw `text` with its top-left corner at `(x, y)`.
    ///
    /// `width_scale` is the cell size the sheet was rendered at (`width / 16`),
    /// which equals the text size for every shipped size.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_text<F>(
        &mut self,
        canvas: &mut Canvas,
        x: i64,
        y: i64,
        size: u32,
        text: &str,
        color: [u8; 4],
        edge: Option<[u8; 4]>,
        level: u8,
        load: &mut F,
    ) where
        F: FnMut(u8, u8) -> Option<Vec<u8>>,
    {
        if level == 0 {
            return;
        }
        let face = font_face(size);
        let mut pen_x = x;
        for ch in text.chars() {
            let advance = glyph_advance(ch, size);
            let Some(cell) = glyph_cell(ch) else {
                pen_x += advance as i64;
                continue;
            };
            let Some(sheet) = self.sheet(face, cell.row, load) else {
                pen_x += advance as i64;
                continue;
            };
            let cell_size = sheet.width / 16;
            if cell_size == 0 {
                pen_x += advance as i64;
                continue;
            }
            let columns = 16;
            let src = Rect {
                x: ((cell.cell as u32 % columns) * cell_size) as f32,
                y: ((cell.cell as u32 / columns) * cell_size) as f32,
                width: cell_size as f32,
                height: cell_size as f32,
            };
            let draw_w = advance;
            let draw_h = size;
            if let Some(edge_color) = edge {
                // `mes->edge`: the mask is copied around the glyph before the
                // glyph itself is drawn, which yields the one-pixel outline.
                for (dx, dy) in [
                    (-1i64, 0i64),
                    (1, 0),
                    (0, -1),
                    (0, 1),
                    (-1, -1),
                    (1, -1),
                    (-1, 1),
                    (1, 1),
                ] {
                    canvas.draw_mask(
                        sheet,
                        src,
                        pen_x + dx,
                        y + dy,
                        draw_w,
                        draw_h,
                        edge_color,
                        level,
                    );
                }
            }
            canvas.draw_mask(sheet, src, pen_x, y, draw_w, draw_h, color, level);
            pen_x += advance as i64;
        }
    }
}

/// The two sprite sheets the menu needs.
#[derive(Debug, Default, Clone)]
pub struct MenuAssets {
    pub shadow: Option<Image>,
    pub frame: Option<Image>,
}

/// Pattern row of a frame (`sp_pat_y`): 2 pressed, 1 hover, 0 normal.
pub fn frame_pattern(hovered: bool, pressed: bool) -> u32 {
    if pressed {
        2
    } else if hovered {
        1
    } else {
        0
    }
}

/// Compose the menu onto a transparent 1280x720 surface.
///
/// Without the sprite sheets the frames are still outlined with a flat
/// rectangle so a diagnostic image shows where each entry sits.
pub fn render_menu<F>(
    draw: &MenuDraw,
    assets: &MenuAssets,
    glyphs: &mut GlyphLibrary,
    load: &mut F,
) -> Canvas
where
    F: FnMut(u8, u8) -> Option<Vec<u8>>,
{
    let mut canvas = Canvas::new(SCREEN_WIDTH, SCREEN_HEIGHT);
    canvas.clear([0, 0, 0, 255]);
    composite_menu(&mut canvas, draw, assets, glyphs, load);
    canvas
}

/// Composite the menu over an existing surface.
///
/// The window host uses this to draw the menu on top of whatever the scene
/// compositor produced, and `render_menu` uses it for the diagnostic dump.
pub fn composite_menu<F>(
    canvas: &mut Canvas,
    draw: &MenuDraw,
    assets: &MenuAssets,
    glyphs: &mut GlyphLibrary,
    load: &mut F,
) where
    F: FnMut(u8, u8) -> Option<Vec<u8>>,
{
    if let Some(shadow) = &assets.shadow {
        canvas.draw_image(
            shadow,
            Rect {
                x: 0.0,
                y: 0.0,
                width: SCREEN_WIDTH as f32,
                height: SCREEN_HEIGHT as f32,
            },
            draw.shadow_alpha,
        );
    }

    for entry in &draw.frames {
        if entry.alpha == 0 {
            continue;
        }
        match &assets.frame {
            Some(frame) => {
                let pattern = frame_pattern(entry.hovered, entry.pressed);
                let src = Rect {
                    x: 0.0,
                    y: (pattern * FRAME_PATTERN_HEIGHT) as f32,
                    width: entry.rect.width,
                    height: FRAME_PATTERN_HEIGHT as f32,
                };
                canvas.draw_image_region(frame, src, entry.rect, entry.alpha);
            }
            None => {
                // Fallback outline: one white border pixel per frame.
                let rect = entry.rect;
                let color = [255, 255, 255, 255];
                for x in 0..rect.width as i64 {
                    canvas.blend(rect.x as i64 + x, rect.y as i64, color, entry.alpha);
                    canvas.blend(
                        rect.x as i64 + x,
                        (rect.y + rect.height) as i64 - 1,
                        color,
                        entry.alpha,
                    );
                }
                for y in 0..rect.height as i64 {
                    canvas.blend(rect.x as i64, rect.y as i64 + y, color, entry.alpha);
                    canvas.blend(
                        (rect.x + rect.width) as i64 - 1,
                        rect.y as i64 + y,
                        color,
                        entry.alpha,
                    );
                }
            }
        }

        // Text is centred on the frame: the child sprite's hot spot is the
        // centre of its own bitmap, anchored at the frame centre.
        let width = glyphs.measure(&entry.text, TEXT_SIZE) as i64;
        let text_x = (entry.rect.x + entry.rect.width / 2.0) as i64 - width / 2;
        let text_y = (entry.rect.y + entry.rect.height / 2.0) as i64 - (TEXT_SIZE as i64) / 2;
        glyphs.draw_text(
            canvas,
            text_x,
            text_y,
            TEXT_SIZE,
            &entry.text,
            [TEXT_COLOR[0], TEXT_COLOR[1], TEXT_COLOR[2], entry.text_alpha],
            Some(TEXT_EDGE),
            entry.text_alpha,
            load,
        );
    }
}

/// Layer post effects of `save_temp->cg.layer[i].filter` (`global.h`).
///
/// `filter_image` of `adv/view.inc` applies them to the image pixels before
/// the layer is drawn; the low 24 bits are the colour the effect uses.
pub const FLT_MONOTONE: i32 = 0x0100_0000;
pub const FLT_NEGA: i32 = 0x0200_0000;
pub const FLT_SHADE: i32 = 0x0400_0000;
pub const FLT_MULTIPLY: i32 = 0x0800_0000;
pub const FLT_OVERLAY: i32 = 0x1000_0000;
pub const FLT_BLEND_D2: i32 = 0x2000_0000;
pub const FLT_BLEND_D4: i32 = 0x4000_0000;
pub const FLT_BLEND_D8: i32 = i32::MIN;

/// Apply a layer filter to every pixel of `image`.
///
/// Mirrors `filter_image` of `adv/view.inc`: a monotone pass, then the
/// negate / multiply / overlay passes over a version of the image where the
/// whole canvas is filled with the filter colour, then the partial blends
/// back towards the original pixels. The alpha channel is untouched, so the
/// effect layer keeps its soft edges.
///
/// The blur of `FLT_SHADE` needs the engine's `blur` kernel and is not
/// modelled; that bit is dropped and the caller renders the plain image.
pub fn filter_image(image: &Image, mode: i32) -> Option<Image> {
    if mode == 0 {
        return None;
    }
    let color = mode & 0x00ff_ffff;
    let fill = [
        ((color >> 16) & 0xff) as u32,
        ((color >> 8) & 0xff) as u32,
        (color & 0xff) as u32,
    ];
    let mut out = image.clone();
    if mode & FLT_MONOTONE != 0 {
        for pixel in out.pixels.chunks_exact_mut(4) {
            let luma = (pixel[0] as u32 * 77 + pixel[1] as u32 * 150 + pixel[2] as u32 * 29) >> 8;
            for channel in 0..3 {
                pixel[channel] = (luma * fill[channel] / 255) as u8;
            }
        }
    }
    if mode & FLT_NEGA != 0 {
        for pixel in out.pixels.chunks_exact_mut(4) {
            for channel in 0..3 {
                pixel[channel] = 255 - pixel[channel];
            }
        }
    }
    if mode & FLT_MULTIPLY != 0 {
        for pixel in out.pixels.chunks_exact_mut(4) {
            for channel in 0..3 {
                pixel[channel] = (pixel[channel] as u32 * fill[channel] / 255) as u8;
            }
        }
    }
    if mode & FLT_OVERLAY != 0 {
        for pixel in out.pixels.chunks_exact_mut(4) {
            for channel in 0..3 {
                let src = pixel[channel] as u32;
                let dst = fill[channel];
                pixel[channel] = if src < 128 {
                    (2 * src * dst / 255) as u8
                } else {
                    (255 - 2 * (255 - src) * (255 - dst) / 255) as u8
                };
            }
        }
    }
    if mode & (FLT_BLEND_D2 | FLT_BLEND_D4 | FLT_BLEND_D8) != 0 {
        let mut level = 255u32;
        if mode & FLT_BLEND_D2 != 0 {
            level -= 128;
        }
        if mode & FLT_BLEND_D4 != 0 {
            level -= 64;
        }
        if mode & FLT_BLEND_D8 != 0 {
            level -= 32;
        }
        for (pixel, original) in out
            .pixels
            .chunks_exact_mut(4)
            .zip(image.pixels.chunks_exact(4))
        {
            for channel in 0..3 {
                let filtered = pixel[channel] as u32;
                let original = original[channel] as u32;
                pixel[channel] = ((filtered * level + original * (255 - level)) / 255) as u8;
            }
        }
    }
    Some(out)
}

/// Texture of the full-screen ADV shading (`proc_frame` 0).
pub const TEXT_FRAME_BACKDROP_ASSET: &str = "sys\\adv\\text_frame00.png";
/// Texture of the text window panel (`proc_frame` 1).
pub const TEXT_FRAME_PANEL_ASSET: &str = "sys\\adv\\text_frame01.png";
/// Hot spot of the panel texture (`sp_chg_center(sp_adv_text_frame, 690, 228)`).
pub const TEXT_FRAME_PANEL_ANCHOR: (f32, f32) = (690.0, 228.0);

/// ADV text size (`init_user_font(24, ...)` in `print_text`).
pub const ADV_TEXT_SIZE: u32 = 24;
/// Body text color (`text_color[0] = 0xffffffff`).
pub const ADV_TEXT_COLOR: [u8; 4] = [255, 255, 255, 255];
/// Edge and drop shadow color (`edge_color[0]` / `drop_color[0]`, `0x7f000000`).
pub const ADV_EDGE_COLOR: [u8; 4] = [0, 0, 0, 127];
/// Distance of the drop shadow (`mess.drop_x = mess.drop_y = 2`).
pub const ADV_DROP_OFFSET: i64 = 2;
/// Pitch of one text line (`newline_message`: `afont_y += 24 + 12`).
pub const ADV_LINE_HEIGHT: i64 = 36;
/// Ruby reserve above a line (`mess.ruby_space` of `print_text`).
///
/// `process_char` places a glyph at
/// `margin_top + y + ruby_h + font_h - font_size`, and `hyphenation_text`
/// always starts `ruby_h` at this value, so every line sits this far below
/// the top of its text area.
pub const ADV_RUBY_SPACE: i64 = 12;
/// Left inset of a message that does not start with a bracket
/// (`afont_x = 24` in `print_message`).
pub const ADV_INDENT: i64 = 24;
/// Top-left corner of the speaker label (`sp_adv_name_text`).
pub const ADV_NAME_ORIGIN: (i64, i64) = (282, 547);
/// Top-left corner of the speaker label shadow (`sp_adv_name_drop`).
pub const ADV_NAME_DROP_ORIGIN: (i64, i64) = (284, 549);

/// Text area of a text frame (`afont_area` of `update_frame`):
/// `rc_box(&afont_area, 273, 64, 24*34, 592)` for frame 0 and
/// `rc_box(&afont_area, 283, 573, 24*34, 108)` for frame 1.
pub fn adv_text_area(frame: u32) -> Rect {
    match frame {
        0 => Rect {
            x: 273.0,
            y: 64.0,
            width: 24.0 * 34.0,
            height: 592.0,
        },
        _ => Rect {
            x: 283.0,
            y: 573.0,
            width: 24.0 * 34.0,
            height: 108.0,
        },
    }
}

/// Visible characters of a message with its inline markup removed.
///
/// `<r>` is a line break (`newline_message`), `<ruby text='...'>base</ruby>`
/// keeps its base text, and any other tag is dropped.
pub fn strip_adv_markup(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('<') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        let Some(end) = after.find('>') else {
            out.push_str(&rest[at..]);
            return out;
        };
        let tag = after[..end].trim();
        if tag.eq_ignore_ascii_case("r") || tag.eq_ignore_ascii_case("br") {
            out.push('\n');
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// Characters a message may open with to suppress the left inset
/// (`check_bracket` of the native text code).
pub fn is_opening_bracket(ch: char) -> bool {
    matches!(
        ch,
        '「' | '『'
            | '（'
            | '('
            | '［'
            | '['
            | '｛'
            | '{'
            | '〈'
            | '《'
            | '【'
            | '〖'
            | '〘'
            | '〚'
            | '“'
            | '‘'
    )
}

/// Wrap a message into lines that fit `width`, returning the left inset of the
/// first line along with the lines themselves.
///
/// The native kinsoku and "…" truncation rules are not modelled; a line simply
/// breaks at the last character that fits.
pub fn adv_text_lines(body: &str, width: u32) -> (i64, Vec<String>) {
    let plain = strip_adv_markup(body);
    let indent = match plain.chars().next() {
        Some(ch) if is_opening_bracket(ch) => 0,
        _ => ADV_INDENT,
    };
    let mut lines: Vec<String> = Vec::new();
    let mut line = String::new();
    let mut used = 0u32;
    let mut limit = width.saturating_sub(indent as u32);
    for ch in plain.chars() {
        if ch == '\n' {
            lines.push(std::mem::take(&mut line));
            used = 0;
            limit = width;
            continue;
        }
        let advance = glyph_advance(ch, ADV_TEXT_SIZE);
        if used + advance > limit && !line.is_empty() {
            lines.push(std::mem::take(&mut line));
            used = 0;
            limit = width;
        }
        line.push(ch);
        used += advance;
    }
    if !line.is_empty() || lines.is_empty() {
        lines.push(line);
    }
    (indent, lines)
}

/// Gap between the last glyph and the click-wait cursor
/// (`click_cursor_x = afont[i].x + rc_width(...) + 22`).
pub const ADV_CURSOR_RIGHT: i64 = 22;
/// Distance from the glyph line to the cursor's anchor: half a glyph, so the
/// cursor sits beside the last character.
///
/// `print_message` computes `click_cursor_y = afont[i].y - 12 - 106` in a
/// commented-out block, with the fixed `(1130, 666)` pair active instead. The
/// `106` is the hot spot of the native cursor sprite, whose art sits at the
/// centre of its 68x68 sheet (`cx = cy = 34` in `mot\adv_keywait.mot`), so the
/// port anchors the animation on the middle of the glyph line instead.
pub const ADV_CURSOR_MID: i64 = ADV_TEXT_SIZE as i64 / 2;
/// A cursor this close to the right edge of the text area wraps
/// (`click_cursor_x >= afont_area.right - 44`).
pub const ADV_CURSOR_WRAP: i64 = 44;

/// Screen position and advance width of the last glyph of a parked message
/// (`afont[afont_count - 1]` of `print_message`).
///
/// `offset` is the message offset (`tinfo->dx` / `tinfo->dy`). A message that
/// ends with a line break has no glyph on that last line, so the last
/// non-empty line wins.
pub fn adv_last_glyph(frame: u32, body: &str, offset: (i32, i32)) -> Option<(f32, f32, f32)> {
    let area = adv_text_area(frame);
    let (indent, lines) = adv_text_lines(body, area.width as u32);
    let index = lines.iter().rposition(|line| !line.is_empty())?;
    let line = &lines[index];
    let x = area.x as i64 + if index == 0 { indent } else { 0 } + offset.0 as i64;
    let y = area.y as i64
        + ADV_RUBY_SPACE
        + offset.1 as i64
        + index as i64 * ADV_LINE_HEIGHT;
    let mut cursor = x;
    let mut left = x;
    let mut width = 0u32;
    for ch in line.chars() {
        left = cursor;
        width = glyph_advance(ch, ADV_TEXT_SIZE);
        cursor = left + width as i64;
    }
    Some((left as f32, y as f32, width as f32))
}

/// Anchor of the click-wait cursor (`click_cursor_on(click_cursor_x,
/// click_cursor_y)` of `print_message`): right of the last glyph, wrapped to
/// the next line when it would leave the text area.
pub fn adv_click_cursor_point(frame: u32, body: &str, offset: (i32, i32)) -> Option<(f32, f32)> {
    let area = adv_text_area(frame);
    let (glyph_x, glyph_y, width) = adv_last_glyph(frame, body, offset)?;
    let mut x = glyph_x as i64 + width as i64 + ADV_CURSOR_RIGHT;
    let mut y = glyph_y as i64 + ADV_CURSOR_MID;
    if x >= area.x as i64 + area.width as i64 - ADV_CURSOR_WRAP {
        x = area.x as i64 + ADV_CURSOR_RIGHT;
        y += ADV_LINE_HEIGHT;
    }
    Some((x as f32, y as f32))
}

/// Render one message into a surface the size of its text area.
///
/// The caller blits the result at [`adv_text_area`]. Drawing a glyph with its
/// edge costs nine mask passes, so the engine caches this surface per message.
pub fn render_adv_text<F>(
    frame: u32,
    body: &str,
    offset: (i32, i32),
    glyphs: &mut GlyphLibrary,
    load: &mut F,
) -> Canvas
where
    F: FnMut(u8, u8) -> Option<Vec<u8>>,
{
    let area = adv_text_area(frame);
    let mut canvas = Canvas::new(area.width as u32, area.height as u32);
    let (indent, lines) = adv_text_lines(body, area.width as u32);
    for (index, line) in lines.iter().enumerate() {
        let x = if index == 0 { indent } else { 0 } + offset.0 as i64;
        // The page limit is the line offset without the ruby reserve
        // (`mes->y >= mes->height` in `process_text`).
        let layout_y = index as i64 * ADV_LINE_HEIGHT;
        if layout_y >= canvas.height as i64 {
            break;
        }
        let y = ADV_RUBY_SPACE + offset.1 as i64 + layout_y;
        glyphs.draw_text(
            &mut canvas,
            x + ADV_DROP_OFFSET,
            y + ADV_DROP_OFFSET,
            ADV_TEXT_SIZE,
            line,
            ADV_EDGE_COLOR,
            None,
            255,
            load,
        );
        glyphs.draw_text(
            &mut canvas,
            x,
            y,
            ADV_TEXT_SIZE,
            line,
            ADV_TEXT_COLOR,
            Some(ADV_EDGE_COLOR),
            255,
            load,
        );
    }
    canvas
}

/// Draw the speaker label of the parked message (`update_name`).
pub fn draw_adv_name<F>(
    canvas: &mut Canvas,
    name: &str,
    color: [u8; 3],
    glyphs: &mut GlyphLibrary,
    load: &mut F,
) where
    F: FnMut(u8, u8) -> Option<Vec<u8>>,
{
    glyphs.draw_text(
        canvas,
        ADV_NAME_DROP_ORIGIN.0,
        ADV_NAME_DROP_ORIGIN.1 + ADV_RUBY_SPACE,
        ADV_TEXT_SIZE,
        name,
        ADV_EDGE_COLOR,
        None,
        255,
        load,
    );
    glyphs.draw_text(
        canvas,
        ADV_NAME_ORIGIN.0,
        ADV_NAME_ORIGIN.1 + ADV_RUBY_SPACE,
        ADV_TEXT_SIZE,
        name,
        [color[0], color[1], color[2], 255],
        Some(ADV_EDGE_COLOR),
        255,
        load,
    );
}

/// One decoded PNG of a layered image.
#[derive(Debug, Clone)]
pub struct SpritePart {
    pub image: Image,
    /// Placement inside the sprite canvas.
    pub x: i32,
    pub y: i32,
    /// Variant slot and variant number (`LSF` part table).
    pub group: u8,
    pub state: u8,
    /// Per-part alpha.
    pub alpha: u8,
}

/// A layered image (`LSF`): a canvas of parts, one variant per group drawn.
#[derive(Debug, Clone, Default)]
pub struct Sprite {
    pub width: u32,
    pub height: u32,
    /// Point of the canvas that sits on the layer position (the `LSF` anchor).
    /// A background has its centre there, a standing image its base.
    pub anchor_x: i32,
    pub anchor_y: i32,
    pub parts: Vec<SpritePart>,
}

/// Where and how a layer shows its sprite (`LAYOBJ`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpritePlacement {
    /// Screen position of the sprite hot spot (`CV_X` / `CV_Y`).
    pub x: i32,
    pub y: i32,
    /// Zoom in percent (`CV_ZX` / `CV_ZY`).
    pub zoom_x: i32,
    pub zoom_y: i32,
    /// Clockwise rotation in degrees around the layer anchor (`CV_ROT`).
    pub rotation: i32,
    /// Layer alpha in percent (`CV_ALPHA`).
    pub alpha: i32,
}

impl Default for SpritePlacement {
    fn default() -> Self {
        Self {
            x: 0,
            y: 0,
            zoom_x: 100,
            zoom_y: 100,
            rotation: 0,
            alpha: 100,
        }
    }
}

impl Sprite {
    /// Draw the selected parts of the sprite.
    ///
    /// `states` is the selected variant per part group (`save_temp->lsf_stat`).
    /// A group whose selected state names no part falls back to its first
    /// variant, which is what a freshly loaded image shows.
    pub fn draw(&self, canvas: &mut Canvas, placement: SpritePlacement, states: &[u8; 256]) {
        if placement.alpha <= 0 {
            return;
        }
        let mut lowest = [255u8; 256];
        let mut present = [false; 256];
        for part in &self.parts {
            lowest[part.group as usize] = lowest[part.group as usize].min(part.state);
            present[part.group as usize] = true;
        }
        let mut selected = lowest;
        for part in &self.parts {
            let group = part.group as usize;
            if part.state == states[group] {
                selected[group] = states[group];
            }
        }

        let zoom_x = placement.zoom_x.max(0) as f32 / 100.0;
        let zoom_y = placement.zoom_y.max(0) as f32 / 100.0;
        if zoom_x <= 0.0 || zoom_y <= 0.0 {
            return;
        }
        // The `LSF` anchor is the point of the canvas that sits on the layer
        // position, so a background (anchor at its canvas centre) is centred on
        // the layer position and a standing image is anchored at its base.
        let left = placement.x as f32 - self.anchor_x as f32 * zoom_x;
        let top = placement.y as f32 - self.anchor_y as f32 * zoom_y;
        let layer_level = ((placement.alpha.clamp(0, 100) as u32 * 255 + 50) / 100) as u32;
        for part in &self.parts {
            if !present[part.group as usize] || part.state != selected[part.group as usize] {
                continue;
            }
            let level = (layer_level * part.alpha as u32 / 255) as u8;
            if level == 0 {
                continue;
            }
            let rect = Rect {
                x: left + part.x as f32 * zoom_x,
                y: top + part.y as f32 * zoom_y,
                width: part.image.width as f32 * zoom_x,
                height: part.image.height as f32 * zoom_y,
            };
            if placement.rotation.rem_euclid(360) == 0 {
                canvas.draw_image(&part.image, rect, level);
            } else {
                let src = Rect {
                    x: 0.0,
                    y: 0.0,
                    width: part.image.width as f32,
                    height: part.image.height as f32,
                };
                canvas.draw_image_region_rotated_around(
                    &part.image,
                    src,
                    rect,
                    (placement.rotation as f32).to_radians(),
                    (placement.x as f32, placement.y as f32),
                    level,
                    false,
                );
            }
        }
    }
}

/// Draw the ADV text window.
///
/// `proc_frame` selects the texture: 0 is the full-screen shading
/// (`text_frame00.png`, 1280x720 at 0,0) and 1 the panel
/// (`text_frame01.png`, 1380x278, centred horizontally and flush with the
/// bottom edge, its top 50 pixels hanging off each side).
pub fn composite_text_frame(
    canvas: &mut Canvas,
    frame: u32,
    backdrop: Option<&Image>,
    panel: Option<&Image>,
    level: u8,
) {
    // Frame 0 is the full-screen shading at the screen origin; frame 1 is the
    // bottom panel whose hot spot is (690, 228) at position (640, 720), so its
    // top-left corner is (-50, 492) and the bottom 50 pixels hang off screen.
    let (image, x, y) = match frame {
        0 => match backdrop {
            Some(image) => (image, 0.0, 0.0),
            None => return,
        },
        _ => match panel {
            Some(image) => (image, 640.0 - TEXT_FRAME_PANEL_ANCHOR.0, 720.0 - TEXT_FRAME_PANEL_ANCHOR.1),
            None => return,
        },
    };
    canvas.draw_image(
        image,
        Rect {
            x,
            y,
            width: image.width as f32,
            height: image.height as f32,
        },
        level,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::menu::{MenuFrame, MenuItem, MenuState};

    #[test]
    fn adv_markup_keeps_ruby_base_and_breaks_on_r() {
        let plain = strip_adv_markup("重い<ruby text='まぶた'>瞼</ruby>を開く。<r>次の行");
        assert_eq!(plain, "重い瞼を開く。\n次の行");
        assert_eq!(strip_adv_markup("no tags"), "no tags");
    }

    #[test]
    fn adv_lines_wrap_to_the_text_area() {
        let (indent, lines) = adv_text_lines(&"あ".repeat(40), 816);
        assert_eq!(indent, ADV_INDENT);
        // 24 px per full-width glyph leaves room for 33 after the inset.
        assert_eq!(lines[0].chars().count(), 33);
        assert_eq!(lines.len(), 2);
    }

    #[test]
    fn bracket_messages_start_at_the_margin() {
        let (indent, lines) = adv_text_lines("「ここは……？」", 816);
        assert_eq!(indent, 0);
        assert_eq!(lines, vec!["「ここは……？」"]);
    }

    #[test]
    fn text_areas_follow_the_native_frames() {
        assert_eq!(
            adv_text_area(0),
            Rect {
                x: 273.0,
                y: 64.0,
                width: 816.0,
                height: 592.0
            }
        );
        assert_eq!(
            adv_text_area(1),
            Rect {
                x: 283.0,
                y: 573.0,
                width: 816.0,
                height: 108.0
            }
        );
    }

    fn png_bytes(canvas: &Canvas) -> Vec<u8> {
        canvas.to_png().unwrap()
    }

    fn one_sheet(fill: impl Fn(u32, u32) -> [u8; 4]) -> Image {
        let mut image = Image {
            width: 384,
            height: 144,
            pixels: vec![0; 384 * 144 * 4],
        };
        for y in 0..144 {
            for x in 0..384 {
                let index = ((y * 384 + x) * 4) as usize;
                image.pixels[index..index + 4].copy_from_slice(&fill(x, y));
            }
        }
        image
    }

    #[test]
    fn canvas_round_trips_through_png() {
        let mut canvas = Canvas::new(4, 3);
        canvas.clear([10, 20, 30, 255]);
        let image = Image::from_png(&png_bytes(&canvas)).unwrap();
        assert_eq!((image.width, image.height), (4, 3));
        assert_eq!(image.pixel(1, 1), [10, 20, 30, 255]);
    }

    #[test]
    fn blend_is_source_over() {
        let mut canvas = Canvas::new(1, 1);
        canvas.clear([0, 0, 0, 255]);
        canvas.blend(0, 0, [255, 255, 255, 255], 128);
        let pixel = canvas.pixels[0];
        assert!((pixel as i32 - 128).abs() <= 1, "got {pixel}");
    }

    #[test]
    fn image_scales_to_the_destination_rect() {
        let image = one_sheet(|_, _| [255, 0, 0, 255]);
        let mut canvas = Canvas::new(8, 8);
        canvas.draw_image(
            &image,
            Rect {
                x: 2.0,
                y: 2.0,
                width: 4.0,
                height: 4.0,
            },
            255,
        );
        assert_eq!(&canvas.pixels[((2 * 8 + 2) * 4) as usize..][..4], &[255, 0, 0, 255]);
        // Outside the destination nothing was written.
        assert_eq!(&canvas.pixels[0..4], &[0, 0, 0, 0]);
    }

    #[test]
    fn glyph_rows_follow_the_put_char_rules() {
        // ASCII: row 94, cell `c - 0x21`, half width.
        assert_eq!(
            glyph_cell('A'),
            Some(GlyphCell {
                row: 94,
                cell: 0x41 - 0x21,
                half_width: true
            })
        );
        // Half-width katakana: row 95.
        assert_eq!(
            glyph_cell('ｱ'),
            Some(GlyphCell {
                row: 95,
                cell: 0xb1 - 0xa1,
                half_width: true
            })
        );
        // 'あ' is SJIS 0x82A0 -> JIS row 3, cell 1.
        assert_eq!(
            glyph_cell('あ'),
            Some(GlyphCell {
                row: 3,
                cell: 1,
                half_width: false
            })
        );
        assert_eq!(glyph_advance('あ', 24), 24);
        assert_eq!(glyph_advance('A', 24), 12);
    }

    #[test]
    fn menu_font_face_uses_the_native_clamp() {
        assert_eq!(font_face(24), 24);
        assert_eq!(font_face(20), 20);
        assert_eq!(font_face(16), 16);
        // Clamped to the 12..32 folder range.
        assert_eq!(font_face(8), 12);
        assert_eq!(font_face(64), 32);
    }

    #[test]
    fn mask_tints_sheet_luminance() {
        let mut mask = one_sheet(|_, _| [0, 0, 0, 255]);
        // One white pixel at the top-left cell.
        mask.pixels[0] = 255;
        mask.pixels[1] = 255;
        mask.pixels[2] = 255;
        let mut canvas = Canvas::new(4, 4);
        canvas.draw_mask(
            &mask,
            Rect {
                x: 0.0,
                y: 0.0,
                width: 24.0,
                height: 24.0,
            },
            0,
            0,
            24,
            24,
            [255, 255, 255, 255],
            255,
        );
        let covered = canvas.pixels[3];
        assert_eq!(covered, 255);
        assert_eq!(canvas.pixels[7], 0);
    }

    #[test]
    fn text_advances_by_glyph_class() {
        let glyphs = GlyphLibrary::new();
        assert_eq!(glyphs.measure("ABあ", 24), 12 + 12 + 24);
        assert_eq!(glyphs.measure("", 24), 0);
    }

    fn menu_with(entries: usize) -> MenuState {
        let mut menu = MenuState::default();
        let items: Vec<MenuItem> = (0..entries)
            .map(|index| MenuItem {
                id: index as i32,
                text: "あA".to_string(),
                target: 0,
                enabled: true,
            })
            .collect();
        menu.open(items, false, 1);
        menu.tick(500);
        menu
    }

    #[test]
    fn frames_pick_a_pattern_row_from_hover_and_press() {
        assert_eq!(frame_pattern(false, false), 0);
        assert_eq!(frame_pattern(true, false), 1);
        assert_eq!(frame_pattern(true, true), 2);
    }

    #[test]
    fn render_draws_frames_at_the_menu_grid() {
        let menu = menu_with(2);
        let draw = menu.draw();
        // A frame sheet whose three rows are red, green and blue.
        let mut frame = Image::transparent(1038, 234);
        for y in 0..234 {
            let color = match y / 78 {
                0 => [255, 0, 0, 255],
                1 => [0, 255, 0, 255],
                _ => [0, 0, 255, 255],
            };
            for x in 0..1038 {
                let index = ((y * 1038 + x) * 4) as usize;
                frame.pixels[index..index + 4].copy_from_slice(&color);
            }
        }
        let assets = MenuAssets {
            shadow: None,
            frame: Some(frame),
        };
        let mut glyphs = GlyphLibrary::new();
        let canvas = render_menu(&draw, &assets, &mut glyphs, &mut |_, _| None);

        // Row 0 rests at (121, 153) once the fade has finished.
        let pixel = |x: u32, y: u32| {
            let index = ((y * SCREEN_WIDTH + x) * 4) as usize;
            [
                canvas.pixels[index],
                canvas.pixels[index + 1],
                canvas.pixels[index + 2],
                canvas.pixels[index + 3],
            ]
        };
        assert_eq!(pixel(130, 160), [255, 0, 0, 255]);
        // Row 1 is the odd one, so it slides in from the right but still lands
        // on the same resting rectangle.
        assert_eq!(pixel(130, 160 + 78), [255, 0, 0, 255]);
    }

    #[test]
    fn rotated_blit_turns_the_sprite_around_its_centre() {
        let image = Image {
            width: 2,
            height: 2,
            pixels: vec![
                255, 0, 0, 255, 0, 255, 0, 255, // red, green
                0, 0, 255, 255, 255, 255, 255, 255, // blue, white
            ],
        };
        let mut canvas = Canvas::new(2, 2);
        canvas.draw_image_region_rotated(
            &image,
            Rect { x: 0.0, y: 0.0, width: 2.0, height: 2.0 },
            Rect { x: 0.0, y: 0.0, width: 2.0, height: 2.0 },
            std::f32::consts::FRAC_PI_2,
            255,
            false,
        );
        let pixel = |x: usize, y: usize| {
            let index = (y * 2 + x) * 4;
            [canvas.pixels[index], canvas.pixels[index + 1], canvas.pixels[index + 2]]
        };
        assert_eq!(pixel(0, 0), [0, 0, 255], "the bottom-left corner moves to the top-left");
        assert_eq!(pixel(1, 0), [255, 0, 0]);
        assert_eq!(pixel(0, 1), [255, 255, 255]);
        assert_eq!(pixel(1, 1), [0, 255, 0]);
    }

    #[test]
    fn hovered_and_pressed_entries_use_their_pattern_rows() {
        let mut menu = menu_with(1);
        let rest = menu.rect_at(0);
        menu.set_hover(rest.x + 10.0, rest.y + 10.0);
        let mut frame = Image::transparent(1038, 234);
        for y in 78..156 {
            for x in 0..1038 {
                let index = ((y * 1038 + x) * 4) as usize;
                frame.pixels[index..index + 4].copy_from_slice(&[0, 255, 0, 255]);
            }
        }
        let assets = MenuAssets {
            shadow: None,
            frame: Some(frame),
        };
        let mut glyphs = GlyphLibrary::new();
        let draw = menu.draw();
        assert!(draw.frames[0].hovered);
        let canvas = render_menu(&draw, &assets, &mut glyphs, &mut |_, _| None);
        let index = (((rest.y as u32) + 10) * SCREEN_WIDTH + (rest.x as u32) + 10) as usize * 4;
        assert_eq!(
            &canvas.pixels[index..index + 4],
            &[0, 255, 0, 255],
            "hover should select the second pattern row"
        );
    }

    #[test]
    fn text_is_centred_on_the_frame() {
        let mut menu = menu_with(1);
        let mut glyphs = GlyphLibrary::new();
        // One 24px 'あ' is 24 wide, so it starts 12px left of the centre.
        let entry: &MenuFrame = &menu.draw().frames[0];
        let width = glyphs.measure(&entry.text, TEXT_SIZE) as i64;
        assert_eq!(width, 24 + 12);
        assert_eq!(entry.rect.x + entry.rect.width / 2.0, 640.0);
        menu.tick(16);
        assert_eq!(menu.draw().frames.len(), 1);
    }

    fn solid(width: u32, height: u32, color: [u8; 4]) -> Image {
        Image {
            width,
            height,
            pixels: color.repeat((width * height) as usize),
        }
    }

    fn part(color: [u8; 4], group: u8, state: u8, x: i32, y: i32) -> SpritePart {
        SpritePart {
            image: solid(4, 4, color),
            x,
            y,
            group,
            state,
            alpha: 255,
        }
    }

    #[test]
    fn sprite_draws_one_variant_per_group() {
        let sprite = Sprite {
            width: 8,
            height: 8,
            anchor_x: 4,
            anchor_y: 4,
            parts: vec![
                part([255, 0, 0, 255], 0, 1, 0, 0),
                part([0, 255, 0, 255], 0, 2, 4, 0),
            ],
        };
        let mut states = [0u8; 256];
        states[0] = 2;
        let mut canvas = Canvas::new(SCREEN_WIDTH, SCREEN_HEIGHT);
        sprite.draw(
            &mut canvas,
            SpritePlacement {
                x: 100,
                y: 100,
                ..SpritePlacement::default()
            },
            &states,
        );
        let at = |x: u32, y: u32| {
            let index = ((y * SCREEN_WIDTH + x) * 4) as usize;
            canvas.pixels[index..index + 4].to_vec()
        };
        // Hot spot (100,100) puts the 8x8 canvas at (96,96); only state 2 shows.
        assert_eq!(at(96, 96), vec![0, 0, 0, 0]);
        assert_eq!(at(100, 96), vec![0, 255, 0, 255]);
    }

    #[test]
    fn sprite_falls_back_to_the_first_variant_of_a_group() {
        let sprite = Sprite {
            width: 8,
            height: 8,
            anchor_x: 4,
            anchor_y: 4,
            parts: vec![part([255, 0, 0, 255], 3, 2, 0, 0)],
        };
        let mut canvas = Canvas::new(SCREEN_WIDTH, SCREEN_HEIGHT);
        sprite.draw(
            &mut canvas,
            SpritePlacement {
                x: 4,
                y: 4,
                ..SpritePlacement::default()
            },
            &[0u8; 256],
        );
        let index = 0usize;
        assert_eq!(&canvas.pixels[index..index + 4], &[255, 0, 0, 255]);
    }

    #[test]
    fn sprite_honours_layer_alpha() {
        let sprite = Sprite {
            width: 4,
            height: 4,
            anchor_x: 2,
            anchor_y: 2,
            parts: vec![part([255, 255, 255, 255], 0, 1, 0, 0)],
        };
        let mut canvas = Canvas::new(SCREEN_WIDTH, SCREEN_HEIGHT);
        sprite.draw(
            &mut canvas,
            SpritePlacement {
                alpha: 0,
                ..SpritePlacement::default()
            },
            &[0u8; 256],
        );
        assert_eq!(canvas.pixels[0], 0);
    }

    #[test]
    fn layered_sprite_rotates_around_its_shared_anchor() {
        let sprite = Sprite {
            width: 8,
            height: 8,
            anchor_x: 4,
            anchor_y: 4,
            parts: vec![part([255, 0, 0, 255], 0, 0, 4, 0)],
        };
        let mut canvas = Canvas::new(20, 20);
        sprite.draw(
            &mut canvas,
            SpritePlacement {
                x: 10,
                y: 10,
                rotation: 90,
                ..SpritePlacement::default()
            },
            &[0u8; 256],
        );
        let pixel = |x: usize, y: usize| {
            let index = (y * 20 + x) * 4;
            canvas.pixels[index..index + 4].to_vec()
        };
        assert_eq!(pixel(11, 11), vec![255, 0, 0, 255]);
        assert_eq!(pixel(11, 7), vec![0, 0, 0, 0]);
    }

    #[test]
    fn text_panel_sits_at_the_bottom_centre() {
        // Composite_text_frame places the panel with its anchor at (640, 720).
        // TEXT_FRAME_PANEL_ANCHOR = (690, 228), so the panel top-left is at
        // (640 - 690, 720 - 228) = (-50, 492).  For a 100 × 50 test image the
        // visible strip on the 1280 × 720 canvas is x ∈ [0, 50), y ∈ [492, 542).
        let panel = solid(100, 50, [10, 20, 30, 255]);
        let mut canvas = Canvas::new(SCREEN_WIDTH, SCREEN_HEIGHT);
        composite_text_frame(&mut canvas, 1, None, Some(&panel), 255);
        let at = |x: u32, y: u32| {
            let index = ((y * SCREEN_WIDTH + x) * 4) as usize;
            canvas.pixels[index..index + 4].to_vec()
        };
        // Just outside the right edge of the panel should be transparent.
        assert_eq!(at(50, 492), vec![0, 0, 0, 0]);
        // Inside the panel rectangle should carry the panel colour.
        assert_eq!(at(0, 492), vec![10, 20, 30, 255]);
        assert_eq!(at(49, 541), vec![10, 20, 30, 255]);
    }

    /// One synthetic font sheet for `face` whose cell `(row, cell)` is a solid
    /// white 24x24 glyph mask, encoded as PNG like the archive members.
    fn glyph_sheet_png(face: u8, row: u8, cell: u8) -> Vec<u8> {
        let mut sheet = Image {
            width: 384,
            height: 144,
            pixels: vec![0; 384 * 144 * 4],
        };
        let cell_size = 24;
        let x = (cell as u32 % 16) * cell_size;
        let y = (cell as u32 / 16) * cell_size;
        for cy in 0..cell_size {
            for cx in 0..cell_size {
                let index = (((y + cy) * 384 + x + cx) * 4) as usize;
                sheet.pixels[index] = 255;
                sheet.pixels[index + 1] = 255;
                sheet.pixels[index + 2] = 255;
                sheet.pixels[index + 3] = 255;
            }
        }
        let _ = face;
        png_bytes(&{
            let mut canvas = Canvas::new(sheet.width, sheet.height);
            canvas.pixels = sheet.pixels;
            canvas
        })
    }

    #[test]
    fn adv_message_lands_in_its_text_area() {
        // What `composite_scene` does with a parked message: render the body
        // and blit it at the text area of the frame. A white glyph with a
        // black drop shadow at (2, 2) must show up at the area origin plus the
        // message indent.
        let mut glyphs = GlyphLibrary::new();
        let sheets: HashMap<(u8, u8), Vec<u8>> = HashMap::from([((24u8, 3u8), glyph_sheet_png(24, 3, 1))]);
        let mut load = |face: u8, row: u8| sheets.get(&(face, row)).cloned();
        let surface = render_adv_text(1, "あ", (0, 0), &mut glyphs, &mut load);
        assert_eq!((surface.width, surface.height), (816, 108));
        let area = adv_text_area(1);
        let mut canvas = Canvas::new(SCREEN_WIDTH, SCREEN_HEIGHT);
        // A magenta backdrop makes the half-transparent drop shadow visible.
        canvas.clear([255, 0, 255, 255]);
        canvas.draw_image(
            &surface.into_image(),
            Rect {
                x: area.x,
                y: area.y,
                width: 816.0,
                height: 108.0,
            },
            255,
        );
        let at = |x: i64, y: i64| {
            let index = ((y as u32 * SCREEN_WIDTH + x as u32) * 4) as usize;
            [
                canvas.pixels[index],
                canvas.pixels[index + 1],
                canvas.pixels[index + 2],
                canvas.pixels[index + 3],
            ]
        };
        // 'あ' is not an opening bracket, so the indent is ADV_INDENT: the
        // glyph sits at (283 + 24, 573 + 12) on screen, the ruby reserve of
        // the native first line included.
        assert_eq!(
            at(
                area.x as i64 + ADV_INDENT,
                area.y as i64 + ADV_RUBY_SPACE
            ),
            ADV_TEXT_COLOR
        );
        // The drop shadow peeks one pixel beyond the glyph edge: the glyph
        // covers [indent, indent+24), its one-pixel edge [indent-1,
        // indent+25), and the shadow (offset 2) [indent+2, indent+26).
        assert_eq!(
            at(
                area.x as i64 + ADV_INDENT + 25,
                area.y as i64 + ADV_RUBY_SPACE + 25
            ),
            [128, 0, 128, 255]
        );
        // Frame 0 uses the tall top area instead.
        let top = adv_text_area(0);
        assert_eq!((top.x, top.y), (273.0, 64.0));
    }

    #[test]
    fn multiply_filter_tints_without_touching_alpha() {
        // `filter_image` with FLT_MULTIPLY: the layer colour multiplies the
        // pixels, which is how a night background turns green-blue.
        let mut image = Image {
            width: 2,
            height: 1,
            pixels: vec![205, 205, 205, 255, 10, 20, 30, 128],
        };
        image = filter_image(&image, FLT_MULTIPLY | 0x00aa_bbaa).expect("filtered");
        assert_eq!(&image.pixels[0..4], &[136, 150, 136, 255]);
        assert_eq!(&image.pixels[4..8], &[6, 14, 20, 128]);
        assert!(filter_image(&image, 0).is_none());
    }

    #[test]
    fn click_cursor_sits_right_of_the_last_glyph() {
        // Frame 1 has its area at (283, 573). The 24 px inset puts one
        // full-width glyph at x = 307, and the cursor 22 px past its right
        // edge, `ADV_CURSOR_UP` above the line.
        let (x, y) = adv_click_cursor_point(1, "あ", (0, 0)).expect("a glyph");
        assert_eq!(x, 283.0 + 24.0 + 24.0 + 22.0);
        assert_eq!(y, 573.0 + ADV_RUBY_SPACE as f32 + ADV_CURSOR_MID as f32);
    }

    #[test]
    fn click_cursor_wraps_to_the_next_line_at_the_right_edge() {
        // 33 full-width glyphs fill the line, so the cursor wraps to the left
        // edge of the area one line lower (`afont_area.left + 22`).
        let text = "あ".repeat(33);
        let (x, y) = adv_click_cursor_point(1, &text, (0, 0)).expect("glyphs");
        assert_eq!(x, 283.0 + 22.0);
        assert_eq!(
            y,
            573.0 + ADV_RUBY_SPACE as f32 + ADV_CURSOR_MID as f32 + ADV_LINE_HEIGHT as f32
        );
    }

    #[test]
    fn click_cursor_follows_the_message_offset() {
        let (_, base) = adv_click_cursor_point(1, "あい", (0, 0)).expect("glyphs");
        let (x, y) = adv_click_cursor_point(1, "あい", (6, 4)).expect("glyphs");
        assert_eq!(x, 283.0 + 6.0 + 24.0 + 24.0 + 24.0 + 22.0);
        assert_eq!(y, base + 4.0);
    }

    #[test]
    fn unknown_text_frame_draws_nothing() {
        let backdrop = solid(SCREEN_WIDTH, SCREEN_HEIGHT, [9, 9, 9, 255]);
        let mut canvas = Canvas::new(SCREEN_WIDTH, SCREEN_HEIGHT);
        composite_text_frame(&mut canvas, 7, Some(&backdrop), None, 255);
        assert_eq!(canvas.pixels[0], 0);
    }
}
