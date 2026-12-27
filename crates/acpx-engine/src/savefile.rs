//! Native save-image format (`sys\file.c` and the `save_game_data` /
//! `load_game_data` pair of `global.c`).
//!
//! A save file is three records back to back:
//!
//! ```text
//! [SAVEDATA image][u32 crc32 of the image][FILE_PREVIEW_W*FILE_PREVIEW_H RGB565 rows]
//! ```
//!
//! `SAVEDATA` is the plain-old-data struct of `global.h`. The native reader
//! (`load_game_data`) rejects a file whose `version` dword is not
//! [`SAVE_FILE_VERSION`] or whose crc32 does not match the image, so the
//! layout below must match the MSVC x86 default packing of the original
//! exactly (`#pragma pack` is never used; the largest member alignment is 4).
//! [`SaveImage::SIZE`] pins the resulting byte count.
//!
//! The port writes and reads this image directly, so saves produced here load
//! in the native engine and vice versa. Fields the port does not model
//! (scene-replay snapshots, name variables) round-trip as zeros.

use crate::raster::{Canvas, Image};

/// `SAVE_FILE_VERSION` of `global.h`.
pub const SAVE_FILE_VERSION: u32 = 0;
/// `FILE_PREVIEW_W` of `global.h`.
pub const FILE_PREVIEW_W: usize = 154;
/// `FILE_PREVIEW_H` of `global.h`.
pub const FILE_PREVIEW_H: usize = 86;
/// Bytes of one 16 bpp preview row.
pub const PREVIEW_ROW_BYTES: usize = FILE_PREVIEW_W * 2;
/// Bytes of the whole preview block (`FILE_PREVIEW_W*FILE_PREVIEW_H*2`).
pub const PREVIEW_BYTES: usize = FILE_PREVIEW_W * FILE_PREVIEW_H * 2;

/// `NSAVE_MAX` of `global.h`: normal save slots.
pub const NSAVE_MAX: usize = 200;
/// `QSAVE_MAX` of `global.h`: quick save slots.
pub const QSAVE_MAX: usize = 10;
/// `ASAVE_MAX` of `global.h`: auto save slots.
pub const ASAVE_MAX: usize = 1;
/// `SAVE_MAX` of `global.h`.
pub const SAVE_MAX: usize = NSAVE_MAX + QSAVE_MAX + ASAVE_MAX;
/// `NSAVE_INDEX` of `global.h`.
pub const NSAVE_INDEX: usize = 0;
/// `QSAVE_INDEX` of `global.h`.
pub const QSAVE_INDEX: usize = NSAVE_MAX;
/// `ASAVE_INDEX` of `global.h`.
pub const ASAVE_INDEX: usize = NSAVE_MAX + QSAVE_MAX;

/// Size of the serialized `SAVEDATA` image, in bytes.
pub const SAVE_IMAGE_SIZE: usize = 3_903_056;

/// `SYSTEMTIME` fields the engine reads (`file_gettime`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SaveTime {
    pub year: u16,
    pub month: u16,
    pub day: u16,
    pub day_of_week: u16,
    pub hour: u16,
    pub minute: u16,
    pub second: u16,
    pub millisecond: u16,
}

impl SaveTime {
    /// Unix seconds this timestamp represents (UTC, the port's clock).
    pub fn to_unix_seconds(&self) -> u64 {
        let days = days_from_civil(i64::from(self.year), i32::from(self.month), i32::from(self.day));
        let day_seconds = u64::from(self.hour) * 3600
            + u64::from(self.minute) * 60
            + u64::from(self.second);
        (days.max(0) as u64) * 86_400 + day_seconds
    }

    /// `file_gettime`: the write time of a save file, as a UTC wall clock.
    pub fn from_unix_seconds(seconds: u64) -> Self {
        let days = (seconds / 86_400) as i64;
        let mut remaining = seconds % 86_400;
        let hour = (remaining / 3600) as u16;
        remaining %= 3600;
        let minute = (remaining / 60) as u16;
        let second = (remaining % 60) as u16;
        // 1970-01-01 was a Thursday (weekday 4 of the Windows SYSTEMTIME
        // numbering, Sunday = 0).
        let day_of_week = ((days + 4).rem_euclid(7)) as u16;
        let (year, month, day) = civil_from_days(days);
        Self {
            year: year as u16,
            month: month as u16,
            day: day as u16,
            day_of_week,
            hour,
            minute,
            second,
            millisecond: 0,
        }
    }

    /// `file_gettime` with the local wall clock the native screens show
    /// (`FileTimeToLocalSystemTime`). Falls back to UTC when the platform
    /// has no timezone database.
    pub fn from_unix_seconds_local(seconds: u64) -> Self {
        use time::OffsetDateTime;
        let local = OffsetDateTime::from_unix_timestamp(seconds as i64)
            .ok()
            .and_then(|utc| utc.checked_to_offset(time::UtcOffset::current_local_offset().ok()?));
        match local {
            Some(local) => {
                let (year, month, day) = {
                    let date = local.date();
                    (
                        i64::from(date.year()),
                        u32::from(u8::from(date.month())),
                        date.day(),
                    )
                };
                let day_of_week = i64::from(local.weekday().number_days_from_sunday());
                Self {
                    year: year.clamp(0, u16::MAX as i64) as u16,
                    month: month as u16,
                    day: day as u16,
                    day_of_week: day_of_week.min(u16::MAX as i64) as u16,
                    hour: u16::from(local.hour()),
                    minute: u16::from(local.minute()),
                    second: u16::from(local.second()),
                    millisecond: 0,
                }
            }
            None => Self::from_unix_seconds(seconds),
        }
    }

    /// `SYSTEMTIME` layout, kept for a future binary system-data writer.
    #[allow(dead_code)]
    fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.year.to_le_bytes());
        out.extend_from_slice(&self.month.to_le_bytes());
        out.extend_from_slice(&self.day.to_le_bytes());
        out.extend_from_slice(&self.day_of_week.to_le_bytes());
        out.extend_from_slice(&self.hour.to_le_bytes());
        out.extend_from_slice(&self.minute.to_le_bytes());
        out.extend_from_slice(&self.second.to_le_bytes());
        out.extend_from_slice(&self.millisecond.to_le_bytes());
    }

    #[allow(dead_code)]
    fn read(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 16 {
            return None;
        }
        let u16_at = |at: usize| u16::from_le_bytes([bytes[at], bytes[at + 1]]);
        Some(Self {
            year: u16_at(0),
            month: u16_at(2),
            day: u16_at(4),
            day_of_week: u16_at(6),
            hour: u16_at(8),
            minute: u16_at(10),
            second: u16_at(12),
            millisecond: u16_at(14),
        })
    }
}

/// Days since 1970-01-01 of a civil date (Howard Hinnant's algorithm).
fn days_from_civil(year: i64, month: i32, day: i32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + i64::from(doy);
    era * 146_097 + doe - 719_468
}

/// Civil date of days since 1970-01-01 (Howard Hinnant's algorithm).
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

/// `SNDINFO` of `global.h`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SndInfo {
    pub number: i32,
    pub begin_time: u32,
    pub volume: u32,
    pub effect: u32,
}

