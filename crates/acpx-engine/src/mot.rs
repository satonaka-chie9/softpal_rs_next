//! `MOT` animation playback (`misc/anime.c` of the native engine).
//!
//! A `MOT` file holds the bitmaps of an animation, their pattern rectangles
//! and a small byte-code script that moves the resulting sprites. The native
//! title screen plays `bg\0\bg_title01.mot`: the forest backdrop plus drifting
//! embers, so this module implements the container and the instruction subset
//! that script uses.
//!
//! ```text
//! u32 signature     0x00746F6D (`mot\0`, `MOT_VER_1`) or 0x00544F4D (`MOT_VER_2`)
//! u32 bmp_count
//! u32 pattern_count
//! u32 act_size
//! bmp[]     char name[32|64] + u16 blend mode
//! pattern[] u16 bmp + i32 left,top,right,bottom + i32 cx,cy   (packed, 26 bytes)
//! act[]     byte code
//! ```
//!
//! The script runs on a per-sprite clock (`MotSprite::time`): `WAIT` adds to it
//! and `LINE`/`KEY`/`JWAIT` measure from it, which is how the native task lets
//! every sprite advance independently. Frames are still produced on the CPU by
//! `raster`, like the rest of the engine.
//!
//! The opcodes that reach outside the script are handed to the host through
//! [`MotEvent`]: sound and voice playback (`P_SE*`, `P_VO*`), the text draw
//! (`P_TEXT`, whose glyphs live in the host's bitmap font), nested animation
//! loads (`P_LOAD_*`) and the callback hook (`P_CALLBACK`). Bitmap drawing
//! (`P_FILL`, `P_COPY`, `P_BLEND`) runs here, on the writable page a `F_BLANK`
//! or `F_DIFF` bitmap owns.
//!
//! Deviation: `NEW` links the new sprite to its parent instead of freezing an
//! absolute position.

use std::sync::Arc;

use anyhow::{bail, Context, Result};

use crate::raster::{Canvas, Image, Rect};

/// `MOT_VER_1`: 32-byte bitmap names.
pub const MOT_VER_1: u32 = 0x0074_6f6d;
/// `MOT_VER_2`: 64-byte bitmap names.
pub const MOT_VER_2: u32 = 0x0054_4f4d;

/// Blend mode `BLT_NORMAL` (`acpx.h`).
pub const BLT_NORMAL: u16 = 0;
/// Blend mode `BLT_BLEND`: source-over with the sprite level as alpha.
pub const BLT_BLEND: u16 = 3;
/// Blend mode `BLT_ALPHA_S`.
pub const BLT_ALPHA_S: u16 = 7;
/// Blend mode `BLT_ADD`: additive.
pub const BLT_ADD: u16 = 13;
/// Blend mode `BLT_MUL`.
pub const BLT_MUL: u16 = 15;

/// Bitmap flag `F_DIFF`: the bitmap is a writable copy of a loaded image.
pub const F_DIFF: u16 = 0x0100;
/// Bitmap flag `F_BLANK`: the name is a `WxH` size and the bitmap starts blank.
pub const F_BLANK: u16 = 0x0200;
/// Bitmap flag `F_DELAY`: the image is loaded on first use.
pub const F_DELAY: u16 = 0x0400;

/// Frame sound channels of one animation (`SND_FRE_MAX` of `global.h`), which
/// `P_SE*` hands out round-robin.
pub const FRAME_SOUND_TRACKS: usize = 10;
/// Sound channels a sprite can name in `P_SE_PLAY` / `P_SE_STOP` (`sa->se[8]`).
const SPRITE_SE_CHANNELS: usize = 8;

// Script opcodes (`P_*` in `misc/anime.c`).
const P_ENDM: u8 = 0;
const P_LOOP: u8 = 1;
const P_JUMP: u8 = 2;
const P_NEW: u8 = 3;
const P_CHILD: u8 = 4;
const P_AWAIT: u8 = 5;
const P_LINE: u8 = 6;
const P_KEY: u8 = 7;
const P_WAIT: u8 = 8;
const P_JWAIT: u8 = 9;
const P_JE: u8 = 10;
const P_JNE: u8 = 11;
const P_JG: u8 = 12;
const P_JGE: u8 = 13;
const P_JL: u8 = 14;
const P_JLE: u8 = 15;
const P_CALL: u8 = 16;
const P_RET: u8 = 17;
const P_SET: u8 = 18;
const P_ADD: u8 = 19;
const P_SUB: u8 = 20;
const P_MUL: u8 = 21;
const P_DIV: u8 = 22;
const P_MOD: u8 = 23;
const P_ATAN: u8 = 24;
const P_HYPOT: u8 = 25;
const P_ROTATE: u8 = 26;
const P_SE: u8 = 27;
const P_SE_PLAY: u8 = 28;
const P_SE_STOP: u8 = 29;
const P_VO_PLAY: u8 = 30;
const P_VO_STOP: u8 = 31;
const P_FILL: u8 = 32;
const P_COPY: u8 = 33;
const P_BLEND: u8 = 34;
const P_TEXT: u8 = 35;
const P_COPY_NEW: u8 = 36;
const P_COPY_CHILD: u8 = 37;
const P_LOAD_NEW: u8 = 38;
const P_LOAD_CHILD: u8 = 39;
const P_RANDOM: u8 = 40;
const P_CLAMP: u8 = 41;
const P_MIN: u8 = 42;
const P_MAX: u8 = 43;
const P_CALLBACK: u8 = 44;

/// One request the script makes that only the host can carry out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MotEvent {
    /// `P_SE` / `P_SE_PLAY`: play a frame sound during `channel`.
    Sound {
        /// Frame sound channel (`0..`[`FRAME_SOUND_TRACKS`]).
        channel: i32,
        /// Asset stem: `eff%03d` for `P_SE`, the operand string otherwise.
        name: String,
        /// Volume `0..=100`.
        volume: u8,
        /// Loop the sound.
        looped: bool,
        /// Fade-in time in milliseconds.
        fade_ms: u32,
        /// Pan position (`sa->pan`), when the host set one.
        pan: Option<i32>,
    },
    /// `P_SE_STOP`: stop frame sound `channel`.
    StopSound { channel: i32, fade_ms: u32 },
    /// `P_VO_PLAY` / `P_VO_STOP`: play or stop a voice.
    Voice {
        /// Voice id (`play_voc`).
        id: i32,
        volume: u8,
        /// `true` for `P_VO_STOP`.
        stop: bool,
    },
    /// `P_TEXT`: draw `text` on bitmap `bmp` at `(x, y)`.
    Text {
        bmp: u16,
        x: i32,
        y: i32,
        text: String,
    },
    /// `P_LOAD_NEW` / `P_LOAD_CHILD`: start another animation.
    Load {
        name: String,
        x: i32,
        y: i32,
        /// `true` when the new animation hangs off this sprite.
        child: bool,
        /// Sprite of the parent animation that loads it (`sa`).
        sprite: usize,
    },
    /// `P_CALLBACK`: the animation's callback hook ran for `sprite`.
    Callback { id: i32, sprite: usize },
}

/// Hook `P_CALLBACK` runs (`sa->callback`). The host installs one when it needs
/// to react to the animation from inside its script.
pub type MotCallback = Box<dyn FnMut(i32) + Send>;

// Sprite registers (`R_*` in `misc/anime.c`); ids below `R_MIN` are literals.
const R_MIN: u32 = 0x8000_0000;
const R_X: u32 = R_MIN;
const R_Y: u32 = R_MIN + 1;
const R_ZX: u32 = R_MIN + 3;
const R_ZY: u32 = R_MIN + 4;
const R_ROT: u32 = R_MIN + 5;
const R_LV: u32 = R_MIN + 6;
const R_PT: u32 = R_MIN + 7;
const R_TIME: u32 = R_MIN + 0x0c;
const R_DISP: u32 = R_MIN + 0x0d;
const R_RND: u32 = R_MIN + 0x10;
const R_LVAR: u32 = R_MIN + 0x12;
const R_GVAR: u32 = R_MIN + 0x22;
/// One past the last register (`R_MAX` in `misc/anime.h`). Values at or above
/// it are literals, which is how a colour such as `0x80ff0000` passes through
/// `get_var`.
const R_MAX: u32 = R_MIN + 0x35;
/// Local registers (`lvar1` .. `lvar16`) of a sprite.
const LVAR_COUNT: usize = 16;
/// Global registers (`gvar1` .. `gvar16`), shared by an animation tree.
const GVAR_COUNT: usize = 16;

/// Ops one script step may run before it is treated as a runaway loop.
const MAX_OPS_PER_STEP: usize = 10_000;

