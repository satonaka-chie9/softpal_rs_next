//! Native persistent system data (`save/game_data.sys`, `SYSTEMDATA`).
//!
//! `main.c` loads the whole struct with `sysfile()` and rejects it when
//! `version != SYSTEM_FILE_VERSION` (0). `global.c save_system_data()` writes
//! `sizeof(SYSTEMDATA)` bytes in the MSVC x86 layout of `global.h`. The port
//! keeps the same fixed-size image so saves, gallery unlocks, clear flags and
//! configuration stay compatible with the native engine.
//!
//! Unknown or not yet modelled regions (read-text bits, favorite voices, the
//! title character block) are preserved byte-for-byte from an existing file
//! when the port rewrites the image.

use std::path::Path;

use anyhow::Result;

use crate::config_screen::{ConfigSettings, AUD_MAX, CHAR_MAX};
use crate::script::VMState;

/// `sizeof(SYSTEMDATA)` on MSVC x86 (`global.h`).
pub const SYSTEM_DATA_SIZE: usize = 457_416;
/// Native file name inside `<save_path>/save/`.
pub const SYSTEM_FILE: &str = "game_data.sys";
/// `SYSTEM_FILE_VERSION` of this build.
pub const SYSTEM_VERSION: u32 = 0;

const OFF_VERSION: usize = 0;
const OFF_SYS_EFFECT: usize = 8;
const OFF_SYS_CONFIRM: usize = 12;
const OFF_SYS_NOTICE: usize = 16;
const OFF_SYS_QUICK_RETURN: usize = 17;
const OFF_SYS_MOUSE_HIDE: usize = 18;
const OFF_SYS_MOUSE_ASSIST: usize = 19;
const OFF_SYS_MOUSE_ASSIGN: usize = 20;
const OFF_TXT_TEXT_SPEED: usize = 21;
const OFF_TXT_FRAME_LEVEL: usize = 22;
const OFF_TXT_READ_COLOR: usize = 24;
const OFF_TXT_SKIP_SPEED: usize = 29;
const OFF_TXT_SKIP_TEXT: usize = 30;
const OFF_TXT_SKIP_MENU: usize = 31;
const OFF_TXT_AUTO_MENU: usize = 32;
const OFF_TXT_AUTO_SPEED: usize = 33;
const OFF_SND_MASTER: usize = 34;
const OFF_SND_SOUND: usize = 36;
const OFF_SND_VOICE: usize = 50;
const OFF_SND_VOICE_CUT: usize = 114;
const OFF_OPEN_NAME: usize = 116;
const OFF_OPEN_BG: usize = 262_264;
const OFF_OPEN_EV: usize = 262_776;
const OFF_OPEN_ST: usize = 263_288;
const OFF_OPEN_SCENE: usize = 271_480;
const OFF_OPEN_BGM: usize = 271_608;
const OFF_OPEN_MOVIE: usize = 271_736;
const OFF_OPEN_CREDIT: usize = 271_737;
const OFF_FILE_LOCK: usize = 271_994;
const OFF_BOOT_COUNT: usize = 272_080;
const OFF_GAME_CLEAR: usize = 272_084;
const OFF_VAR: usize = 272_092;
const OFF_OPEN_TEXT: usize = 120;
const OPEN_TEXT_LEN: usize = 512 * 4096 / 8;
const OFF_OPEN_BG_LEN: usize = 512;
const OFF_OPEN_EV_LEN: usize = 512;
const OFF_OPEN_ST_LEN: usize = 8192;
const OPEN_SCENE_LEN: usize = 128;
const OPEN_BGM_LEN: usize = 128;
const FILE_LOCK_LEN: usize = 32;
const GVAR_MAX: usize = 128;
const SND_VOICE_MAX: usize = 32;

/// One `SYSTEMDATA` image.
#[derive(Debug, Clone)]
pub struct SystemData {
    bytes: Vec<u8>,
}