impl SndInfo {
    const SIZE: usize = 16;
}

/// `TXTINFO` of `global.h` (`TXT_VAL_MAX` 8, `SND_VOC_MAX` 8).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TxtInfo {
    pub scene: u32,
    pub name: u32,
    pub face: u32,
    pub param: u32,
    pub mess: u32,
    pub voc: [u32; 8],
    pub effect: u32,
    pub flag: u8,
    pub val: [i32; 8],
    pub dx: i32,
    pub dy: i32,
}

impl TxtInfo {
    const SIZE: usize = 100;
}

/// `SCR_VAR` of `misc/script.h`: one operand-stack slot.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ScrVar {
    /// `VT_INT` 0, `VT_FLOAT` 1, `VT_TEXT` 2, `VT_MESS` 3, `VT_ADDRESS` 4.
    pub kind: u8,
    pub value: u32,
}

impl ScrVar {
    const SIZE: usize = 8;
}

/// `SCR_ENV` of `misc/script.h` (`SCR_VAR_SIZE` 512 slots).
#[derive(Debug, Clone, PartialEq)]
pub struct ScrEnv {
    pub id: u32,
    pub ppc: u32,
    pub pc: u32,
    pub sp: u32,
    pub bp: u32,
    pub proc: u32,
    pub line: i32,
    pub code: u8,
    pub param: [i32; 8],
    pub param_count: i32,
    pub var: Vec<ScrVar>,
    pub ret: ScrVar,
}

impl ScrEnv {
    const VAR_SLOTS: usize = 512;
    const SIZE: usize = 4172;
}

/// `LAYINFO` of `global.h` (`CV_MAX` 6 parameters, 9 ints).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LayerInfo {
    pub id: i32,
    pub variation: i32,
    pub param: i32,
    pub x: i32,
    pub y: i32,
    pub zx: i32,
    pub zy: i32,
    pub rot: i32,
    pub opaque: i32,
}

impl LayerInfo {
    const SIZE: usize = 36;
}

/// `LAYEXT` of `global.h`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LayerExt {
    pub id: i32,
    pub x: i32,
    pub y: i32,
    pub scale: i32,
}

impl LayerExt {
    const SIZE: usize = 16;
}

/// `LAYPATH` of `global.h`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LayPath {
    pub def_flag: u8,
    pub rel_flag: u8,
    pub time: u32,
    pub param: [i32; 6],
}

impl LayPath {
    const SIZE: usize = 32;
}

/// `LAYOBJ` of `global.h` (`LAYEXT_MAX` 4, `LAYPATH_MAX` 64).
#[derive(Debug, Clone, PartialEq)]
pub struct LayObj {
    pub pri: u8,
    pub filter: u32,
    pub info: LayerInfo,
    pub ext: [LayerExt; 4],
    pub path: [LayPath; 64],
    pub path_count: i32,
}

impl LayObj {
    const SIZE: usize = 2160;
}

impl Default for LayObj {
    fn default() -> Self {
        Self {
            pri: 0,
            filter: 0,
            info: LayerInfo::default(),
            ext: [LayerExt::default(); 4],
            path: [LayPath::default(); 64],
            path_count: 0,
        }
    }
}

/// `GFXINFO` of `global.h` (`ADV_LAYER_MAX` 17, `PTCL_ARG_MAX` 11).
#[derive(Debug, Clone, PartialEq)]
pub struct GfxInfo {
    /// `POINT position[ADV_LAYER_MAX]`, `(x, y)` per layer. `POINT` carries
    /// 32-bit `LONG`s on Win32.
    pub position: Vec<(i32, i32)>,
    pub layer: Vec<LayObj>,
    pub ptcl_id: u8,
    pub ptcl_arg: [i32; 11],
}

impl GfxInfo {
    const LAYERS: usize = 17;
    const SIZE: usize = 36_904;
}

/// `SI_LAYOBJ` of `global.h`, the layer record the scene snapshots keep.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SiLayObj {
    pub pri: u8,
    pub filter: u32,
    pub info: LayerInfo,
}

impl SiLayObj {
    const SIZE: usize = 44;
}

/// `SI_GFXINFO` of `global.h`, the scene snapshot graphics block.
#[derive(Debug, Clone, PartialEq)]
pub struct SiGfxInfo {
    pub position: Vec<(i32, i32)>,
    pub layer: Vec<SiLayObj>,
    pub ptcl_id: u8,
    pub ptcl_arg: [i32; 11],
}

impl SiGfxInfo {
    const LAYERS: usize = 17;
    /// 17 POINTs + 17 `SI_LAYOBJ`s + the particle id and its arguments.
    const SIZE: usize = 932;
}

/// `SCEINFO` of `global.h`: one scene-replay snapshot.
#[derive(Debug, Clone, PartialEq)]
pub struct SceInfo {
    pub cg: SiGfxInfo,
    pub frame: u8,
    pub auto_play: u8,
    pub fx: [u16; 5],
    pub bgm: SndInfo,
    pub amb: SndInfo,
    pub se: Vec<SndInfo>,
    pub voc: Vec<SndInfo>,
    pub bgv: Vec<SndInfo>,
    pub scr_env: ScrEnv,
    pub var: [i32; 128],
    pub scene: [u8; 64],
    pub flag: [u8; 1024],
    pub scene_id: i32,
    pub menu_rec_id: i32,
}

impl SceInfo {
    /// Snapshot graphics, fx, sound infos, the script environment, the
    /// variable and flag banks and the two cursor dwords.
    const SIZE: usize = 7332;
    /// `int var[128]` of `SCEINFO`.
    pub const VAR_SLOTS: usize = 128;
}

/// The `SAVEDATA` struct of `global.h`, as the port models it.
#[derive(Debug, Clone, PartialEq)]
pub struct SaveImage {
    pub version: u32,
    /// Save title in Shift-JIS (`save_temp->title`, `proc_title`).
    pub title: Vec<u8>,
    /// Game mode the save was taken in (`MODE_ADV` 4 for story saves).
    pub mode: u8,
    /// `save_temp->menu`: 1 while a choice menu was open.
    pub menu: u8,
    pub cg: GfxInfo,
    /// `lsf_stat[256][256]`.
    pub lsf_stat: Vec<[u8; 256]>,
    pub text: TxtInfo,
    pub frame: u8,
    pub auto_play: u8,
    pub fx: [u16; 5],
    pub bgm: SndInfo,
    pub amb: SndInfo,
    pub se: Vec<SndInfo>,
    pub voc: Vec<SndInfo>,
    pub bgv: Vec<SndInfo>,
    pub log: Vec<TxtInfo>,
    pub log_count: u16,
    pub msg: Vec<TxtInfo>,
    pub msg_count: u16,
    pub msg_mode: u32,
    pub scr_env: ScrEnv,
    pub var: Vec<i32>,
    pub flag: [u8; 32],
    /// Name variables `name[NAME_MAX][128]` (Shift-JIS).
    pub name: Vec<[u8; 128]>,
    pub scene: [u8; 64],
    pub clear_count: u32,
    /// Play time in seconds (`save_data->play_time`).
    pub play_time: u32,
    pub restore: [u32; 2],
    pub scene_info: Vec<SceInfo>,
    pub scene_id: i32,
    pub menu_rec: Vec<i32>,
    pub menu_rec_id: i32,
    pub reserved: [u8; 2048],
}