/// One bitmap of the animation: the asset name and its blend mode.
#[derive(Debug, Clone)]
pub struct MotBmp {
    /// Native asset name, e.g. `bg\0\bg_title_particle01`.
    pub file: String,
    /// `BLT_*` mode used when the bitmap is drawn.
    pub mode: u16,
}

/// One pattern: a rectangle of a bitmap and the sprite anchor inside it.
#[derive(Debug, Clone, Copy)]
pub struct MotPattern {
    pub bmp: u16,
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub cx: i32,
    pub cy: i32,
}

impl MotPattern {
    pub fn width(&self) -> i32 {
        self.right - self.left
    }

    pub fn height(&self) -> i32 {
        self.bottom - self.top
    }
}

/// A parsed `MOT` file.
#[derive(Debug, Clone)]
pub struct Mot {
    pub bmps: Vec<MotBmp>,
    pub patterns: Vec<MotPattern>,
    pub act: Vec<u8>,
}

fn dword_at(data: &[u8], at: usize) -> Option<u32> {
    data.get(at..at + 4)
        .map(|bytes| u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

impl Mot {
    /// Parse a `MOT` container.
    pub fn parse(data: &[u8]) -> Result<Self> {
        let signature = dword_at(data, 0).context("MOT header is truncated")?;
        if signature != MOT_VER_1 && signature != MOT_VER_2 {
            bail!("not a MOT file (signature {signature:#010X})");
        }
        let bmp_count = dword_at(data, 4).unwrap_or(0) as usize;
        let pattern_count = dword_at(data, 8).unwrap_or(0) as usize;
        let act_size = dword_at(data, 12).unwrap_or(0) as usize;
        let name_len = if signature == MOT_VER_1 { 32 } else { 64 };

        let mut at = 16;
        let mut bmps = Vec::with_capacity(bmp_count);
        for index in 0..bmp_count {
            let record = data
                .get(at..at + name_len + 2)
                .with_context(|| format!("MOT bitmap {index} is truncated"))?;
            let end = record[..name_len]
                .iter()
                .position(|byte| *byte == 0)
                .unwrap_or(name_len);
            bmps.push(MotBmp {
                file: encoding_rs::SHIFT_JIS
                    .decode(&record[..end])
                    .0
                    .into_owned(),
                mode: u16::from_le_bytes([record[name_len], record[name_len + 1]]),
            });
            at += name_len + 2;
        }

        let mut patterns = Vec::with_capacity(pattern_count);
        for index in 0..pattern_count {
            let record = data
                .get(at..at + 26)
                .with_context(|| format!("MOT pattern {index} is truncated"))?;
            let value = |offset: usize| i32::from_le_bytes(record[offset..offset + 4].try_into().unwrap());
            patterns.push(MotPattern {
                bmp: u16::from_le_bytes([record[0], record[1]]),
                left: value(2),
                top: value(6),
                right: value(10),
                bottom: value(14),
                cx: value(18),
                cy: value(22),
            });
            at += 26;
        }

        let act = data
            .get(at..at + act_size)
            .context("MOT script is truncated")?
            .to_vec();
        Ok(Self {
            bmps,
            patterns,
            act,
        })
    }

    /// Asset name of a bitmap with the directory removed and `.png` appended,
    /// which is how the image sits in `bg.bin` / `gfx.bin`.
    pub fn image_name(&self, bmp: u16) -> Option<String> {
        let file = &self.bmps.get(bmp as usize)?.file;
        let base = file.rsplit('\\').next().unwrap_or(file);
        Some(format!("{base}.png"))
    }
}

/// One running sprite of the animation.
#[derive(Debug, Clone)]
pub(crate) struct MotSprite {
    parent: Option<usize>,
    /// Offset from the parent sprite's anchor (the root ignores this).
    x: i32,
    y: i32,
    /// 16.16 zoom.
    zoom_x: i32,
    zoom_y: i32,
    /// 0..2047 rotation; parsed but not applied.
    rotate: i32,
    /// 0..255 opacity.
    level: i32,
    pattern: i32,
    visible: bool,
    /// Script clock in milliseconds since the sprite's task started.
    time: u32,
    /// Offset of the next instruction.
    peek: usize,
    loops: i32,
    local: [i32; LVAR_COUNT],
    /// Frame sound channel of each `sa->se[]` slot: `0` is free, else track + 1.
    se: [i32; SPRITE_SE_CHANNELS],
    /// The sprite runs the animation's callback hook (`sa->callback`).
    callback: bool,
    call_stack: Vec<usize>,
    exit: bool,
}

/// Draw command produced by [`MotPlayer::draw_into`].
struct SpriteDraw<'a> {
    image: &'a Image,
    src: Rect,
    dst: Rect,
    /// Rotation in radians (0 when the sprite is upright).
    rotate: f32,
    level: u8,
    mode: u16,
}

/// A `MOT` animation in progress.
pub struct MotPlayer {
    mot: Arc<Mot>,
    /// Decoded bitmaps, one entry per `Mot::bmps` slot.
    images: Vec<Option<Arc<Image>>>,
    /// Writable surfaces of the `F_BLANK` / `F_DIFF` bitmaps the drawing
    /// opcodes edited (`bmp->img->page`). Created on first use.
    pages: Vec<Option<Image>>,
    pub(crate) sprites: Vec<MotSprite>,
    /// `sa_var` of the root, shared with every child (`child->gvar = sa->gvar`).
    globals: [i32; GVAR_COUNT],
    /// Requests the script made for the host, drained by [`Self::take_events`].
    events: Vec<MotEvent>,
    /// Animation id (`anime_play_id`), reported to the callback hook.
    id: i32,
    /// Pan position applied to the frame sounds (`anime_set_pan`).
    pan: Option<i32>,
    /// Next frame sound channel of the round-robin (`se_play_next`).
    next_frame_track: usize,
    /// External hook `P_CALLBACK` runs.
    callback: Option<MotCallback>,
    now: u32,
    rng: u32,
    warned: bool,
}

impl MotPlayer {
    /// Start an animation; sprite 0 is the root and runs the script at offset 0.
    pub fn new(mot: Arc<Mot>, images: Vec<Option<Arc<Image>>>) -> Self {
        let root = MotSprite {
            parent: None,
            x: 0,
            y: 0,
            zoom_x: 65536,
            zoom_y: 65536,
            rotate: 0,
            level: 255,
            pattern: 0,
            visible: false,
            time: 0,
            peek: 0,
            loops: 0,
            local: [0; LVAR_COUNT],
            se: [0; SPRITE_SE_CHANNELS],
            callback: false,
            call_stack: Vec::new(),
            exit: false,
        };
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.subsec_nanos() ^ elapsed.as_secs() as u32)
            .unwrap_or(0x9e37_79b9)
            | 1;
        Self {
            pages: vec![None; mot.bmps.len()],
            mot,
            images,
            sprites: vec![root],
            globals: [0; GVAR_COUNT],
            events: Vec::new(),
            id: 0,
            pan: None,
            next_frame_track: 0,
            callback: None,
            now: 0,
            rng: seed,
            warned: false,
        }
    }

    /// Animation id (`anime_play_id`), which `P_CALLBACK` reports.
    pub fn set_id(&mut self, id: i32) {
        self.id = id;
    }

    /// `anime_set_pan`: pan every frame sound the script starts from now on.
    pub fn set_pan(&mut self, pan: i32) {
        self.pan = Some(pan);
    }

    /// Install the hook `P_CALLBACK` runs, and mark every sprite as carrying it
    /// (`sa->callback`, which `NEW` copies onto its children).
    pub fn set_callback(&mut self, callback: MotCallback) {
        self.callback = Some(callback);
        for sprite in &mut self.sprites {
            sprite.callback = true;
        }
    }

    /// Take the requests the script made since the last call.
    pub fn take_events(&mut self) -> Vec<MotEvent> {
        std::mem::take(&mut self.events)
    }

    /// Milliseconds the animation has run.
    pub fn now(&self) -> u32 {
        self.now
    }

    /// `anime_set_var`: set one of the root's sixteen shared global registers.
    pub fn set_global(&mut self, index: usize, value: i32) {
        if let Some(slot) = self.globals.get_mut(index) {
            *slot = value;
        }
    }

    /// `anime_get_var`: read a shared global register, or zero out of range.
    pub fn global(&self, index: usize) -> i32 {
        self.globals.get(index).copied().unwrap_or(0)
    }

    /// Shared globals for render-state invalidation and VM synchronization.
    pub fn globals(&self) -> &[i32] {
        &self.globals
    }

    /// Number of sprites that have not reached `ENDM` yet.
    pub fn live(&self) -> usize {
        self.sprites.iter().filter(|sprite| !sprite.exit).count()
    }

    /// Layer-local anchor of sprite `index` (sum of the parent offsets, the
    /// way `get_sp_prop` reports the position of a sprite).
    pub fn sprite_anchor(&self, index: usize) -> Option<(i32, i32)> {
        let mut x = 0i32;
        let mut y = 0i32;
        let mut current = Some(index);
        let mut guard = 0;
        while let Some(slot) = current {
            if guard > 64 {
                break;
            }
            guard += 1;
            let sprite = self.sprites.get(slot)?;
            x = x.saturating_add(sprite.x);
            y = y.saturating_add(sprite.y);
            if slot == 0 || sprite.parent.is_none() {
                break;
            }
            current = sprite.parent;
        }
        Some((x, y))
    }

    /// Run every sprite for `dt_ms` milliseconds.
    pub fn advance(&mut self, dt_ms: u32) {
        if dt_ms == 0 {
            return;
        }
        self.now = self.now.saturating_add(dt_ms);
        let mut index = 0;
        while index < self.sprites.len() {
            if !self.sprites[index].exit {
                // The script may spawn sprites, so run one sprite at a time
                // against a copy and write the result back afterwards.
                let mut sprite = self.sprites[index].clone();
                self.run(&mut sprite, index);
                self.sprites[index] = sprite;
            }
            index += 1;
        }
        self.compact();
    }

    /// Drop finished sprites and the children that hung off them.
    fn compact(&mut self) {
        if self.sprites.iter().skip(1).all(|sprite| !sprite.exit) {
            return;
        }
        let mut alive: Vec<bool> = self
            .sprites
            .iter()
            .enumerate()
            .map(|(index, sprite)| index == 0 || !sprite.exit)
            .collect();
        // Parents always precede their children, so one pass is enough.
        for index in 1..self.sprites.len() {
            if let Some(parent) = self.sprites[index].parent {
                if !alive.get(parent).copied().unwrap_or(false) {
                    alive[index] = false;
                }
            }
        }
        let mut remap = vec![usize::MAX; self.sprites.len()];
        let mut kept = Vec::with_capacity(self.sprites.len());
        for (index, sprite) in self.sprites.iter().enumerate() {
            if !alive[index] {
                continue;
            }
            remap[index] = kept.len();
            kept.push(sprite.clone());
        }
        for sprite in &mut kept {
            if let Some(parent) = sprite.parent {
                sprite.parent = Some(remap[parent]);
            }
        }
        self.sprites = kept;
    }

    fn next_random(&mut self) -> i32 {
        // xorshift32: the native rng is the C library's `rand()`, only its
        // distribution matters here.
        let mut value = self.rng;
        value ^= value << 13;
        value ^= value >> 17;
        value ^= value << 5;
        self.rng = value;
        (value >> 1) as i32
    }

    fn get_var(&mut self, sprite: &MotSprite, var: i32) -> i32 {
        let id = var as u32;
        if id < R_MIN {
            return var;
        }
        match id {
            R_X => sprite.x,
            R_Y => sprite.y,
            R_ZX => sprite.zoom_x,
            R_ZY => sprite.zoom_y,
            R_ROT => sprite.rotate,
            R_LV => sprite.level,
            R_PT => sprite.pattern,
            R_TIME => self.now.saturating_sub(sprite.time) as i32,
            R_DISP => i32::from(sprite.visible),
            R_RND => self.next_random(),
            _ => {
                if (R_LVAR..R_LVAR + LVAR_COUNT as u32).contains(&id) {
                    sprite.local[(id - R_LVAR) as usize]
                } else if (R_GVAR..R_GVAR + GVAR_COUNT as u32).contains(&id) {
                    self.globals[(id - R_GVAR) as usize]
                } else if id >= R_MAX {
                    // `get_var` of `misc/anime.c` returns the operand itself
                    // when it is not a register.
                    var
                } else {
                    0
                }
            }
        }
    }

    fn set_var(&mut self, sprite: &mut MotSprite, var: i32, value: i32) {
        let id = var as u32;
        if id < R_MIN {
            return;
        }
        match id {
            R_X => sprite.x = value,
            R_Y => sprite.y = value,
            R_ZX => sprite.zoom_x = value,
            R_ZY => sprite.zoom_y = value,
            R_ROT => sprite.rotate = value,
            R_LV => sprite.level = value.clamp(0, 255),
            R_PT => sprite.pattern = value,
            R_DISP => sprite.visible = value != 0,
            _ => {
                if (R_LVAR..R_LVAR + LVAR_COUNT as u32).contains(&id) {
                    sprite.local[(id - R_LVAR) as usize] = value;
                } else if (R_GVAR..R_GVAR + GVAR_COUNT as u32).contains(&id) {
                    self.globals[(id - R_GVAR) as usize] = value;
                }
            }
        }
    }

    fn spawn_child(&mut self, parent: &MotSprite, index: usize, x: i32, y: i32, target: usize) {
        self.sprites.push(MotSprite {
            parent: Some(index),
            x,
            y,
            zoom_x: 65536,
            zoom_y: 65536,
            rotate: 0,
            level: 255,
            pattern: parent.pattern,
            visible: false,
            // `child->time = sa->time`: the child starts on the parent's clock.
            time: parent.time,
            peek: target,
            loops: 0,
            local: parent.local,
            se: [0; SPRITE_SE_CHANNELS],
            callback: parent.callback,
            call_stack: Vec::new(),
            exit: false,
        });
    }

    /// Pattern `index` (`get_anm_pat`), or `None` when it is out of range.
    fn pattern(&self, index: i32) -> Option<MotPattern> {
        usize::try_from(index)
            .ok()
            .and_then(|index| self.mot.patterns.get(index).copied())
    }

    /// Create the writable surface of bitmap `bmp`.
    ///
    /// The drawing opcodes only run on a bitmap whose mode has `F_BLANK` (a
    /// blank `WxH` page) or `F_DIFF` (an editable copy of the image), exactly
    /// like the native `bmp->mode & (F_BLANK|F_DIFF)` test.
    fn ensure_page(&mut self, bmp: u16) -> Option<()> {
        let mode = self.mot.bmps.get(bmp as usize)?.mode;
        if mode & (F_BLANK | F_DIFF) == 0 {
            return None;
        }
        if self.pages.get(bmp as usize)?.is_some() {
            return Some(());
        }
        let page = if mode & F_BLANK != 0 {
            let (width, height) = blank_size(&self.mot.bmps[bmp as usize].file)?;
            Image {
                width,
                height,
                pixels: vec![0; (width * height * 4) as usize],
            }
        } else {
            self.images
                .get(bmp as usize)?
                .as_ref()
                .map(|image| (**image).clone())?
        };
        self.pages[bmp as usize] = Some(page);
        Some(())
    }

    /// Writable surface of bitmap `bmp` (`bmp->img->page`), created on demand.
    pub fn page_mut(&mut self, bmp: u16) -> Option<&mut Image> {
        self.ensure_page(bmp)?;
        self.pages[bmp as usize].as_mut()
    }

    /// Surface a sprite of bitmap `bmp` draws from: its edited page when the
    /// script wrote to it, else the loaded image.
    fn surface(&self, bmp: u16) -> Option<&Image> {
        match self.pages.get(bmp as usize) {
            Some(Some(page)) => Some(page),
            _ => self.images.get(bmp as usize)?.as_deref(),
        }
    }

    /// Surface of bitmap `bmp`, for a host that needs to write to it
    /// (`P_TEXT` draws its glyphs there).
    pub fn page(&self, bmp: u16) -> Option<&Image> {
        self.surface(bmp)
    }

    /// `gclear`: fill the pattern rectangle with `color` (`0xAARRGGBB`).
    fn fill_page(&mut self, pat: MotPattern, color: i32) {
        let Some(page) = self.page_mut(pat.bmp) else {
            return;
        };
        let bytes = color.to_le_bytes();
        let pixel = [bytes[2], bytes[1], bytes[0], bytes[3]];
        let left = pat.left.max(0);
        let top = pat.top.max(0);
        let right = pat.right.min(page.width as i32);
        let bottom = pat.bottom.min(page.height as i32);
        for y in top..bottom {
            for x in left..right {
                let at = ((y as u32 * page.width + x as u32) * 4) as usize;
                page.pixels[at..at + 4].copy_from_slice(&pixel);
            }
        }
    }

    /// `gcopy`: copy pattern `src` onto `(dx, dy)` of the page of `dst`, clipped
    /// to the destination pattern rectangle. `blend` is `None` for `P_COPY`
    /// (the image's own alpha) and the source bitmap mode for `P_BLEND`.
    fn copy_page(
        &mut self,
        dst: MotPattern,
        src: MotPattern,
        dx: i32,
        dy: i32,
        blend: Option<(u16, u8)>,
    ) {
        let Some(source) = self.surface(src.bmp).cloned() else {
            return;
        };
        let Some(page) = self.page_mut(dst.bmp) else {
            return;
        };
        let width = src.right - src.left;
        let height = src.bottom - src.top;
        if width <= 0 || height <= 0 {
            return;
        }
        for row in 0..height {
            for column in 0..width {
                let sx = src.left + column;
                let sy = src.top + row;
                if sx < 0 || sy < 0 || sx >= source.width as i32 || sy >= source.height as i32 {
                    continue;
                }
                let tx = dx + column;
                let ty = dy + row;
                if tx < dst.left || ty < dst.top || tx >= dst.right || ty >= dst.bottom {
                    continue;
                }
                if tx < 0 || ty < 0 || tx >= page.width as i32 || ty >= page.height as i32 {
                    continue;
                }
                let src_at = ((sy as u32 * source.width + sx as u32) * 4) as usize;
                let dst_at = ((ty as u32 * page.width + tx as u32) * 4) as usize;
                blend_pixel(
                    &mut page.pixels[dst_at..dst_at + 4],
                    &source.pixels[src_at..src_at + 4],
                    blend,
                );
            }
        }
    }

    /// Hand out the next frame sound channel (`se_play_next`).
    fn next_frame_track(&mut self) -> i32 {
        let track = self.next_frame_track;
        self.next_frame_track = (self.next_frame_track + 1) % FRAME_SOUND_TRACKS;
        track as i32
    }

    /// Map the sprite's `se[]` slot onto a frame sound channel.
    fn se_track(sprite: &MotSprite, channel: i32) -> Option<i32> {
        let slot = usize::try_from(channel).ok()?;
        let entry = *sprite.se.get(slot)?;
        (entry > 0).then_some(entry - 1)
    }

    /// Stop the sound a sprite's `se[]` slot holds, if any.
    fn stop_se(&mut self, sprite: &mut MotSprite, channel: i32, fade_ms: u32) {
        let Some(slot) = usize::try_from(channel).ok().filter(|slot| *slot < SPRITE_SE_CHANNELS) else {
            return;
        };
        if sprite.se[slot] > 0 {
            self.events.push(MotEvent::StopSound {
                channel: sprite.se[slot] - 1,
                fade_ms,
            });
            sprite.se[slot] = 0;
        }
    }

    fn children_alive(&self, index: usize) -> bool {
        self.sprites
            .iter()
            .any(|sprite| sprite.parent == Some(index) && !sprite.exit)
    }

    /// Run one sprite's script until it waits, ends, or reaches the op budget.
    fn run(&mut self, sprite: &mut MotSprite, index: usize) {
        let mot = Arc::clone(&self.mot);
        let act: &[u8] = &mot.act;
        for _ in 0..MAX_OPS_PER_STEP {
            if self.now < sprite.time {
                return;
            }
            let at = sprite.peek;
            let Some(&code) = act.get(at) else {
                sprite.exit = true;
                return;
            };
            let mut cursor = at + 1;
            match code {
                P_ENDM => {
                    sprite.exit = true;
                    return;
                }
                P_LOOP => {
                    let count = self.get_var(sprite, next_dword(act, &mut cursor));
                    let target = next_dword(act, &mut cursor).max(0) as usize;
                    if sprite.loops == 0 {
                        sprite.loops = count.max(0) + 1;
                    }
                    sprite.loops -= 1;
                    if sprite.loops != 0 {
                        cursor = target;
                    }
                    sprite.peek = cursor;
                }
                P_JUMP => {
                    sprite.peek = next_dword(act, &mut cursor).max(0) as usize;
                }
                P_NEW | P_CHILD | P_COPY_NEW | P_COPY_CHILD => {
                    let x = self.get_var(sprite, next_dword(act, &mut cursor));
                    let y = self.get_var(sprite, next_dword(act, &mut cursor));
                    let target = next_dword(act, &mut cursor).max(0) as usize;
                    self.spawn_child(sprite, index, x, y, target);
                    sprite.peek = cursor;
                }
                P_LOAD_NEW | P_LOAD_CHILD => {
                    let x = self.get_var(sprite, next_dword(act, &mut cursor));
                    let y = self.get_var(sprite, next_dword(act, &mut cursor));
                    // `strcpy(buf, p); p += 32`: a 32-byte asset name.
                    let name = sjis_string(act, cursor, 32);
                    cursor = (cursor + 32).min(act.len());
                    self.events.push(MotEvent::Load {
                        name,
                        x,
                        y,
                        child: code == P_LOAD_CHILD,
                        sprite: index,
                    });
                    sprite.peek = cursor;
                }
                P_AWAIT => {
                    if self.children_alive(index) {
                        sprite.peek = at;
                        return;
                    }
                    sprite.time = self.now;
                    sprite.peek = cursor;
                }
                P_LINE => {
                    let style = act.get(cursor).copied().unwrap_or(0);
                    cursor += 1;
                    let target = next_dword(act, &mut cursor);
                    let from = self.get_var(sprite, next_dword(act, &mut cursor));
                    let to = self.get_var(sprite, next_dword(act, &mut cursor));
                    let duration = self.get_var(sprite, next_dword(act, &mut cursor)).max(1);
                    let elapsed = (self.now as i32 - sprite.time as i32).clamp(0, duration);
                    let f = elapsed as f32 / duration as f32;
                    let eased = match style {
                        1 => ease_out_pow(f),
                        2 => ease_in_pow(f),
                        _ => f,
                    };
                    let value = from as f32 + (to as f32 - from as f32) * eased;
                    self.set_var(sprite, target, value as i32);
                    sprite.peek = cursor;
                }
                P_KEY => {
                    let target = next_dword(act, &mut cursor);
                    let table = next_dword(act, &mut cursor).max(0) as usize;
                    let elapsed = self.now.saturating_sub(sprite.time);
                    let mut keys: Vec<(f32, f32)> = Vec::new();
                    let mut at = table;
                    for _ in 0..256 {
                        let Some(&mode) = act.get(at) else { break };
                        if mode >= 10 {
                            break;
                        }
                        let Some(time_at) = dword_at(act, at + 1) else { break };
                        let Some(param_at) = dword_at(act, at + 5) else { break };
                        let time = self.get_var(sprite, time_at as i32) as f32 / 1000.0;
                        let param = self.get_var(sprite, param_at as i32) as f32;
                        keys.push((time, param));
                        at += 9;
                    }
                    if !keys.is_empty() {
                        let value = keyframe_value(&keys, elapsed as f32 / 1000.0);
                        self.set_var(sprite, target, value as i32);
                    }
                    sprite.peek = cursor;
                }
                P_WAIT => {
                    let wait = self.get_var(sprite, next_dword(act, &mut cursor)).max(0);
                    sprite.time = sprite.time.saturating_add(wait as u32);
                    sprite.peek = cursor;
                    return;
                }
                P_JWAIT => {
                    let wait = self.get_var(sprite, next_dword(act, &mut cursor)).max(0);
                    let target = next_dword(act, &mut cursor).max(0) as usize;
                    let elapsed = self.now.saturating_sub(sprite.time);
                    if (elapsed as i32) < wait {
                        cursor = target;
                    } else {
                        sprite.time = sprite.time.saturating_add(wait as u32);
                    }
                    sprite.peek = cursor;
                    return;
                }
                P_JE | P_JNE | P_JL | P_JG | P_JGE | P_JLE => {
                    let left = self.get_var(sprite, next_dword(act, &mut cursor));
                    let right = self.get_var(sprite, next_dword(act, &mut cursor));
                    let target = next_dword(act, &mut cursor).max(0) as usize;
                    let taken = match code {
                        P_JE => left == right,
                        P_JNE => left != right,
                        P_JL => left < right,
                        P_JG => left > right,
                        P_JGE => left >= right,
                        _ => left <= right,
                    };
                    sprite.peek = if taken { target } else { cursor };
                }
                P_CALL => {
                    let target = next_dword(act, &mut cursor).max(0) as usize;
                    sprite.call_stack.push(cursor);
                    sprite.peek = target;
                }
                P_RET => {
                    sprite.peek = sprite.call_stack.pop().unwrap_or(act.len());
                }
                P_SET | P_ADD | P_SUB | P_MUL | P_DIV | P_MOD => {
                    let target = next_dword(act, &mut cursor);
                    let value = self.get_var(sprite, next_dword(act, &mut cursor));
                    let current = self.get_var(sprite, target);
                    let result = match code {
                        P_SET => value,
                        P_ADD => current.saturating_add(value),
                        P_SUB => current.saturating_sub(value),
                        P_MUL => current.saturating_mul(value),
                        P_DIV => {
                            if value == 0 {
                                current
                            } else {
                                current / value
                            }
                        }
                        _ => {
                            if value == 0 {
                                current
                            } else {
                                current % value
                            }
                        }
                    };
                    self.set_var(sprite, target, result);
                    sprite.peek = cursor;
                }
                P_ATAN | P_HYPOT | P_ROTATE => {
                    let target = next_dword(act, &mut cursor);
                    let a = self.get_var(sprite, next_dword(act, &mut cursor)) as f32;
                    let b = self.get_var(sprite, next_dword(act, &mut cursor)) as f32;
                    let value = match code {
                        P_ATAN => a.atan2(b).to_degrees() as i32 * 2048 / 180,
                        P_HYPOT => a.hypot(b) as i32,
                        _ => a.atan2(b).to_degrees() as i32 / 360 * 2048,
                    };
                    self.set_var(sprite, target, value);
                    sprite.peek = cursor;
                }
                P_RANDOM => {
                    let target = next_dword(act, &mut cursor);
                    let mut low = self.get_var(sprite, next_dword(act, &mut cursor));
                    let mut high = self.get_var(sprite, next_dword(act, &mut cursor));
                    if low > high {
                        std::mem::swap(&mut low, &mut high);
                    }
                    let span = (high as i64 - low as i64 + 1).max(1);
                    let roll = (self.next_random() as i64 & 0x7fff_ffff) % span;
                    self.set_var(sprite, target, (low as i64 + roll) as i32);
                    sprite.peek = cursor;
                }
                P_CLAMP => {
                    let target = next_dword(act, &mut cursor);
                    let low = self.get_var(sprite, next_dword(act, &mut cursor));
                    let high = self.get_var(sprite, next_dword(act, &mut cursor));
                    let current = self.get_var(sprite, target);
                    self.set_var(sprite, target, current.clamp(low.min(high), high.max(low)));
                    sprite.peek = cursor;
                }
                P_MIN | P_MAX => {
                    let target = next_dword(act, &mut cursor);
                    let value = self.get_var(sprite, next_dword(act, &mut cursor));
                    let current = self.get_var(sprite, target);
                    let result = if code == P_MIN {
                        current.min(value)
                    } else {
                        current.max(value)
                    };
                    self.set_var(sprite, target, result);
                    sprite.peek = cursor;
                }
                P_SE => {
                    // `play_frame_sound_num`: the operand is a literal, and the
                    // asset stem is `eff%03d` (`eff%d` from 1000 on).
                    let number = next_dword(act, &mut cursor);
                    let name = if number < 1000 {
                        format!("eff{number:03}")
                    } else {
                        format!("eff{number}")
                    };
                    let channel = self.next_frame_track();
                    let pan = self.pan;
                    self.events.push(MotEvent::Sound {
                        channel,
                        name,
                        volume: 100,
                        looped: false,
                        fade_ms: 0,
                        pan,
                    });
                    sprite.peek = cursor;
                }
                P_SE_PLAY => {
                    let slot = self.get_var(sprite, next_dword(act, &mut cursor));
                    let volume = self.get_var(sprite, next_dword(act, &mut cursor)).clamp(0, 100) as u8;
                    let name = sjis_string(act, cursor, 32);
                    cursor = (cursor + 32).min(act.len());
                    // `if(sa->se[arg1]) stop_frame_sound(sa->se[arg1] - 1, 0)`.
                    self.stop_se(sprite, slot, 0);
                    let channel = self.next_frame_track();
                    if let Some(entry) = usize::try_from(slot)
                        .ok()
                        .and_then(|slot| sprite.se.get_mut(slot))
                    {
                        *entry = channel + 1;
                    }
                    let pan = self.pan;
                    self.events.push(MotEvent::Sound {
                        channel,
                        name,
                        volume,
                        looped: false,
                        fade_ms: 0,
                        pan,
                    });
                    sprite.peek = cursor;
                }
                P_SE_STOP => {
                    let slot = self.get_var(sprite, next_dword(act, &mut cursor));
                    let fade = self.get_var(sprite, next_dword(act, &mut cursor)).max(0) as u32;
                    self.stop_se(sprite, slot, fade);
                    sprite.peek = cursor;
                }
                P_VO_PLAY => {
                    let id = self.get_var(sprite, next_dword(act, &mut cursor));
                    let volume = self.get_var(sprite, next_dword(act, &mut cursor)).clamp(0, 100) as u8;
                    self.events.push(MotEvent::Voice {
                        id,
                        volume,
                        stop: false,
                    });
                    sprite.peek = cursor;
                }
                P_VO_STOP => {
                    let id = self.get_var(sprite, next_dword(act, &mut cursor));
                    self.events.push(MotEvent::Voice {
                        id,
                        volume: 0,
                        stop: true,
                    });
                    sprite.peek = cursor;
                }
                P_FILL => {
                    let pat = self.get_var(sprite, next_dword(act, &mut cursor));
                    let color = self.get_var(sprite, next_dword(act, &mut cursor));
                    if let Some(pattern) = self.pattern(pat) {
                        self.fill_page(pattern, color);
                    }
                    sprite.peek = cursor;
                }
                P_COPY | P_BLEND => {
                    let dst = self.get_var(sprite, next_dword(act, &mut cursor));
                    let x = self.get_var(sprite, next_dword(act, &mut cursor));
                    let y = self.get_var(sprite, next_dword(act, &mut cursor));
                    let src = self.get_var(sprite, next_dword(act, &mut cursor));
                    if let (Some(dst), Some(src)) = (self.pattern(dst), self.pattern(src)) {
                        // `bm.mode = bmp1->mode & 0xff; bm.level = 255`.
                        let blend = (code == P_BLEND).then(|| {
                            (
                                self.mot
                                    .bmps
                                    .get(src.bmp as usize)
                                    .map(|bmp| bmp.mode & 0xff)
                                    .unwrap_or(BLT_NORMAL),
                                255,
                            )
                        });
                        self.copy_page(dst, src, x, y, blend);
                    }
                    sprite.peek = cursor;
                }
                P_TEXT => {
                    let pat = self.get_var(sprite, next_dword(act, &mut cursor));
                    let x = self.get_var(sprite, next_dword(act, &mut cursor));
                    let y = self.get_var(sprite, next_dword(act, &mut cursor));
                    let text = sjis_string(act, cursor, 64);
                    cursor = (cursor + 64).min(act.len());
                    // `init_font(20, 0xffffffff, 0, 0)` then `draw_text`: the
                    // host owns the bitmap font, so it draws this one.
                    if let Some(pattern) = self.pattern(pat) {
                        self.events.push(MotEvent::Text {
                            bmp: pattern.bmp,
                            x,
                            y,
                            text,
                        });
                    }
                    sprite.peek = cursor;
                }
                P_CALLBACK => {
                    if sprite.callback {
                        if let Some(callback) = &mut self.callback {
                            callback(self.id);
                        }
                        // `(*sa->callback)(sa)`.
                        self.events.push(MotEvent::Callback {
                            id: self.id,
                            sprite: index,
                        });
                    }
                    sprite.peek = cursor;
                }
                other => {
                    if !self.warned {
                        self.warned = true;
                        log::warn!("MOT: unsupported opcode {other} at {at}, ending the sprite");
                    }
                    sprite.exit = true;
                    return;
                }
            }
        }
        log::warn!("MOT: sprite {index} exceeded the step budget at {}", sprite.peek);
        sprite.exit = true;
    }

    /// Collect the sprites in draw order and blit them onto `canvas`.
    ///
    /// `origin` is the root anchor (screen center for a full-screen animation),
    /// `scale` scales the whole animation around it, and `level` fades every
    /// sprite, which is what `anime_opaque` on the root does natively.
    pub fn draw_into(&self, canvas: &mut Canvas, origin: (f32, f32), scale: f32, level: u8) {
        self.draw_into_transformed(canvas, origin, scale, scale, 0.0, level);
    }

    /// Draw the animation with independent zoom on each axis and an extra
    /// rotation of the whole root, which is what an ADV layer applies
    /// (`anime_scale(anm, zx, zy)` and `anime_rotate(anm, rot)` of
    /// `adv/view.inc`). `rotate` is in radians, added to each sprite's own
    /// `sp_chg_rot` turn.
    pub fn draw_into_transformed(
        &self,
        canvas: &mut Canvas,
        origin: (f32, f32),
        scale_x: f32,
        scale_y: f32,
        rotate: f32,
        level: u8,
    ) {
        if level == 0 || self.sprites.is_empty() {
            return;
        }
        let mut draws: Vec<SpriteDraw> = Vec::new();
        self.collect(0, origin, scale_x, scale_y, rotate, level, &mut draws);
        for draw in draws {
            let additive = draw.mode == BLT_ADD;
            if draw.rotate != 0.0 {
                canvas.draw_image_region_rotated(
                    draw.image,
                    draw.src,
                    draw.dst,
                    draw.rotate,
                    draw.level,
                    additive,
                );
            } else if additive {
                canvas.draw_image_region_add(draw.image, draw.src, draw.dst, draw.level);
            } else {
                canvas.draw_image_region(draw.image, draw.src, draw.dst, draw.level);
            }
        }
    }

    fn collect<'a>(
        &'a self,
        index: usize,
        parent_anchor: (f32, f32),
        scale_x: f32,
        scale_y: f32,
        extra_rot: f32,
        root_level: u8,
        out: &mut Vec<SpriteDraw<'a>>,
    ) {
        let Some(sprite) = self.sprites.get(index) else {
            return;
        };
        let anchor = match sprite.parent {
            Some(_) => (
                parent_anchor.0 + sprite.x as f32 * scale_x,
                parent_anchor.1 + sprite.y as f32 * scale_y,
            ),
            None => parent_anchor,
        };
        if !sprite.exit && sprite.visible && sprite.level > 0 {
            if let Some(entry) = usize::try_from(sprite.pattern)
                .ok()
                .and_then(|pattern| self.mot.patterns.get(pattern))
            {
                if let Some(image) = self.surface(entry.bmp) {
                    let zoom_x = sprite.zoom_x as f32 / 65536.0 * scale_x;
                    let zoom_y = sprite.zoom_y as f32 / 65536.0 * scale_y;
                    let width = entry.width() as f32;
                    let height = entry.height() as f32;
                    if width > 0.0 && height > 0.0 && zoom_x > 0.0 && zoom_y > 0.0 {
                        let level = (sprite.level as u32 * root_level as u32 / 255) as u8;
                        let mode = self
                            .mot
                            .bmps
                            .get(entry.bmp as usize)
                            .map(|bmp| bmp.mode)
                            .unwrap_or(BLT_BLEND);
                        out.push(SpriteDraw {
                            image,
                            src: Rect {
                                x: entry.left as f32,
                                y: entry.top as f32,
                                width,
                                height,
                            },
                            dst: Rect {
                                x: anchor.0 - entry.cx as f32 * zoom_x,
                                y: anchor.1 - entry.cy as f32 * zoom_y,
                                width: width * zoom_x,
                                height: height * zoom_y,
                            },
                            // `sp_chg_rot` is 0..2047 over a full turn.
                            rotate: sprite.rotate as f32 * std::f32::consts::TAU / 2048.0
                                + extra_rot,
                            level,
                            mode,
                        });
                    }
                }
            }
        }
        for child in 0..self.sprites.len() {
            if self.sprites[child].parent == Some(index) {
                self.collect(child, anchor, scale_x, scale_y, extra_rot, root_level, out);
            }
        }
    }
}