impl SystemData {
    /// A fresh image with `init_system_data()` defaults of `global.c`.
    pub fn new_native() -> Self {
        let mut data = Self {
            bytes: vec![0; SYSTEM_DATA_SIZE],
        };
        data.put_u32(OFF_VERSION, SYSTEM_VERSION);
        data.bytes[OFF_SYS_EFFECT] = 1;
        data.put_u32(OFF_SYS_CONFIRM, u32::MAX);
        data.bytes[OFF_SYS_NOTICE] = 1;
        data.bytes[OFF_TXT_TEXT_SPEED] = 75;
        data.bytes[OFF_TXT_FRAME_LEVEL] = 60;
        data.bytes[OFF_TXT_FRAME_LEVEL + 1] = 40;
        data.put_u32(OFF_TXT_READ_COLOR, 0x80ff_bf9e);
        data.bytes[OFF_TXT_SKIP_TEXT] = 1;
        data.bytes[OFF_TXT_AUTO_SPEED] = 75;
        data.bytes[OFF_SND_MASTER] = 1;
        data.bytes[OFF_SND_MASTER + 1] = 100;
        for index in 0..AUD_MAX {
            data.bytes[OFF_SND_SOUND + index * 2] = 1;
            data.bytes[OFF_SND_SOUND + index * 2 + 1] = 80;
        }
        for index in 0..SND_VOICE_MAX {
            data.bytes[OFF_SND_VOICE + index * 2] = 1;
            data.bytes[OFF_SND_VOICE + index * 2 + 1] = 100;
        }
        data.bytes[OFF_SND_VOICE_CUT] = 1;
        data.apply_config(&ConfigSettings::default());
        // `main.c`: `system->open_name |= 0x0000ffff;`.
        data.bytes[OFF_SYS_EFFECT] = 1;
        data
    }