impl Default for ScrEnv {
    fn default() -> Self {
        Self {
            var: vec![ScrVar::default(); ScrEnv::VAR_SLOTS],
            ..ScrEnv::empty()
        }
    }
}

impl ScrEnv {
    fn empty() -> Self {
        Self {
            id: 0,
            ppc: 0,
            pc: 0,
            sp: 0,
            bp: 0,
            proc: 0,
            line: 0,
            code: 0,
            param: [0; 8],
            param_count: 0,
            var: Vec::new(),
            ret: ScrVar::default(),
        }
    }
}

impl Default for GfxInfo {
    fn default() -> Self {
        Self {
            position: vec![(0, 0); Self::LAYERS],
            layer: vec![LayObj::default(); Self::LAYERS],
            ptcl_id: 0,
            ptcl_arg: [0; 11],
        }
    }
}

impl Default for SiGfxInfo {
    fn default() -> Self {
        Self {
            position: vec![(0, 0); Self::LAYERS],
            layer: vec![SiLayObj::default(); Self::LAYERS],
            ptcl_id: 0,
            ptcl_arg: [0; 11],
        }
    }
}

impl Default for SceInfo {
    fn default() -> Self {
        Self {
            se: vec![SndInfo::default(); 20],
            voc: vec![SndInfo::default(); 8],
            bgv: vec![SndInfo::default(); 8],
            var: [0; Self::VAR_SLOTS],
            ..SceInfo::empty()
        }
    }
}

impl SceInfo {
    fn empty() -> Self {
        Self {
            cg: SiGfxInfo::default(),
            frame: 0,
            auto_play: 0,
            fx: [0; 5],
            bgm: SndInfo::default(),
            amb: SndInfo::default(),
            se: Vec::new(),
            voc: Vec::new(),
            bgv: Vec::new(),
            scr_env: ScrEnv::default(),
            var: [0; Self::VAR_SLOTS],
            scene: [0; 64],
            flag: [0; 1024],
            scene_id: 0,
            menu_rec_id: 0,
        }
    }
}

impl SaveImage {
    /// `LSF` part-state rows (`lsf_stat[256]`).
    pub const LSF_IDS: usize = 256;
    /// `LVAR_MAX` scene variables.
    pub const VAR_SLOTS: usize = 1024;
    /// Backlog records (`ADV_LOG_MAX`).
    pub const LOG_MAX: usize = 256;
    /// Last messages of the current page (`ADV_MSG_MAX`).
    pub const MSG_MAX: usize = 16;
    /// Tracks of each bank (`SND_SE_MAX` / `SND_VOC_MAX` / `SND_BGV_MAX`).
    pub const SE_TRACKS: usize = 20;
    pub const VOC_TRACKS: usize = 8;
    pub const BGV_TRACKS: usize = 8;
    /// Scene-replay snapshots (`SCEINFO_MAX`).
    pub const SCENE_INFO_MAX: usize = 512;
    /// Menu history (`MENU_REC_MAX`).
    pub const MENU_REC_MAX: usize = 1024;
    /// Name variables (`NAME_MAX`).
    pub const NAME_MAX: usize = 32;

    /// A blank image of the shipped version.
    pub fn new() -> Self {
        Self {
            version: SAVE_FILE_VERSION,
            title: Vec::new(),
            cg: GfxInfo::default(),
            lsf_stat: vec![[0; 256]; Self::LSF_IDS],
            se: vec![SndInfo::default(); Self::SE_TRACKS],
            voc: vec![SndInfo::default(); Self::VOC_TRACKS],
            bgv: vec![SndInfo::default(); Self::BGV_TRACKS],
            log: vec![TxtInfo::default(); Self::LOG_MAX],
            msg: vec![TxtInfo::default(); Self::MSG_MAX],
            scr_env: ScrEnv::default(),
            var: vec![0; Self::VAR_SLOTS],
            name: vec![[0; 128]; Self::NAME_MAX],
            scene_info: vec![SceInfo::default(); Self::SCENE_INFO_MAX],
            menu_rec: vec![0; Self::MENU_REC_MAX],
            ..SaveImage::empty()
        }
    }

    fn empty() -> Self {
        Self {
            version: SAVE_FILE_VERSION,
            title: Vec::new(),
            mode: 0,
            menu: 0,
            cg: GfxInfo::default(),
            lsf_stat: Vec::new(),
            text: TxtInfo::default(),
            frame: 0,
            auto_play: 0,
            fx: [0; 5],
            bgm: SndInfo::default(),
            amb: SndInfo::default(),
            se: Vec::new(),
            voc: Vec::new(),
            bgv: Vec::new(),
            log: Vec::new(),
            log_count: 0,
            msg: Vec::new(),
            msg_count: 0,
            msg_mode: 0,
            scr_env: ScrEnv::default(),
            var: Vec::new(),
            flag: [0; 32],
            name: Vec::new(),
            scene: [0; 64],
            clear_count: 0,
            play_time: 0,
            restore: [0; 2],
            scene_info: Vec::new(),
            scene_id: 0,
            menu_rec: Vec::new(),
            menu_rec_id: 0,
            reserved: [0; 2048],
        }
    }

    /// Save title decoded from Shift-JIS, lossy on stray bytes.
    pub fn title_text(&self) -> String {
        let (text, _, _) = encoding_rs::SHIFT_JIS.decode(&self.title);
        text.trim_end_matches('\0').trim_end().to_owned()
    }

    /// Save title encoded to the fixed Shift-JIS field.
    pub fn set_title_text(&mut self, text: &str) {
        let (bytes, _, _) = encoding_rs::SHIFT_JIS.encode(text);
        self.title = bytes.into_owned();
        self.title.resize(64, 0);
    }