/// NUL-terminated Shift-JIS string of at most `len` bytes of the script.
fn sjis_string(act: &[u8], at: usize, len: usize) -> String {
    let end = at + len.min(act.len().saturating_sub(at));
    let record = act.get(at..end).unwrap_or(&[]);
    let end = record.iter().position(|byte| *byte == 0).unwrap_or(record.len());
    encoding_rs::SHIFT_JIS.decode(&record[..end]).0.into_owned()
}

/// Size written in a `F_BLANK` bitmap name, i.e. `get_token` over `1280x720`.
fn blank_size(name: &str) -> Option<(u32, u32)> {
    let trimmed = name.trim();
    let split = trimmed.find(['x', 'X', '*', ','])?;
    let width: u32 = trimmed[..split].trim().parse().ok()?;
    let rest = &trimmed[split + 1..];
    let end = rest
        .find(|ch: char| !ch.is_ascii_digit())
        .unwrap_or(rest.len());
    let height: u32 = rest[..end].parse().ok()?;
    (width > 0 && height > 0).then_some((width, height))
}

/// `gcopy` of one pixel with the sprite blend mode.
fn blend_pixel(dst: &mut [u8], src: &[u8], blend: Option<(u16, u8)>) {
    let (mode, level) = blend.unwrap_or((BLT_NORMAL, 255));
    let alpha = src[3] as u32 * level as u32 / 255;
    if alpha == 0 {
        return;
    }
    match mode {
        BLT_ADD => {
            for channel in 0..3 {
                let add = src[channel] as u32 * alpha / 255;
                dst[channel] = (dst[channel] as u32 + add).min(255) as u8;
            }
        }
        BLT_MUL => {
            for channel in 0..3 {
                let mixed = dst[channel] as u32 * src[channel] as u32 / 255;
                dst[channel] = ((dst[channel] as u32 * (255 - alpha) + mixed * alpha) / 255) as u8;
            }
        }
        _ => {
            for channel in 0..3 {
                dst[channel] = ((src[channel] as u32 * alpha
                    + dst[channel] as u32 * (255 - alpha))
                    / 255) as u8;
            }
        }
    }
    dst[3] = (alpha + dst[3] as u32 * (255 - alpha) / 255).min(255) as u8;
}