    /// Read `game_data.sys`, accepting only a full-size image of version 0.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != SYSTEM_DATA_SIZE {
            return None;
        }
        let mut data = Self {
            bytes: bytes.to_vec(),
        };
        if data.u32(OFF_VERSION) != SYSTEM_VERSION {
            return None;
        }
        Some(data)
    }

    /// Load `<save_dir>/game_data.sys`, if it exists and is valid.
    pub fn load(path: &Path) -> Option<Self> {
        let bytes = std::fs::read(path).ok()?;
        Self::from_bytes(&bytes)
    }

    /// Write the image to disk, creating the parent folder.
    pub fn write(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, &self.bytes)?;
        Ok(())
    }

    /// `main.c` boot steps: `system->open_name |= 0x0000ffff;`,
    /// `system->sys_effect = true;`, `system->boot_count++`.
    pub fn apply_boot(&mut self) {
        let open_name = self.u32(OFF_OPEN_NAME) | 0x0000_ffff;
        self.put_u32(OFF_OPEN_NAME, open_name);
        self.bytes[OFF_SYS_EFFECT] = 1;
        let boot_count = self.u32(OFF_BOOT_COUNT).wrapping_add(1);
        self.put_u32(OFF_BOOT_COUNT, boot_count);
    }

    /// Configuration fields returned by `read_system_data()` of `sys/config.c`.
    pub fn config_settings(&self) -> ConfigSettings {
        let frame = [
            self.bytes[OFF_TXT_FRAME_LEVEL],
            self.bytes[OFF_TXT_FRAME_LEVEL + 1],
        ];
        let mut snd_sound_enable = [false; AUD_MAX];
        let mut snd_sound_volume = [0u8; AUD_MAX];
        for index in 0..AUD_MAX {
            snd_sound_enable[index] = self.bytes[OFF_SND_SOUND + index * 2] != 0;
            snd_sound_volume[index] = self.bytes[OFF_SND_SOUND + index * 2 + 1];
        }
        let mut snd_voice_enable = [false; CHAR_MAX];
        let mut snd_voice_volume = [0u8; CHAR_MAX];
        for index in 0..CHAR_MAX {
            snd_voice_enable[index] = self.bytes[OFF_SND_VOICE + index * 2] != 0;
            snd_voice_volume[index] = self.bytes[OFF_SND_VOICE + index * 2 + 1];
        }
        let mut settings = ConfigSettings::from_system(
            self.bytes[OFF_TXT_TEXT_SPEED],
            frame,
            self.bytes[OFF_TXT_SKIP_SPEED] != 0,
            self.bytes[OFF_TXT_SKIP_TEXT] != 0,
            self.bytes[OFF_TXT_SKIP_MENU] != 0,
            self.bytes[OFF_TXT_AUTO_SPEED],
            self.bytes[OFF_TXT_AUTO_MENU] != 0,
            self.u32(OFF_TXT_READ_COLOR),
            // `sys_window` is not part of this struct; keep the windowed
            // default of the config screen.
            false,
            self.u32(OFF_SYS_CONFIRM),
            self.bytes[OFF_SYS_NOTICE] != 0,
            self.bytes[OFF_SYS_MOUSE_HIDE] != 0,
            self.bytes[OFF_SYS_MOUSE_ASSIST] != 0,
            self.bytes[OFF_SYS_MOUSE_ASSIGN],
            self.bytes[OFF_SYS_QUICK_RETURN] != 0,
            self.bytes[OFF_SND_MASTER] != 0,
            self.bytes[OFF_SND_MASTER + 1],
            snd_sound_enable,
            snd_sound_volume,
            self.bytes[OFF_SND_VOICE_CUT] != 0,
            snd_voice_enable,
            snd_voice_volume,
        );
        settings.file_lock = self.bytes[OFF_FILE_LOCK..OFF_FILE_LOCK + FILE_LOCK_LEN].to_vec();
        settings
    }

    /// `write_system_data()` of `sys/config.c`: copy the config screen fields
    /// into the native struct.
    pub fn apply_config(&mut self, settings: &ConfigSettings) {
        self.bytes[OFF_SYS_EFFECT] = 1;
        self.put_u32(OFF_SYS_CONFIRM, settings.confirm);
        self.bytes[OFF_SYS_NOTICE] = u8::from(settings.notice != 0);
        self.bytes[OFF_SYS_QUICK_RETURN] = u8::from(settings.quick_return != 0);
        self.bytes[OFF_SYS_MOUSE_HIDE] = u8::from(settings.mouse_hide != 0);
        self.bytes[OFF_SYS_MOUSE_ASSIST] = u8::from(settings.mouse_assist != 0);
        self.bytes[OFF_SYS_MOUSE_ASSIGN] = settings.mouse_assign;
        self.bytes[OFF_TXT_TEXT_SPEED] = settings.text_speed;
        self.bytes[OFF_TXT_FRAME_LEVEL] = settings.frame_fade[0];
        self.bytes[OFF_TXT_FRAME_LEVEL + 1] = settings.frame_fade[1];
        self.put_u32(OFF_TXT_READ_COLOR, settings.read_color);
        self.bytes[OFF_TXT_SKIP_SPEED] = u8::from(settings.skip_speed != 0);
        // `txt_skip_text = skip_text ? 0 : 1` (`write_system_data`).
        self.bytes[OFF_TXT_SKIP_TEXT] = u8::from(settings.skip_text == 0);
        self.bytes[OFF_TXT_SKIP_MENU] = u8::from(settings.skip_menu != 0);
        self.bytes[OFF_TXT_AUTO_MENU] = u8::from(settings.auto_menu != 0);
        self.bytes[OFF_TXT_AUTO_SPEED] = settings.auto_speed;
        self.bytes[OFF_SND_MASTER] = u8::from(settings.master_mute == 0);
        self.bytes[OFF_SND_MASTER + 1] = settings.master_volume;
        for index in 0..AUD_MAX.min(settings.sound_volume.len()) {
            self.bytes[OFF_SND_SOUND + index * 2] =
                u8::from(settings.sound_mute.get(index).copied().unwrap_or(0) == 0);
            self.bytes[OFF_SND_SOUND + index * 2 + 1] = settings.sound_volume[index];
        }
        // The native array has `AUD_VOC_MAX` 32 character blocks, the config
        // screen edits the first 10 (`CHAR_MAX`); the rest keep their bytes.
        for index in 0..CHAR_MAX.min(settings.chara_volume.len()) {
            self.bytes[OFF_SND_VOICE + index * 2] =
                u8::from(settings.chara_mute.get(index).copied().unwrap_or(0) == 0);
            self.bytes[OFF_SND_VOICE + index * 2 + 1] = settings.chara_volume[index];
        }
        self.bytes[OFF_SND_VOICE_CUT] = u8::from(settings.voice_cut != 0);
        for index in 0..FILE_LOCK_LEN {
            self.bytes[OFF_FILE_LOCK + index] =
                settings.file_lock.get(index).copied().unwrap_or(0);
        }
    }

    /// Copy the persistent registries of `VMState` into the image.
    pub fn capture_state(&mut self, state: &VMState) {
        self.put_u32(OFF_GAME_CLEAR, state.game_clear as u32);
        self.bytes[OFF_OPEN_CREDIT] = state.open_credit as u8;

        let mut open_name = 0u32;
        for id in &state.scene.open_names {
            if *id < 32 {
                open_name |= 1 << *id;
            }
        }
        self.put_u32(OFF_OPEN_NAME, open_name);

        let mut open_bgm = [0u8; OPEN_BGM_LEN];
        for order in &state.open_bgm {
            let order = *order as usize;
            if order < OPEN_BGM_LEN * 8 {
                open_bgm[order / 8] |= 1 << (order % 8);
            }
        }
        self.bytes[OFF_OPEN_BGM..OFF_OPEN_BGM + OPEN_BGM_LEN].copy_from_slice(&open_bgm);

        let mut open_scene = [0u8; OPEN_SCENE_LEN];
        for id in &state.scene.unlocked_scenes {
            let id = *id as usize;
            if id < OPEN_SCENE_LEN * 8 {
                open_scene[id / 8] |= 1 << (id % 8);
            }
        }
        self.bytes[OFF_OPEN_SCENE..OFF_OPEN_SCENE + OPEN_SCENE_LEN].copy_from_slice(&open_scene);

        let mut open_bg = [0u8; OFF_OPEN_BG_LEN];
        let mut open_ev = [0u8; OFF_OPEN_EV_LEN];
        let mut open_st = [0u8; OFF_OPEN_ST_LEN];
        for id in &state.scene.unlocked_cgs {
            let id = *id as i32;
            let kind = id / crate::cg::CG_MASK;
            let index = (id % crate::cg::CG_MASK) as usize;
            if index == 0 {
                continue;
            }
            match kind {
                crate::cg::CG_BG if index < open_bg.len() * 8 => {
                    open_bg[index / 8] |= 1 << (index % 8);
                }
                crate::cg::CG_EV if index < open_ev.len() * 8 => {
                    open_ev[index / 8] |= 1 << (index % 8);
                }
                crate::cg::CG_ST if index < open_st.len() * 8 => {
                    open_st[index / 8] |= 1 << (index % 8);
                }
                _ => {}
            }
        }
        self.bytes[OFF_OPEN_BG..OFF_OPEN_BG + OFF_OPEN_BG_LEN].copy_from_slice(&open_bg);
        self.bytes[OFF_OPEN_EV..OFF_OPEN_EV + OFF_OPEN_EV_LEN].copy_from_slice(&open_ev);
        self.bytes[OFF_OPEN_ST..OFF_OPEN_ST + OFF_OPEN_ST_LEN].copy_from_slice(&open_st);

        for index in 0..GVAR_MAX {
            let value = state.globals.get(&(index as i32)).copied().unwrap_or(0);
            self.put_u32(OFF_VAR + index * 4, value as u32);
        }
    }

    /// Load the persistent registries into `VMState`.
    pub fn apply_state(&self, state: &mut VMState) {
        state.game_clear = self.u32(OFF_GAME_CLEAR) as i32;
        state.open_credit = self.bytes[OFF_OPEN_CREDIT] as u32;

        let open_name = self.u32(OFF_OPEN_NAME);
        for bit in 0..32 {
            if open_name & (1 << bit) != 0 {
                state.scene.open_names.insert(bit);
            }
        }

        state.open_bgm.clear();
        for index in 0..OPEN_BGM_LEN {
            let byte = self.bytes[OFF_OPEN_BGM + index];
            for bit in 0..8 {
                if byte & (1 << bit) != 0 {
                    state.open_bgm.insert((index * 8 + bit) as u32);
                }
            }
        }

        state.scene.unlocked_scenes.clear();
        for index in 0..OPEN_SCENE_LEN {
            let byte = self.bytes[OFF_OPEN_SCENE + index];
            for bit in 0..8 {
                if byte & (1 << bit) != 0 {
                    state.scene.unlocked_scenes.insert((index * 8 + bit) as u32);
                }
            }
        }

        state.scene.unlocked_cgs.clear();
        let read_bits = |offset: usize, len: usize, kind: i32, out: &mut Vec<u32>| {
            for index in 0..len {
                let byte = self.bytes[offset + index];
                for bit in 0..8 {
                    if byte & (1 << bit) != 0 {
                        let slot = index * 8 + bit;
                        out.push((kind * crate::cg::CG_MASK + slot as i32) as u32);
                    }
                }
            }
        };
        let mut cgs = Vec::new();
        read_bits(OFF_OPEN_BG, OFF_OPEN_BG_LEN, crate::cg::CG_BG, &mut cgs);
        read_bits(OFF_OPEN_EV, OFF_OPEN_EV_LEN, crate::cg::CG_EV, &mut cgs);
        read_bits(OFF_OPEN_ST, OFF_OPEN_ST_LEN, crate::cg::CG_ST, &mut cgs);
        state.scene.unlocked_cgs.extend(cgs);

        for index in 0..GVAR_MAX {
            let value = self.u32(OFF_VAR + index * 4) as i32;
            if value != 0 {
                state.globals.insert(index as i32, value);
            } else {
                state.globals.remove(&(index as i32));
            }
        }
    }

    /// Byte slice of the image (used by tests and diagnostics).
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    fn u32(&self, offset: usize) -> u32 {
        let raw = &self.bytes[offset..offset + 4];
        u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]])
    }

    fn put_u32(&mut self, offset: usize, value: u32) {
        self.bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
}