    /// Serialize the image with the native struct layout.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(SAVE_IMAGE_SIZE);
        let w = &mut out;
        w.extend_from_slice(&self.version.to_le_bytes());
        put_bytes(w, &self.title, 64);
        w.push(self.mode);
        w.push(self.menu);
        // padding to align the following POINT array
        put_padding(w, 2);
        self.cg.write(w);
        for row in self.lsf_stat.iter().take(Self::LSF_IDS) {
            put_bytes(w, row, 256);
        }
        self.text.write(w);
        w.push(self.frame);
        w.push(self.auto_play);
        // `fx` is u16, so it aligns right after `auto_play`.
        for value in self.fx {
            w.extend_from_slice(&value.to_le_bytes());
        }
        self.bgm.write(w);
        self.amb.write(w);
        for info in self.se.iter().take(Self::SE_TRACKS) {
            info.write(w);
        }
        for info in self.voc.iter().take(Self::VOC_TRACKS) {
            info.write(w);
        }
        for info in self.bgv.iter().take(Self::BGV_TRACKS) {
            info.write(w);
        }
        for info in self.log.iter().take(Self::LOG_MAX) {
            info.write(w);
        }
        w.extend_from_slice(&self.log_count.to_le_bytes());
        put_padding(w, 2);
        for info in self.msg.iter().take(Self::MSG_MAX) {
            info.write(w);
        }
        w.extend_from_slice(&self.msg_count.to_le_bytes());
        put_padding(w, 2);
        w.extend_from_slice(&self.msg_mode.to_le_bytes());
        self.scr_env.write(w);
        for value in self.var.iter().take(Self::VAR_SLOTS) {
            w.extend_from_slice(&value.to_le_bytes());
        }
        w.extend_from_slice(&self.flag);
        for name in self.name.iter().take(Self::NAME_MAX) {
            put_bytes(w, name, 128);
        }
        w.extend_from_slice(&self.scene);
        w.extend_from_slice(&self.clear_count.to_le_bytes());
        w.extend_from_slice(&self.play_time.to_le_bytes());
        for value in self.restore {
            w.extend_from_slice(&value.to_le_bytes());
        }
        for info in self.scene_info.iter().take(Self::SCENE_INFO_MAX) {
            info.write(w);
        }
        w.extend_from_slice(&self.scene_id.to_le_bytes());
        for value in self.menu_rec.iter().take(Self::MENU_REC_MAX) {
            w.extend_from_slice(&value.to_le_bytes());
        }
        w.extend_from_slice(&self.menu_rec_id.to_le_bytes());
        w.extend_from_slice(&self.reserved);
        out.resize(SAVE_IMAGE_SIZE, 0);
        out
    }

    /// Parse the image bytes; `None` when the buffer is short.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < SAVE_IMAGE_SIZE {
            return None;
        }
        let mut image = SaveImage::empty();
        let mut at = 0usize;
        macro_rules! u32_field {
            ($field:ident) => {{
                image.$field = u32::from_le_bytes(bytes[at..at + 4].try_into().ok()?);
                at += 4;
            }};
        }
        u32_field!(version);
        image.title = bytes[at..at + 64].to_vec();
        at += 64;
        image.mode = bytes[at];
        at += 1;
        image.menu = bytes[at];
        at += 1;
        at += 2; // padding
        image.cg = GfxInfo::read(&bytes[at..])?;
        at += GfxInfo::SIZE;
        image.lsf_stat = Vec::with_capacity(Self::LSF_IDS);
        for _ in 0..Self::LSF_IDS {
            let mut row = [0u8; 256];
            row.copy_from_slice(&bytes[at..at + 256]);
            at += 256;
            image.lsf_stat.push(row);
        }
        image.text = TxtInfo::read(&bytes[at..])?;
        at += TxtInfo::SIZE;
        image.frame = bytes[at];
        at += 1;
        image.auto_play = bytes[at];
        at += 1;
        // `fx` is u16, so it aligns right after `auto_play`.
        for index in 0..5 {
            image.fx[index] = u16::from_le_bytes(bytes[at..at + 2].try_into().ok()?);
            at += 2;
        }
        image.bgm = SndInfo::read(&bytes[at..])?;
        at += SndInfo::SIZE;
        image.amb = SndInfo::read(&bytes[at..])?;
        at += SndInfo::SIZE;
        for _ in 0..Self::SE_TRACKS {
            image.se.push(SndInfo::read(&bytes[at..])?);
            at += SndInfo::SIZE;
        }
        for _ in 0..Self::VOC_TRACKS {
            image.voc.push(SndInfo::read(&bytes[at..])?);
            at += SndInfo::SIZE;
        }
        for _ in 0..Self::BGV_TRACKS {
            image.bgv.push(SndInfo::read(&bytes[at..])?);
            at += SndInfo::SIZE;
        }
        for _ in 0..Self::LOG_MAX {
            image.log.push(TxtInfo::read(&bytes[at..])?);
            at += TxtInfo::SIZE;
        }
        image.log_count = u16::from_le_bytes(bytes[at..at + 2].try_into().ok()?);
        at += 2;
        at += 2; // padding
        for _ in 0..Self::MSG_MAX {
            image.msg.push(TxtInfo::read(&bytes[at..])?);
            at += TxtInfo::SIZE;
        }
        image.msg_count = u16::from_le_bytes(bytes[at..at + 2].try_into().ok()?);
        at += 2;
        at += 2; // padding
        u32_field!(msg_mode);
        image.scr_env = ScrEnv::read(&bytes[at..])?;
        at += ScrEnv::SIZE;
        for _ in 0..Self::VAR_SLOTS {
            image.var.push(i32::from_le_bytes(bytes[at..at + 4].try_into().ok()?));
            at += 4;
        }
        image.flag.copy_from_slice(&bytes[at..at + 32]);
        at += 32;
        for _ in 0..Self::NAME_MAX {
            let mut name = [0u8; 128];
            name.copy_from_slice(&bytes[at..at + 128]);
            at += 128;
            image.name.push(name);
        }
        image.scene.copy_from_slice(&bytes[at..at + 64]);
        at += 64;
        u32_field!(clear_count);
        u32_field!(play_time);
        for index in 0..2 {
            image.restore[index] = u32::from_le_bytes(bytes[at..at + 4].try_into().ok()?);
            at += 4;
        }
        for _ in 0..Self::SCENE_INFO_MAX {
            image.scene_info.push(SceInfo::read(&bytes[at..])?);
            at += SceInfo::SIZE;
        }
        image.scene_id = i32::from_le_bytes(bytes[at..at + 4].try_into().ok()?);
        at += 4;
        for _ in 0..Self::MENU_REC_MAX {
            image
                .menu_rec
                .push(i32::from_le_bytes(bytes[at..at + 4].try_into().ok()?));
            at += 4;
        }
        image.menu_rec_id = i32::from_le_bytes(bytes[at..at + 4].try_into().ok()?);
        at += 4;
        image.reserved.copy_from_slice(&bytes[at..at + 2048]);
        at += 2048;
        debug_assert_eq!(at, SAVE_IMAGE_SIZE);
        Some(image)
    }
}

fn read_u16(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn read_u32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([
        bytes[at],
        bytes[at + 1],
        bytes[at + 2],
        bytes[at + 3],
    ])
}

fn read_i32(bytes: &[u8], at: usize) -> i32 {
    i32::from_le_bytes([
        bytes[at],
        bytes[at + 1],
        bytes[at + 2],
        bytes[at + 3],
    ])
}

fn put_bytes(out: &mut Vec<u8>, source: &[u8], width: usize) {
    let mut chunk = [0u8; 2048];
    let len = source.len().min(width);
    chunk[..len].copy_from_slice(&source[..len]);
    out.extend_from_slice(&chunk[..width]);
}

fn put_padding(out: &mut Vec<u8>, count: usize) {
    out.extend(std::iter::repeat(0).take(count));
}

impl SndInfo {
    fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.number.to_le_bytes());
        out.extend_from_slice(&self.begin_time.to_le_bytes());
        out.extend_from_slice(&self.volume.to_le_bytes());
        out.extend_from_slice(&self.effect.to_le_bytes());
    }

    fn read(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < Self::SIZE {
            return None;
        }
        Some(Self {
            number: read_i32(bytes, 0),
            begin_time: read_u32(bytes, 4),
            volume: read_u32(bytes, 8),
            effect: read_u32(bytes, 12),
        })
    }
}