fn next_dword(act: &[u8], cursor: &mut usize) -> i32 {
    let value = dword_at(act, *cursor)
        .map(|raw| raw as i32)
        .unwrap_or(0);
    *cursor = (*cursor + 4).min(act.len());
    value
}

/// `ease_out_pow` of the native math library, used by `LINE` style 1.
///
/// The engine ships the call sites but the built-in body lives in the native
/// executable, so the standard fast-start cubic is used.
fn ease_out_pow(f: f32) -> f32 {
    // `ease_out_pow` of `misc/game.c`: `1 - pow(1 - p, 2.0f)`.
    let inverse = 1.0 - f.clamp(0.0, 1.0);
    1.0 - inverse * inverse
}

/// `ease_in_pow` of `misc/game.c`: `pow(p, 2.0f)`.
fn ease_in_pow(f: f32) -> f32 {
    let f = f.clamp(0.0, 1.0);
    f * f
}

/// Interpolate a keyframe table (`kf_getkey` with `KF_TCB`, the mode the title
/// MOT uses). Catmull-Rom through the keys, clamped at both ends.
fn keyframe_value(keys: &[(f32, f32)], time: f32) -> f32 {
    let Some(first) = keys.first().copied() else {
        return 0.0;
    };
    if keys.len() == 1 || time <= first.0 {
        return first.1;
    }
    let last = keys[keys.len() - 1];
    if time >= last.0 {
        return last.1;
    }
    let mut index = 0;
    while index + 1 < keys.len() && time >= keys[index + 1].0 {
        index += 1;
    }
    let (t1, p1) = keys[index];
    let (t2, p2) = keys[index + 1];
    let span = (t2 - t1).max(1e-6);
    let s = ((time - t1) / span).clamp(0.0, 1.0);
    let (t0, p0) = if index > 0 { keys[index - 1] } else { (t1, p1) };
    let (t3, p3) = if index + 2 < keys.len() {
        keys[index + 2]
    } else {
        (t2, p2)
    };
    let m1 = if t2 - t0 > 0.0 {
        (p2 - p0) / (t2 - t0)
    } else {
        0.0
    };
    let m2 = if t3 - t1 > 0.0 {
        (p3 - p1) / (t3 - t1)
    } else {
        0.0
    };
    let s2 = s * s;
    let s3 = s2 * s;
    let h00 = 2.0 * s3 - 3.0 * s2 + 1.0;
    let h10 = s3 - 2.0 * s2 + s;
    let h01 = -2.0 * s3 + 3.0 * s2;
    let h11 = s3 - s2;
    h00 * p1 + h10 * span * m1 + h01 * p2 + h11 * span * m2
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build(bmps: &[(&str, u16)], patterns: &[(u16, [i32; 4], [i32; 2])], act: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&MOT_VER_1.to_le_bytes());
        out.extend_from_slice(&(bmps.len() as u32).to_le_bytes());
        out.extend_from_slice(&(patterns.len() as u32).to_le_bytes());
        out.extend_from_slice(&(act.len() as u32).to_le_bytes());
        for (name, mode) in bmps {
            let mut record = [0u8; 34];
            record[..name.len()].copy_from_slice(name.as_bytes());
            record[32..34].copy_from_slice(&mode.to_le_bytes());
            out.extend_from_slice(&record);
        }
        for (bmp, rect, center) in patterns {
            out.extend_from_slice(&bmp.to_le_bytes());
            for value in rect.iter().chain(center.iter()) {
                out.extend_from_slice(&value.to_le_bytes());
            }
        }
        out.extend_from_slice(act);
        out
    }

    #[test]
    fn parses_header_bitmaps_and_patterns() {
        let data = build(
            &[("bg\\0\\bg_title_base01", BLT_BLEND)],
            &[(0, [0, 0, 1280, 720], [640, 360])],
            &[P_ENDM],
        );
        let mot = Mot::parse(&data).expect("parsed");
        assert_eq!(mot.bmps.len(), 1);
        assert_eq!(mot.bmps[0].file, "bg\\0\\bg_title_base01");
        assert_eq!(mot.bmps[0].mode, BLT_BLEND);
        assert_eq!(mot.patterns[0].width(), 1280);
        assert_eq!(mot.patterns[0].cy, 360);
        assert_eq!(mot.image_name(0).as_deref(), Some("bg_title_base01.png"));
    }

    #[test]
    fn reject_non_mot_data() {
        assert!(Mot::parse(b"acp\0").is_err());
    }

    /// An ADV layer scales each axis on its own (`anime_scale(anm, zx, zy)`),
    /// so the drawn sprite keeps the layer's x and y zoom apart.
    #[test]
    fn transformed_draw_scales_each_axis_around_the_root() {
        let mut act = Vec::new();
        act.push(P_SET);
        act.extend_from_slice(&R_DISP.to_le_bytes());
        act.extend_from_slice(&1i32.to_le_bytes());
        // The root has to stay alive: `ENDM` retires it and its sprites.
        act.push(P_WAIT);
        act.extend_from_slice(&1000i32.to_le_bytes());
        let mot = Arc::new(
            Mot::parse(&build(
                &[("a", BLT_BLEND)],
                &[(0, [0, 0, 8, 8], [4, 4])],
                &act,
            ))
            .unwrap(),
        );
        let image = Arc::new(Image {
            width: 8,
            height: 8,
            pixels: vec![255; 8 * 8 * 4],
        });
        let mut player = MotPlayer::new(mot, vec![Some(image)]);
        player.advance(16);
        let mut canvas = Canvas::new(40, 40);
        player.draw_into_transformed(&mut canvas, (20.0, 20.0), 2.0, 1.0, 0.0, 255);
        let covered = |x: usize, y: usize| canvas.pixels[(y * 40 + x) * 4 + 3] > 0;
        // `cx` / `cy` are 4, so the 8x8 pattern covers x 20-8..20+8 and
        // y 20-4..20+4 after the uneven zoom.
        assert!(covered(12, 16), "the left half of the widened sprite is drawn");
        assert!(covered(27, 23), "the right half is drawn");
        assert!(!covered(11, 20), "nothing lies left of the widened sprite");
        assert!(!covered(20, 15), "the y zoom stays one pixel per source pixel");
    }

    #[test]
    fn script_shows_the_root_and_ends() {
        let mut act = Vec::new();
        act.push(P_SET);
        act.extend_from_slice(&R_DISP.to_le_bytes());
        act.extend_from_slice(&1i32.to_le_bytes());
        act.push(P_ENDM);
        let mot = Arc::new(Mot::parse(&build(&[("a", BLT_BLEND)], &[(0, [0, 0, 8, 8], [4, 4])], &act)).unwrap());
        let mut player = MotPlayer::new(mot, vec![None]);
        player.advance(16);
        assert!(player.sprites[0].visible, "SET R_DISP 1 shows the root");
        assert!(player.sprites[0].exit, "ENDM ends the root script");
    }

    #[test]
    fn wait_holds_the_script_on_its_clock() {
        let mut act = Vec::new();
        act.push(P_SET);
        act.extend_from_slice(&R_DISP.to_le_bytes());
        act.extend_from_slice(&1i32.to_le_bytes());
        act.push(P_WAIT);
        act.extend_from_slice(&100i32.to_le_bytes());
        act.push(P_SET);
        act.extend_from_slice(&R_LV.to_le_bytes());
        act.extend_from_slice(&128i32.to_le_bytes());
        act.push(P_ENDM);
        let mot = Arc::new(Mot::parse(&build(&[("a", BLT_BLEND)], &[(0, [0, 0, 8, 8], [4, 4])], &act)).unwrap());
        let mut player = MotPlayer::new(mot, vec![None]);
        player.advance(50);
        assert_eq!(player.sprites[0].level, 255);
        player.advance(60);
        assert_eq!(player.sprites[0].level, 128);
    }

    #[test]
    fn child_inherits_the_parent_pattern_and_clock() {
        let mut act = Vec::new();
        // Parent: spawn a child at offset 18, then wait (children die with
        // their parent, so the parent has to stay alive).
        act.push(P_CHILD);
        act.extend_from_slice(&0i32.to_le_bytes());
        act.extend_from_slice(&0i32.to_le_bytes());
        act.extend_from_slice(&18i32.to_le_bytes());
        act.push(P_WAIT);
        act.extend_from_slice(&1000i32.to_le_bytes());
        assert_eq!(act.len(), 18);
        // Child: dim itself, wait, then end (so it outlives its parent).
        act.push(P_SET);
        act.extend_from_slice(&R_LV.to_le_bytes());
        act.extend_from_slice(&64i32.to_le_bytes());
        act.push(P_WAIT);
        act.extend_from_slice(&100i32.to_le_bytes());
        act.push(P_ENDM);
        let mot = Arc::new(Mot::parse(&build(&[("a", BLT_BLEND)], &[(0, [0, 0, 8, 8], [4, 4])], &act)).unwrap());
        let mut player = MotPlayer::new(mot, vec![None]);
        player.advance(16);
        assert_eq!(player.sprites.len(), 2, "the child was spawned");
        assert_eq!(player.sprites[1].parent, Some(0));
        assert_eq!(player.sprites[1].level, 64);
    }

    fn script_events(act: &[u8]) -> (MotPlayer, Vec<MotEvent>) {
        let mot = Arc::new(
            Mot::parse(&build(&[("a", BLT_BLEND)], &[(0, [0, 0, 8, 8], [4, 4])], act)).unwrap(),
        );
        let mut player = MotPlayer::new(mot, vec![None]);
        player.advance(16);
        let events = player.take_events();
        (player, events)
    }

    /// `P_SE` plays `eff%03d` on the next frame sound channel and keeps the
    /// script in step (the next instruction still runs).
    #[test]
    fn se_plays_a_numbered_frame_sound_and_continues() {
        let mut act = Vec::new();
        act.push(P_SE);
        act.extend_from_slice(&42i32.to_le_bytes());
        act.push(P_SET);
        act.extend_from_slice(&R_LV.to_le_bytes());
        act.extend_from_slice(&77i32.to_le_bytes());
        act.push(P_ENDM);
        let (player, events) = script_events(&act);
        assert!(player.sprites[0].exit, "ENDM was reached after P_SE");
        assert_eq!(player.sprites[0].level, 77, "the instruction after P_SE ran");
        assert_eq!(
            events,
            vec![MotEvent::Sound {
                channel: 0,
                name: "eff042".to_string(),
                volume: 100,
                looped: false,
                fade_ms: 0,
                pan: None,
            }]
        );
    }

    /// `P_SE_PLAY` names its asset, keeps one channel per `sa->se[]` slot, and
    /// `P_SE_STOP` reads both of its operands.
    #[test]
    fn se_play_and_se_stop_use_the_sprite_channels() {
        let mut act = Vec::new();
        act.push(P_SE_PLAY);
        act.extend_from_slice(&0i32.to_le_bytes()); // channel 0
        act.extend_from_slice(&80i32.to_le_bytes()); // volume
        let mut name = [0u8; 32];
        name[..6].copy_from_slice(b"se_001");
        act.extend_from_slice(&name);
        act.push(P_SE_PLAY);
        act.extend_from_slice(&0i32.to_le_bytes()); // reuse channel 0
        act.extend_from_slice(&50i32.to_le_bytes());
        act.extend_from_slice(&name);
        act.push(P_SE_STOP);
        act.extend_from_slice(&0i32.to_le_bytes());
        act.extend_from_slice(&300i32.to_le_bytes());
        act.push(P_SET);
        act.extend_from_slice(&R_LV.to_le_bytes());
        act.extend_from_slice(&9i32.to_le_bytes());
        act.push(P_ENDM);
        let (player, events) = script_events(&act);
        assert_eq!(player.sprites[0].level, 9, "P_SE_STOP consumed both operands");
        assert_eq!(events.len(), 4, "two plays and two stops: {events:?}");
        assert!(matches!(&events[0], MotEvent::Sound { channel: 0, name, volume: 80, .. } if name == "se_001"));
        // The second play of slot 0 stops the sound it replaces.
        assert_eq!(events[1], MotEvent::StopSound { channel: 0, fade_ms: 0 });
        assert!(matches!(&events[2], MotEvent::Sound { channel: 1, volume: 50, .. }));
        // The final P_SE_STOP reads the channel and the fade time; the slot is
        // already empty afterwards, so a further stop emits nothing.
        assert_eq!(events[3], MotEvent::StopSound { channel: 1, fade_ms: 300 });
    }

    /// `P_VO_PLAY` / `P_VO_STOP` reach the host as voice requests.
    #[test]
    fn voice_opcodes_reach_the_host() {
        let mut act = Vec::new();
        act.push(P_VO_PLAY);
        act.extend_from_slice(&(1i32 << 16 | 3).to_le_bytes());
        act.extend_from_slice(&90i32.to_le_bytes());
        act.push(P_VO_STOP);
        act.extend_from_slice(&(1i32 << 16 | 3).to_le_bytes());
        act.push(P_ENDM);
        let (_, events) = script_events(&act);
        assert_eq!(
            events,
            vec![
                MotEvent::Voice { id: 65539, volume: 90, stop: false },
                MotEvent::Voice { id: 65539, volume: 0, stop: true },
            ]
        );
    }

    /// `P_FILL` clears the pattern rectangle of a `F_BLANK` page, and the
    /// sprite draws from that page.
    #[test]
    fn fill_paints_a_blank_page() {
        let mut act = Vec::new();
        act.push(P_SET);
        act.extend_from_slice(&R_DISP.to_le_bytes());
        act.extend_from_slice(&1i32.to_le_bytes());
        act.push(P_FILL);
        act.extend_from_slice(&0i32.to_le_bytes()); // pattern 0
        act.extend_from_slice(&(0x80ff_0000u32 as i32).to_le_bytes()); // ARGB red, half alpha
        act.push(P_WAIT);
        act.extend_from_slice(&1000i32.to_le_bytes());
        let mot = Arc::new(
            Mot::parse(&build(
                &[("8x8", BLT_BLEND | F_BLANK)],
                &[(0, [0, 0, 8, 8], [4, 4])],
                &act,
            ))
            .unwrap(),
        );
        let mut player = MotPlayer::new(mot, vec![None]);
        player.advance(16);
        let page = player.page(0).expect("the blank page exists");
        assert_eq!((page.width, page.height), (8, 8));
        assert_eq!(&page.pixels[..4], &[255, 0, 0, 128]);
        let mut canvas = Canvas::new(20, 20);
        player.draw_into(&mut canvas, (10.0, 10.0), 1.0, 255);
        let at = ((10 * 20 + 10) * 4) as usize;
        assert!(canvas.pixels[at] > 0, "the sprite draws the painted page");
    }

    /// `P_COPY` copies a pattern of the source bitmap into the destination
    /// page, clipped to the destination pattern rectangle, and `P_BLEND`
    /// applies the source blend mode.
    #[test]
    fn copy_and_blend_draw_onto_a_page() {
        let image = Arc::new(Image {
            width: 8,
            height: 8,
            pixels: vec![255; 8 * 8 * 4],
        });
        let mut act = Vec::new();
        act.push(P_COPY);
        act.extend_from_slice(&1i32.to_le_bytes()); // dst pattern 1
        act.extend_from_slice(&2i32.to_le_bytes()); // x
        act.extend_from_slice(&3i32.to_le_bytes()); // y
        act.extend_from_slice(&0i32.to_le_bytes()); // src pattern 0
        act.push(P_BLEND);
        act.extend_from_slice(&1i32.to_le_bytes());
        act.extend_from_slice(&0i32.to_le_bytes());
        act.extend_from_slice(&0i32.to_le_bytes());
        act.extend_from_slice(&0i32.to_le_bytes());
        act.push(P_ENDM);
        let mot = Arc::new(
            Mot::parse(&build(
                &[("a", BLT_ADD), ("8x8", BLT_ADD | F_BLANK)],
                &[
                    (0, [0, 0, 4, 4], [2, 2]),
                    (1, [0, 0, 8, 8], [4, 4]),
                ],
                &act,
            ))
            .unwrap(),
        );
        let mut player = MotPlayer::new(mot, vec![Some(image), None]);
        player.advance(16);
        let page = player.page(1).expect("page");
        let pixel = |x: usize, y: usize| {
            let at = (y * 8 + x) * 4;
            page.pixels[at..at + 4].to_vec()
        };
        // The 4x4 source landed at (2,3); x = 6 is outside the 8 px page.
        assert_eq!(pixel(2, 3), vec![255, 255, 255, 255]);
        assert_eq!(pixel(5, 6), vec![255, 255, 255, 255]);
        // The additive blend at (0,0) adds white onto white and stays opaque.
        assert_eq!(pixel(0, 0), vec![255, 255, 255, 255]);
        assert_eq!(pixel(7, 7), vec![0, 0, 0, 0]);
    }

    /// `P_TEXT` hands its string and position to the host, which owns the
    /// bitmap font.
    #[test]
    fn text_is_handed_to_the_host() {
        let mut act = Vec::new();
        act.push(P_TEXT);
        act.extend_from_slice(&0i32.to_le_bytes());
        act.extend_from_slice(&10i32.to_le_bytes());
        act.extend_from_slice(&20i32.to_le_bytes());
        let mut text = [0u8; 64];
        text[..3].copy_from_slice(b"abc");
        act.extend_from_slice(&text);
        act.push(P_SET);
        act.extend_from_slice(&R_LV.to_le_bytes());
        act.extend_from_slice(&5i32.to_le_bytes());
        act.push(P_ENDM);
        let (player, events) = script_events(&act);
        assert_eq!(player.sprites[0].level, 5, "the 64-byte string was skipped");
        assert_eq!(
            events,
            vec![MotEvent::Text { bmp: 0, x: 10, y: 20, text: "abc".to_string() }]
        );
    }

    /// `P_CALLBACK` runs the installed hook once per sprite and reports it.
    #[test]
    fn callback_runs_the_installed_hook() {
        let mut act = Vec::new();
        act.push(P_CALLBACK);
        act.push(P_WAIT);
        act.extend_from_slice(&100i32.to_le_bytes());
        let mot = Arc::new(
            Mot::parse(&build(&[("a", BLT_BLEND)], &[(0, [0, 0, 8, 8], [4, 4])], &act)).unwrap(),
        );
        let mut player = MotPlayer::new(mot, vec![None]);
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        player.set_id(7);
        player.set_callback(Box::new(move |id| sink.lock().unwrap().push(id)));
        player.advance(16);
        assert_eq!(*seen.lock().unwrap(), vec![7]);
        assert_eq!(player.take_events(), vec![MotEvent::Callback { id: 7, sprite: 0 }]);
    }

    /// `P_LOAD_NEW` hands the nested animation name to the host and stays in
    /// step with the script.
    #[test]
    fn load_new_hands_the_name_to_the_host() {
        let mut act = Vec::new();
        act.push(P_LOAD_NEW);
        act.extend_from_slice(&5i32.to_le_bytes());
        act.extend_from_slice(&6i32.to_le_bytes());
        let mut name = [0u8; 32];
        name[..8].copy_from_slice(b"sub.mot\0");
        act.extend_from_slice(&name);
        act.push(P_SET);
        act.extend_from_slice(&R_LV.to_le_bytes());
        act.extend_from_slice(&11i32.to_le_bytes());
        act.push(P_ENDM);
        let (player, events) = script_events(&act);
        assert_eq!(player.sprites[0].level, 11);
        assert_eq!(
            events,
            vec![MotEvent::Load {
                name: "sub.mot".to_string(),
                x: 5,
                y: 6,
                child: false,
                sprite: 0
            }]
        );
    }

    #[test]
    fn blank_size_reads_the_bitmap_name() {
        assert_eq!(blank_size("1280x720"), Some((1280, 720)));
        assert_eq!(blank_size("64*32"), Some((64, 32)));
        assert_eq!(blank_size("logo"), None);
    }

    #[test]
    fn keyframes_ramp_up_and_back_down() {
        let keys = [(0.0, 0.0), (0.5, 255.0), (1.0, 0.0)];
        assert_eq!(keyframe_value(&keys, 0.0), 0.0);
        assert!((keyframe_value(&keys, 0.5) - 255.0).abs() < 0.5);
        assert!(keyframe_value(&keys, 1.0).abs() < 0.5);
        let rising = keyframe_value(&keys, 0.25);
        assert!(rising > 0.0 && rising < 255.0);
        assert!(keyframe_value(&keys, 0.75) > 0.0);
    }
}