/// Cheap hash of the persistent fields, so the engine writes
/// `game_data.sys` only when something changed.
pub fn state_signature(state: &VMState, settings: &ConfigSettings) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    state.game_clear.hash(&mut hasher);
    state.open_credit.hash(&mut hasher);
    let mut names: Vec<u32> = state.scene.open_names.iter().copied().collect();
    names.sort_unstable();
    names.hash(&mut hasher);
    let mut bgm: Vec<u32> = state.open_bgm.iter().copied().collect();
    bgm.sort_unstable();
    bgm.hash(&mut hasher);
    let mut scenes: Vec<u32> = state.scene.unlocked_scenes.iter().copied().collect();
    scenes.sort_unstable();
    scenes.hash(&mut hasher);
    let mut cgs: Vec<u32> = state.scene.unlocked_cgs.iter().copied().collect();
    cgs.sort_unstable();
    cgs.hash(&mut hasher);
    for index in 0..GVAR_MAX as i32 {
        state.globals.get(&index).copied().unwrap_or(0).hash(&mut hasher);
    }
    // Config fields that live in the same native image.
    settings.confirm.hash(&mut hasher);
    settings.notice.hash(&mut hasher);
    settings.quick_return.hash(&mut hasher);
    settings.mouse_hide.hash(&mut hasher);
    settings.mouse_assist.hash(&mut hasher);
    settings.mouse_assign.hash(&mut hasher);
    settings.text_speed.hash(&mut hasher);
    settings.frame_fade.hash(&mut hasher);
    settings.read_color.hash(&mut hasher);
    settings.skip_speed.hash(&mut hasher);
    settings.skip_text.hash(&mut hasher);
    settings.skip_menu.hash(&mut hasher);
    settings.auto_menu.hash(&mut hasher);
    settings.auto_speed.hash(&mut hasher);
    settings.master_volume.hash(&mut hasher);
    settings.master_mute.hash(&mut hasher);
    settings.sound_volume.hash(&mut hasher);
    settings.sound_mute.hash(&mut hasher);
    settings.voice_cut.hash(&mut hasher);
    settings.chara_volume.hash(&mut hasher);
    settings.chara_mute.hash(&mut hasher);
    settings.file_lock.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_layout_offsets_are_pinned() {
        assert_eq!(OFF_OPEN_NAME, 116);
        assert_eq!(OFF_OPEN_BG, 262_264);
        assert_eq!(OFF_OPEN_EV, 262_776);
        assert_eq!(OFF_OPEN_ST, 263_288);
        assert_eq!(OFF_OPEN_SCENE, 271_480);
        assert_eq!(OFF_OPEN_BGM, 271_608);
        assert_eq!(OFF_FILE_LOCK, 271_994);
        assert_eq!(OFF_GAME_CLEAR, 272_084);
        assert_eq!(OFF_VAR, 272_092);
        assert_eq!(SYSTEM_DATA_SIZE, 457_416);
        assert_eq!(OFF_OPEN_TEXT + OPEN_TEXT_LEN, OFF_OPEN_BG);
        assert_eq!(OFF_VAR + GVAR_MAX * 4, 272_604);
    }

    #[test]
    fn defaults_match_init_system_data() {
        let data = SystemData::new_native();
        let settings = data.config_settings();
        assert_eq!(settings.text_speed, 75);
        assert_eq!(settings.auto_speed, 75);
        assert_eq!(settings.frame_fade, [60, 40]);
        assert_eq!(settings.read_color, 0x80ff_bf9e);
        assert_eq!(settings.master_volume, 100);
        assert_eq!(settings.sound_volume, [80; AUD_MAX]);
        assert_eq!(settings.chara_volume, [100; CHAR_MAX]);
        assert_eq!(data.u32(OFF_SYS_CONFIRM), u32::MAX);
        assert_eq!(data.bytes[OFF_TXT_SKIP_TEXT], 1);
        assert_eq!(data.u32(OFF_OPEN_NAME), 0);
    }

    #[test]
    fn boot_sets_the_native_open_name_bits_and_counts_boots() {
        let mut data = SystemData::new_native();
        data.apply_boot();
        assert_eq!(data.u32(OFF_OPEN_NAME), 0x0000_ffff);
        assert_eq!(data.u32(OFF_BOOT_COUNT), 1);
        data.apply_boot();
        assert_eq!(data.u32(OFF_BOOT_COUNT), 2);
    }

    #[test]
    fn configuration_round_trips_through_the_native_struct() {
        let mut data = SystemData::new_native();
        let mut settings = ConfigSettings::default();
        settings.text_speed = 33;
        settings.frame_fade = [12, 34];
        settings.skip_text = 1;
        settings.skip_speed = 1;
        settings.skip_menu = 1;
        settings.auto_menu = 1;
        settings.auto_speed = 66;
        settings.read_color = 0x1122_3344;
        settings.confirm = 0x1234_5678;
        settings.notice = 0;
        settings.mouse_hide = 1;
        settings.mouse_assist = 1;
        settings.mouse_assign = 2;
        settings.quick_return = 1;
        settings.master_volume = 42;
        settings.master_mute = 1;
        settings.sound_volume[3] = 55;
        settings.sound_mute[3] = 1;
        settings.voice_cut = 0;
        settings.chara_volume[5] = 77;
        settings.chara_mute[5] = 1;
        settings.file_lock = vec![0xff, 0x01];
        data.apply_config(&settings);
        let back = data.config_settings();
        assert_eq!(back.text_speed, 33);
        assert_eq!(back.frame_fade, [12, 34]);
        assert_eq!(back.skip_text, 1);
        assert_eq!(back.skip_speed, 1);
        assert_eq!(back.skip_menu, 1);
        assert_eq!(back.auto_menu, 1);
        assert_eq!(back.auto_speed, 66);
        assert_eq!(back.read_color, 0x1122_3344);
        assert_eq!(back.confirm, 0x1234_5678);
        assert_eq!(back.notice, 0);
        assert_eq!(back.mouse_hide, 1);
        assert_eq!(back.mouse_assist, 1);
        assert_eq!(back.mouse_assign, 2);
        assert_eq!(back.quick_return, 1);
        assert_eq!(back.master_volume, 42);
        assert_eq!(back.master_mute, 1);
        assert_eq!(back.sound_volume[3], 55);
        assert_eq!(back.sound_mute[3], 1);
        assert_eq!(back.voice_cut, 0);
        assert_eq!(back.chara_volume[5], 77);
        assert_eq!(back.chara_mute[5], 1);
        assert_eq!(&back.file_lock[..2], &[0xff, 0x01]);
    }

    #[test]
    fn state_registries_round_trip_through_the_native_struct() {
        let mut state = VMState::default();
        state.game_clear = 0b101;
        state.open_credit = 0b110;
        state.scene.open_names.insert(3);
        state.scene.open_names.insert(12);
        state.open_bgm.insert(7);
        state.open_bgm.insert(1023.min(127 * 8 + 1));
        state.scene.unlocked_scenes.insert(42);
        state
            .scene
            .unlocked_cgs
            .insert((crate::cg::CG_BG * crate::cg::CG_MASK + 5) as u32);
        state
            .scene
            .unlocked_cgs
            .insert((crate::cg::CG_EV * crate::cg::CG_MASK + 9) as u32);
        state
            .scene
            .unlocked_cgs
            .insert((crate::cg::CG_ST * crate::cg::CG_MASK + 300) as u32);
        state.globals.insert(17, -123);

        let mut data = SystemData::new_native();
        data.capture_state(&state);
        assert_eq!(data.u32(OFF_GAME_CLEAR), 0b101);
        assert_eq!(data.bytes[OFF_OPEN_CREDIT], 0b110);
        assert_eq!(data.bytes[OFF_OPEN_BGM + 7 / 8] & (1 << (7 % 8)), 1 << (7 % 8));
        assert_eq!(
            data.bytes[OFF_OPEN_BG + 5 / 8] & (1 << (5 % 8)),
            1 << (5 % 8)
        );
        let mut restored = VMState::default();
        data.apply_state(&mut restored);
        assert_eq!(restored.game_clear, 0b101);
        assert_eq!(restored.open_credit, 0b110);
        assert!(restored.scene.open_names.contains(&3));
        assert!(restored.scene.open_names.contains(&12));
        assert!(restored.open_bgm.contains(&7));
        assert!(restored.scene.unlocked_scenes.contains(&42));
        assert!(restored
            .scene
            .unlocked_cgs
            .contains(&((crate::cg::CG_BG * crate::cg::CG_MASK + 5) as u32)));
        assert!(restored
            .scene
            .unlocked_cgs
            .contains(&((crate::cg::CG_EV * crate::cg::CG_MASK + 9) as u32)));
        assert!(restored
            .scene
            .unlocked_cgs
            .contains(&((crate::cg::CG_ST * crate::cg::CG_MASK + 300) as u32)));
        assert_eq!(restored.globals.get(&17), Some(&-123));
    }

    #[test]
    fn wrong_size_or_version_files_are_rejected() {
        assert!(SystemData::from_bytes(&[0; 10]).is_none());
        let mut bytes = vec![0; SYSTEM_DATA_SIZE];
        bytes[0..4].copy_from_slice(&1u32.to_le_bytes());
        assert!(SystemData::from_bytes(&bytes).is_none());
        bytes[0..4].copy_from_slice(&0u32.to_le_bytes());
        assert!(SystemData::from_bytes(&bytes).is_some());
    }
}