impl TxtInfo {
    fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.scene.to_le_bytes());
        out.extend_from_slice(&self.name.to_le_bytes());
        out.extend_from_slice(&self.face.to_le_bytes());
        out.extend_from_slice(&self.param.to_le_bytes());
        out.extend_from_slice(&self.mess.to_le_bytes());
        for value in self.voc {
            out.extend_from_slice(&value.to_le_bytes());
        }
        out.extend_from_slice(&self.effect.to_le_bytes());
        out.push(self.flag);
        put_padding(out, 3);
        for value in self.val {
            out.extend_from_slice(&value.to_le_bytes());
        }
        out.extend_from_slice(&self.dx.to_le_bytes());
        out.extend_from_slice(&self.dy.to_le_bytes());
    }

    fn read(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < Self::SIZE {
            return None;
        }
        let mut voc = [0u32; 8];
        for (index, value) in voc.iter_mut().enumerate() {
            *value = read_u32(bytes, 20 + index * 4);
        }
        let mut val = [0i32; 8];
        for (index, value) in val.iter_mut().enumerate() {
            *value = read_i32(bytes, 60 + index * 4);
        }
        Some(Self {
            scene: read_u32(bytes, 0),
            name: read_u32(bytes, 4),
            face: read_u32(bytes, 8),
            param: read_u32(bytes, 12),
            mess: read_u32(bytes, 16),
            voc,
            effect: read_u32(bytes, 52),
            flag: bytes[56],
            val,
            dx: read_i32(bytes, 92),
            dy: read_i32(bytes, 96),
        })
    }
}

impl ScrVar {
    fn write(&self, out: &mut Vec<u8>) {
        out.push(self.kind);
        put_padding(out, 3);
        out.extend_from_slice(&self.value.to_le_bytes());
    }

    fn read(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < Self::SIZE {
            return None;
        }
        Some(Self {
            kind: bytes[0],
            value: read_u32(bytes, 4),
        })
    }
}

impl ScrEnv {
    fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.id.to_le_bytes());
        out.extend_from_slice(&self.ppc.to_le_bytes());
        out.extend_from_slice(&self.pc.to_le_bytes());
        out.extend_from_slice(&self.sp.to_le_bytes());
        out.extend_from_slice(&self.bp.to_le_bytes());
        out.extend_from_slice(&self.proc.to_le_bytes());
        out.extend_from_slice(&self.line.to_le_bytes());
        out.push(self.code);
        put_padding(out, 3);
        for value in self.param {
            out.extend_from_slice(&value.to_le_bytes());
        }
        out.extend_from_slice(&self.param_count.to_le_bytes());
        for index in 0..Self::VAR_SLOTS {
            self.var.get(index).unwrap_or(&ScrVar::default()).write(out);
        }
        self.ret.write(out);
    }

    fn read(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < Self::SIZE {
            return None;
        }
        let mut var = Vec::with_capacity(Self::VAR_SLOTS);
        for index in 0..Self::VAR_SLOTS {
            var.push(ScrVar::read(&bytes[68 + index * 8..])?);
        }
        Some(Self {
            id: read_u32(bytes, 0),
            ppc: read_u32(bytes, 4),
            pc: read_u32(bytes, 8),
            sp: read_u32(bytes, 12),
            bp: read_u32(bytes, 16),
            proc: read_u32(bytes, 20),
            line: read_i32(bytes, 24),
            code: bytes[28],
            param: [
                read_i32(bytes, 32),
                read_i32(bytes, 36),
                read_i32(bytes, 40),
                read_i32(bytes, 44),
                read_i32(bytes, 48),
                read_i32(bytes, 52),
                read_i32(bytes, 56),
                read_i32(bytes, 60),
            ],
            param_count: read_i32(bytes, 64),
            var,
            ret: ScrVar::read(&bytes[68 + Self::VAR_SLOTS * 8..])?,
        })
    }
}

impl LayerInfo {
    fn write(&self, out: &mut Vec<u8>) {
        for value in [
            self.id, self.variation, self.param, self.x, self.y, self.zx, self.zy, self.rot,
            self.opaque,
        ] {
            out.extend_from_slice(&value.to_le_bytes());
        }
    }

    fn read(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < Self::SIZE {
            return None;
        }
        Some(Self {
            id: read_i32(bytes, 0),
            variation: read_i32(bytes, 4),
            param: read_i32(bytes, 8),
            x: read_i32(bytes, 12),
            y: read_i32(bytes, 16),
            zx: read_i32(bytes, 20),
            zy: read_i32(bytes, 24),
            rot: read_i32(bytes, 28),
            opaque: read_i32(bytes, 32),
        })
    }
}

impl LayerExt {
    fn write(&self, out: &mut Vec<u8>) {
        for value in [self.id, self.x, self.y, self.scale] {
            out.extend_from_slice(&value.to_le_bytes());
        }
    }

    fn read(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < Self::SIZE {
            return None;
        }
        Some(Self {
            id: read_i32(bytes, 0),
            x: read_i32(bytes, 4),
            y: read_i32(bytes, 8),
            scale: read_i32(bytes, 12),
        })
    }
}

impl LayPath {
    fn write(&self, out: &mut Vec<u8>) {
        out.push(self.def_flag);
        out.push(self.rel_flag);
        put_padding(out, 2);
        out.extend_from_slice(&self.time.to_le_bytes());
        for value in self.param {
            out.extend_from_slice(&value.to_le_bytes());
        }
    }

    fn read(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < Self::SIZE {
            return None;
        }
        let mut param = [0i32; 6];
        for (index, value) in param.iter_mut().enumerate() {
            *value = read_i32(bytes, 8 + index * 4);
        }
        Some(Self {
            def_flag: bytes[0],
            rel_flag: bytes[1],
            time: read_u32(bytes, 4),
            param,
        })
    }
}

impl LayObj {
    fn write(&self, out: &mut Vec<u8>) {
        out.push(self.pri);
        put_padding(out, 3);
        out.extend_from_slice(&self.filter.to_le_bytes());
        self.info.write(out);
        for ext in &self.ext {
            ext.write(out);
        }
        for path in &self.path {
            path.write(out);
        }
        out.extend_from_slice(&self.path_count.to_le_bytes());
    }

    fn read(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < Self::SIZE {
            return None;
        }
        let mut ext = [LayerExt::default(); 4];
        for (index, value) in ext.iter_mut().enumerate() {
            *value = LayerExt::read(&bytes[44 + index * LayerExt::SIZE..])?;
        }
        let mut path = [LayPath::default(); 64];
        for (index, value) in path.iter_mut().enumerate() {
            *value = LayPath::read(&bytes[44 + 4 * LayerExt::SIZE + index * LayPath::SIZE..])?;
        }
        Some(Self {
            pri: bytes[0],
            filter: read_u32(bytes, 4),
            info: LayerInfo::read(&bytes[8..])?,
            ext,
            path,
            path_count: read_i32(bytes, 44 + 4 * LayerExt::SIZE + 64 * LayPath::SIZE),
        })
    }
}

impl GfxInfo {
    fn write(&self, out: &mut Vec<u8>) {
        for index in 0..Self::LAYERS {
            let (x, y) = self.position.get(index).copied().unwrap_or((0, 0));
            out.extend_from_slice(&x.to_le_bytes());
            out.extend_from_slice(&y.to_le_bytes());
        }
        for index in 0..Self::LAYERS {
            self.layer
                .get(index)
                .unwrap_or(&LayObj::default())
                .write(out);
        }
        out.push(self.ptcl_id);
        put_padding(out, 3);
        for value in self.ptcl_arg {
            out.extend_from_slice(&value.to_le_bytes());
        }
    }

    fn read(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < Self::SIZE {
            return None;
        }
        let mut position = Vec::with_capacity(Self::LAYERS);
        for index in 0..Self::LAYERS {
            let at = index * 8;
            position.push((read_i32(bytes, at), read_i32(bytes, at + 4)));
        }
        let base = Self::LAYERS * 8;
        let mut layer = Vec::with_capacity(Self::LAYERS);
        for index in 0..Self::LAYERS {
            layer.push(LayObj::read(&bytes[base + index * LayObj::SIZE..])?);
        }
        let tail = base + Self::LAYERS * LayObj::SIZE;
        let mut ptcl_arg = [0i32; 11];
        for (index, value) in ptcl_arg.iter_mut().enumerate() {
            *value = read_i32(bytes, tail + 4 + index * 4);
        }
        Some(Self {
            position,
            layer,
            ptcl_id: bytes[tail],
            ptcl_arg,
        })
    }
}

impl SiLayObj {
    fn write(&self, out: &mut Vec<u8>) {
        out.push(self.pri);
        put_padding(out, 3);
        out.extend_from_slice(&self.filter.to_le_bytes());
        self.info.write(out);
    }

    fn read(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < Self::SIZE {
            return None;
        }
        Some(Self {
            pri: bytes[0],
            filter: read_u32(bytes, 4),
            info: LayerInfo::read(&bytes[8..])?,
        })
    }
}

impl SiGfxInfo {
    fn write(&self, out: &mut Vec<u8>) {
        for index in 0..Self::LAYERS {
            let (x, y) = self.position.get(index).copied().unwrap_or((0, 0));
            out.extend_from_slice(&x.to_le_bytes());
            out.extend_from_slice(&y.to_le_bytes());
        }
        for index in 0..Self::LAYERS {
            self.layer
                .get(index)
                .unwrap_or(&SiLayObj::default())
                .write(out);
        }
        out.push(self.ptcl_id);
        put_padding(out, 3);
        for value in self.ptcl_arg {
            out.extend_from_slice(&value.to_le_bytes());
        }
    }

    fn read(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < Self::SIZE {
            return None;
        }
        let mut position = Vec::with_capacity(Self::LAYERS);
        for index in 0..Self::LAYERS {
            let at = index * 8;
            position.push((read_i32(bytes, at), read_i32(bytes, at + 4)));
        }
        let base = Self::LAYERS * 8;
        let mut layer = Vec::with_capacity(Self::LAYERS);
        for index in 0..Self::LAYERS {
            layer.push(SiLayObj::read(&bytes[base + index * SiLayObj::SIZE..])?);
        }
        let tail = base + Self::LAYERS * SiLayObj::SIZE;
        let mut ptcl_arg = [0i32; 11];
        for (index, value) in ptcl_arg.iter_mut().enumerate() {
            *value = read_i32(bytes, tail + 4 + index * 4);
        }
        Some(Self {
            position,
            layer,
            ptcl_id: bytes[tail],
            ptcl_arg,
        })
    }
}

impl SceInfo {
    fn write(&self, out: &mut Vec<u8>) {
        self.cg.write(out);
        out.push(self.frame);
        out.push(self.auto_play);
        for value in self.fx {
            out.extend_from_slice(&value.to_le_bytes());
        }
        self.bgm.write(out);
        self.amb.write(out);
        for info in self.se.iter().take(20) {
            info.write(out);
        }
        for info in self.voc.iter().take(8) {
            info.write(out);
        }
        for info in self.bgv.iter().take(8) {
            info.write(out);
        }
        self.scr_env.write(out);
        for value in self.var {
            out.extend_from_slice(&value.to_le_bytes());
        }
        out.extend_from_slice(&self.scene);
        out.extend_from_slice(&self.flag);
        out.extend_from_slice(&self.scene_id.to_le_bytes());
        out.extend_from_slice(&self.menu_rec_id.to_le_bytes());
    }

    fn read(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < Self::SIZE {
            return None;
        }
        let mut fx = [0u16; 5];
        for (index, value) in fx.iter_mut().enumerate() {
            *value = read_u16(bytes, SiGfxInfo::SIZE + 2 + index * 2);
        }
        let sound_base = SiGfxInfo::SIZE + 12;
        let mut se = Vec::with_capacity(20);
        for index in 0..20 {
            se.push(SndInfo::read(&bytes[sound_base + 32 + index * 16..])?);
        }
        let voc_base = sound_base + 32 + 20 * 16;
        let mut voc = Vec::with_capacity(8);
        for index in 0..8 {
            voc.push(SndInfo::read(&bytes[voc_base + index * 16..])?);
        }
        let bgv_base = voc_base + 8 * 16;
        let mut bgv = Vec::with_capacity(8);
        for index in 0..8 {
            bgv.push(SndInfo::read(&bytes[bgv_base + index * 16..])?);
        }
        let env_base = bgv_base + 8 * 16;
        let scr_env = ScrEnv::read(&bytes[env_base..])?;
        let var_base = env_base + ScrEnv::SIZE;
        let mut var = [0i32; Self::VAR_SLOTS];
        for (index, value) in var.iter_mut().enumerate() {
            *value = read_i32(bytes, var_base + index * 4);
        }
        let scene_base = var_base + Self::VAR_SLOTS * 4;
        let mut scene = [0u8; 64];
        scene.copy_from_slice(&bytes[scene_base..scene_base + 64]);
        let flag_base = scene_base + 64;
        let mut flag = [0u8; 1024];
        flag.copy_from_slice(&bytes[flag_base..flag_base + 1024]);
        let tail = flag_base + 1024;
        Some(Self {
            cg: SiGfxInfo::read(bytes)?,
            frame: bytes[SiGfxInfo::SIZE],
            auto_play: bytes[SiGfxInfo::SIZE + 1],
            fx,
            bgm: SndInfo::read(&bytes[sound_base..])?,
            amb: SndInfo::read(&bytes[sound_base + 16..])?,
            se,
            voc,
            bgv,
            scr_env,
            var,
            scene,
            flag,
            scene_id: read_i32(bytes, tail),
            menu_rec_id: read_i32(bytes, tail + 4),
        })
    }
}

/// CRC-32 (IEEE 802.3, reflected, the zlib table of `crc32`).
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

/// The preview thumbnail of `save_game_data`: `gresize` of the captured game
/// screen down to `FILE_PREVIEW_W` x `FILE_PREVIEW_H`, stored as RGB565 rows
/// top-down (`gi.pixel + (gi.height-1)*gi.pitch` of the bottom-up DIB).
pub fn preview_from_canvas(canvas: &Canvas) -> Vec<u8> {
    let width = canvas.width as usize;
    let height = canvas.height as usize;
    let pixels = &canvas.pixels;
    let mut out = Vec::with_capacity(PREVIEW_BYTES);
    for row in 0..FILE_PREVIEW_H {
        let source_y = row * height / FILE_PREVIEW_H;
        for column in 0..FILE_PREVIEW_W {
            let source_x = column * width / FILE_PREVIEW_W;
            let at = (source_y * width + source_x) * 4;
            let r = u32::from(pixels[at]);
            let g = u32::from(pixels[at + 1]);
            let b = u32::from(pixels[at + 2]);
            let value = ((r >> 3) << 11) | ((g >> 2) << 5) | (b >> 3);
            out.extend_from_slice(&(value as u16).to_le_bytes());
        }
    }
    out
}

/// Decode a preview block into an RGBA image for the file tabs and the
/// popup's quick-load strip.
pub fn preview_to_image(bytes: &[u8]) -> Option<Image> {
    if bytes.len() < PREVIEW_BYTES {
        return None;
    }
    let mut rgba = Vec::with_capacity(FILE_PREVIEW_W * FILE_PREVIEW_H * 4);
    for index in 0..FILE_PREVIEW_W * FILE_PREVIEW_H {
        let value = u16::from_le_bytes([bytes[index * 2], bytes[index * 2 + 1]]);
        let r = ((value >> 11) & 0x1f) as u8;
        let g = ((value >> 5) & 0x3f) as u8;
        let b = (value & 0x1f) as u8;
        rgba.push((r << 3) | (r >> 2));
        rgba.push((g << 2) | (g >> 4));
        rgba.push((b << 3) | (b >> 2));
        rgba.push(255);
    }
    Some(Image {
        width: FILE_PREVIEW_W as u32,
        height: FILE_PREVIEW_H as u32,
        pixels: rgba,
    })
}

/// One save record of `update_file` / `load_game_data`: the image, its crc and
/// the preview block.
#[derive(Debug, Clone)]
pub struct SaveRecord {
    pub image: SaveImage,
    pub preview: Vec<u8>,
}

impl SaveRecord {
    /// Serialize a whole save file (`save_game_data`).
    pub fn to_bytes(&self) -> Vec<u8> {
        let image = self.image.to_bytes();
        let mut out = Vec::with_capacity(image.len() + 4 + self.preview.len());
        out.extend_from_slice(&image);
        out.extend_from_slice(&crc32(&image).to_le_bytes());
        out.extend_from_slice(&self.preview);
        out
    }

    /// Parse a save file the way `load_game_data` does: version check, crc
    /// check, then the preview block. Returns the native failure codes as
    /// `Err(-1 missing)` / `Err(-2 corrupted)` mirrors.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, LoadSaveError> {
        if bytes.len() < SAVE_IMAGE_SIZE + 4 {
            return Err(LoadSaveError::Missing);
        }
        let image = &bytes[..SAVE_IMAGE_SIZE];
        let stored_crc = u32::from_le_bytes(
            bytes[SAVE_IMAGE_SIZE..SAVE_IMAGE_SIZE + 4]
                .try_into()
                .map_err(|_| LoadSaveError::Corrupted)?,
        );
        if stored_crc != crc32(image) {
            return Err(LoadSaveError::Corrupted);
        }
        let parsed = SaveImage::from_bytes(image).ok_or(LoadSaveError::Corrupted)?;
        if parsed.version != SAVE_FILE_VERSION {
            return Err(LoadSaveError::Corrupted);
        }
        Ok(Self {
            image: parsed,
            preview: bytes[SAVE_IMAGE_SIZE + 4..].to_vec(),
        })
    }
}

/// `load_game_data` result codes: `-1` missing, `-2` corrupted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadSaveError {
    Missing,
    Corrupted,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `crc32` of the standard test vector.
    #[test]
    fn crc32_matches_the_reference_vector() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0);
    }

    /// The serialized image has the size the native `sizeof(SAVEDATA)`
    /// computes to: MSVC x86 default packing, largest member alignment 4.
    #[test]
    fn image_serializes_to_the_native_struct_size() {
        let image = SaveImage::new();
        assert_eq!(image.to_bytes().len(), SAVE_IMAGE_SIZE);
        assert_eq!(SAVE_IMAGE_SIZE, 3_903_056);
    }

    /// Selected field offsets of the layout arithmetic.
    #[test]
    fn field_offsets_follow_the_struct_layout() {
        let mut image = SaveImage::new();
        image.version = SAVE_FILE_VERSION;
        image.set_title_text("廃村少女");
        image.mode = 4;
        image.menu = 0;
        image.lsf_stat[7][12] = 3;
        image.text.mess = 0x1234;
        image.var[6] = 12; // VAR_DAY
        image.var[7] = 3; // VAR_ROUTE
        image.clear_count = 2;

        let bytes = image.to_bytes();
        let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        assert_eq!(u32_at(0), 0); // version
        let parsed = SaveImage::from_bytes(&bytes).unwrap();
        assert_eq!(parsed.title_text(), "廃村少女");
        assert_eq!(bytes[68], 4); // mode
        assert_eq!(bytes[69], 0); // menu
        // GFXINFO starts at 72 (POINT alignment); layers at 72 + 17*8.
        let layer_base = 72 + 17 * 8;
        assert_eq!(bytes[layer_base], 0); // layer[0].pri
        // lsf_stat starts at 72 + 36904.
        let lsf_base = 72 + 36_904;
        assert_eq!(bytes[lsf_base + 7 * 256 + 12], 3);
        // TXTINFO text at lsf_base + 65536, mess at +16.
        let text_base = lsf_base + 65_536;
        assert_eq!(u32_at(text_base + 16), 0x1234);
        // var[LVAR_MAX] after SCR_ENV: text, frame+auto, fx, sound infos,
        // the log, the message block and the script environment.
        let var_base = text_base + 100 + 2 + 10 + 608 + 25_600 + 4 + 1_600 + 4 + 4 + 4172;
        assert_eq!(u32_at(var_base + 6 * 4) as i32, 12);
        assert_eq!(u32_at(var_base + 7 * 4) as i32, 3);
    }

    /// Round trip of a populated image.
    #[test]
    fn image_round_trips() {
        let mut image = SaveImage::new();
        image.set_title_text("第一章　夜");
        image.mode = 4;
        image.frame = 1;
        image.auto_play = 2;
        image.fx = [1, 2, 3, 4, 5];
        image.cg.position[0] = (640, 360);
        image.cg.layer[1].info.id = 12345;
        image.cg.layer[1].info.x = -32;
        image.cg.layer[1].info.opaque = 100;
        image.cg.layer[1].path[0] = LayPath {
            def_flag: 0b0101,
            rel_flag: 1,
            time: 300,
            param: [1, 2, 3, 4, 5, 6],
        };
        image.cg.layer[1].path_count = 1;
        image.lsf_stat[255][255] = 9;
        image.text.name = 4;
        image.text.voc = [7, 0, 0, 0, 0, 0, 0, 0];
        image.text.flag = 3;
        image.text.val = [1, 2, 0, 0, 0, 0, 0, 0];
        image.log[0] = image.text.clone();
        image.log_count = 1;
        image.scr_env.id = 24;
        image.scr_env.pc = 3066;
        image.scr_env.sp = 3;
        image.scr_env.var[0] = ScrVar {
            kind: 0,
            value: 42,
        };
        image.scr_env.var[1] = ScrVar {
            kind: 2,
            value: 24 * 4096 + 5,
        };
        image.var[VAR_INDEX_DAY] = 3;
        image.flag[1] = 7;
        image.scene[3] = 0x80;
        image.clear_count = 5;
        image.play_time = 3600;
        image.menu_rec[0] = 1;
        image.menu_rec[1] = 2;
        image.menu_rec_id = 2;

        let bytes = image.to_bytes();
        let parsed = SaveImage::from_bytes(&bytes).unwrap();
        assert_eq!(parsed.version, image.version);
        assert_eq!(parsed.title, image.title);
        assert_eq!(parsed.mode, image.mode);
        assert_eq!(parsed.frame, image.frame);
        assert_eq!(parsed.auto_play, image.auto_play);
        assert_eq!(parsed.fx, image.fx);
        assert_eq!(parsed.cg.position[0], image.cg.position[0]);
        assert_eq!(parsed.cg.layer[1].info.id, 12345);
        assert_eq!(parsed.cg.layer[1].info.x, -32);
        assert_eq!(parsed.cg.layer[1].info.opaque, 100);
        assert_eq!(parsed.cg.layer[1].path_count, 1);
        assert_eq!(parsed.cg.layer[1].path[0].param, [1, 2, 3, 4, 5, 6]);
        assert_eq!(parsed.cg.layer[1].path[0].time, 300);
        assert_eq!(parsed.lsf_stat[255][255], 9);
        assert_eq!(parsed.text.name, 4);
        assert_eq!(parsed.text.voc[0], 7);
        assert_eq!(parsed.text.flag, 3);
        assert_eq!(parsed.text.val[..2], [1, 2]);
        assert_eq!(parsed.log_count, 1);
        assert_eq!(parsed.log[0].mess, image.log[0].mess);
        assert_eq!(parsed.scr_env.id, 24);
        assert_eq!(parsed.scr_env.pc, 3066);
        assert_eq!(parsed.scr_env.sp, 3);
        assert_eq!(parsed.scr_env.var[0].value, 42);
        assert_eq!(parsed.scr_env.var[1].kind, 2);
        assert_eq!(parsed.scr_env.var[1].value, 24 * 4096 + 5);
        assert_eq!(parsed.var[VAR_INDEX_DAY], 3);
        assert_eq!(parsed.flag[1], 7);
        assert_eq!(parsed.scene[3], 0x80);
        assert_eq!(parsed.clear_count, 5);
        assert_eq!(parsed.play_time, 3600);
        assert_eq!(parsed.menu_rec_id, 2);
        assert_eq!(&parsed.menu_rec[..2], &[1, 2]);
    }

    /// The record framing: version check, crc check, preview block.
    #[test]
    fn record_round_trips_and_rejects_corruption() {
        let image = SaveImage::new();
        let preview = vec![0xEEu8; PREVIEW_BYTES];
        let record = SaveRecord {
            image,
            preview: preview.clone(),
        };
        let bytes = record.to_bytes();
        assert_eq!(bytes.len(), SAVE_IMAGE_SIZE + 4 + PREVIEW_BYTES);

        let parsed = SaveRecord::from_bytes(&bytes).unwrap();
        assert_eq!(parsed.image.version, SAVE_FILE_VERSION);
        assert_eq!(parsed.image.scr_env.var.len(), 512);
        assert_eq!(parsed.image.scene_info.len(), 512);
        assert_eq!(parsed.preview, preview);

        // A flipped image byte fails the crc like the native reader.
        let mut corrupt = bytes.clone();
        corrupt[100] ^= 0xFF;
        assert_eq!(
            SaveRecord::from_bytes(&corrupt).unwrap_err(),
            LoadSaveError::Corrupted
        );
        // A wrong version is rejected too.
        let mut wrong_version = bytes.clone();
        wrong_version[0] = 1;
        // keep the crc consistent so the version branch is what fails
        let crc = crc32(&wrong_version[..SAVE_IMAGE_SIZE]).to_le_bytes();
        wrong_version[SAVE_IMAGE_SIZE..SAVE_IMAGE_SIZE + 4].copy_from_slice(&crc);
        assert_eq!(
            SaveRecord::from_bytes(&wrong_version).unwrap_err(),
            LoadSaveError::Corrupted
        );
        // Truncated files read as missing.
        assert_eq!(
            SaveRecord::from_bytes(&bytes[..SAVE_IMAGE_SIZE]).unwrap_err(),
            LoadSaveError::Missing
        );
    }

    /// The preview block decodes back to RGBA.
    #[test]
    fn preview_round_trips() {
        let mut canvas = Canvas::new(1280, 720);
        canvas.clear([0xFF, 0x80, 0x40, 0xFF]);
        let bytes = preview_from_canvas(&canvas);
        assert_eq!(bytes.len(), PREVIEW_BYTES);
        let image = preview_to_image(&bytes).unwrap();
        assert_eq!(image.width, FILE_PREVIEW_W as u32);
        assert_eq!(image.height, FILE_PREVIEW_H as u32);
        let pixel = image.pixel(10, 10);
        // RGB565 loses the low bits of each channel.
        assert_eq!(pixel[0], 0xFF);
        assert!((i32::from(pixel[1]) - 0x80).abs() <= 4);
        assert!((i32::from(pixel[2]) - 0x40).abs() <= 8);
        assert_eq!(pixel[3], 255);
    }

    /// `SaveTime` mirrors the wall clock the file mtimes carry.
    #[test]
    fn save_time_round_trips() {
        // 2026-12-02 12:34:56 UTC
        let seconds: u64 = 1_796_214_896;
        let time = SaveTime::from_unix_seconds(seconds);
        assert_eq!(time.year, 2026);
        assert_eq!(time.month, 12);
        assert_eq!(time.day, 2);
        assert_eq!(time.hour, 12);
        assert_eq!(time.minute, 34);
        assert_eq!(time.second, 56);
        assert_eq!(time.to_unix_seconds(), seconds);
    }

    /// Slot index to file name mapping of `get_save_path`.
    #[test]
    fn slot_names_follow_get_save_path() {
        assert_eq!(
            crate::save_state::SaveKind::file_name(0).unwrap(),
            "save_001.dat"
        );
        assert_eq!(
            crate::save_state::SaveKind::file_name(199).unwrap(),
            "save_200.dat"
        );
        assert_eq!(
            crate::save_state::SaveKind::file_name(200).unwrap(),
            "quick_save_001.dat"
        );
        assert_eq!(
            crate::save_state::SaveKind::file_name(209).unwrap(),
            "quick_save_010.dat"
        );
        assert_eq!(
            crate::save_state::SaveKind::file_name(210).unwrap(),
            "auto_save_001.dat"
        );
        assert!(crate::save_state::SaveKind::file_name(211).is_none());
    }
}

/// `VAR_DAY` of `global.h`, used by the file tabs.
#[allow(dead_code)]
const VAR_INDEX_DAY: usize = 6;
