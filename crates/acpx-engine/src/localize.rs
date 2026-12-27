//! Localised text and file tables of `data/db_localize.bin`.
//!
//! The native engine loads the whole database at boot and keeps two flat
//! arrays: `loc_text_dat[]` (the `TEXT` sheet) and `loc_file_dat[]` (the
//! `FILE` sheet). `loc_text(id)` and `loc_file(id)` index those arrays with the
//! numeric ids of `db_localize.h`, and the id equals the sheet row because both
//! sheets carry an empty row 0.
//!
//! Strings are Shift-JIS in the French `mdb` layout, so the generic database
//! reader already decodes them.

use anyhow::Result;

use crate::database::Database;
use crate::vm::VM;

/// The `TEXT` and `FILE` sheets of `db_localize.bin`.
#[derive(Debug, Clone, Default)]
pub struct Localize {
    text: Vec<String>,
    files: Vec<String>,
}

impl Localize {
    /// Read the tables from `db_localize.bin` inside `data.bin`.
    ///
    /// A missing file or sheet yields empty tables, so a diagnostic run still
    /// builds the screen (only the help strings stay blank).
    pub fn load(vm: &mut VM) -> Result<Self> {
        let Some(data) = vm.read_archive_member("data.bin", "db_localize.bin") else {
            log::warn!("config: data.bin has no db_localize.bin; help text stays blank");
            return Ok(Self::default());
        };
        let database = match Database::parse(&data) {
            Ok(database) => database,
            Err(err) => {
                log::warn!("config: cannot read db_localize.bin: {err:#}");
                return Ok(Self::default());
            }
        };
        Ok(Self::from_database(&database))
    }

    /// Build the tables from an already parsed database.
    pub fn from_database(database: &Database) -> Self {
        Self {
            text: read_sheet(database, "TEXT", "Text"),
            files: read_sheet(database, "FILE", "Path"),
        }
    }

    /// `loc_text(id)`.
    pub fn text(&self, id: u32) -> &str {
        self.text.get(id as usize).map(String::as_str).unwrap_or("")
    }

    /// `loc_file(id)`.
    pub fn file(&self, id: u32) -> &str {
        self.files
            .get(id as usize)
            .map(String::as_str)
            .unwrap_or("")
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty() && self.files.is_empty()
    }
}

/// Read the string column `column` of `sheet`, row by row.
fn read_sheet(database: &Database, sheet: &str, column: &str) -> Vec<String> {
    let Some(table) = database.table(sheet) else {
        return Vec::new();
    };
    let Some(index) = table.column_index(column) else {
        return Vec::new();
    };
    (0..table.row_count())
        .map(|row| table.string(row, index).unwrap_or_default())
        .collect()
}

/// `LT_CFG_*` and `LT_SYS_*` ids of `db_localize.h` used by the screen.
pub mod text_id {
    pub const SYS_TITLE: u32 = 2;
    pub const SYS_QUIT: u32 = 3;
    pub const SYS_BACK: u32 = 4;
    pub const CFG_DEFAULT: u32 = 29;
    pub const CFG_TEXT: u32 = 30;
    pub const CFG_SYSTEM: u32 = 31;
    pub const CFG_SOUND: u32 = 32;
    pub const CFG_VOICE: u32 = 33;
    pub const CFG_SHORTCUT: u32 = 34;
    pub const CFG_SAMPLE1: u32 = 66;
    pub const CFG_SAMPLE2: u32 = 67;
    pub const CHK_DEFAULT: u32 = 79;
    pub const CHK_TITLE: u32 = 80;
    pub const CHK_QUIT: u32 = 81;
    /// Replay / menu-replay questions (`db_localize.h` 76-78).
    pub const CHK_PREV_MENU: u32 = 76;
    pub const CHK_NEXT_MENU: u32 = 77;
    pub const CHK_JUMP_SCENE: u32 = 78;
    /// Save-file questions and messages (`db_localize.h`).
    pub const CHK_SAVE_DATA: u32 = 68;
    pub const CHK_LOAD_DATA: u32 = 69;
    pub const CHK_QSAVE_DATA: u32 = 70;
    pub const CHK_QLOAD_DATA: u32 = 71;
    pub const CHK_OVERWRITE_DATA: u32 = 72;
    pub const CHK_DELETE_DATA: u32 = 73;
    pub const MSG_SAVED_DATA: u32 = 27;
    pub const MSG_CORRUPTED_DATA: u32 = 28;
    pub const SYS_FILE_TITLE: u32 = 1;
    pub const DAT_SWITCH_LOAD: u32 = 86;
    pub const DAT_SWITCH_SAVE: u32 = 87;
    pub const DAT_MOVE: u32 = 88;
    pub const DAT_DELETE: u32 = 89;
    pub const DAT_LOCK: u32 = 90;
    pub const DAT_CHOOSE_TO_MOVE: u32 = 91;
    pub const DAT_CHOOSE_TO_LOAD: u32 = 92;
    pub const DAT_CHOOSE_TO_SAVE: u32 = 93;
    pub const DAT_CLEARD_DATA: u32 = 94;
}

/// `LF_CFG_*` ids of `db_localize.h`.
pub mod file_id {
    pub const CFG_FRAME_TEXT: u32 = 4;
    pub const CFG_FRAME_SYSTEM: u32 = 5;
    pub const CFG_FRAME_SOUND: u32 = 6;
    pub const CFG_FRAME_VOICE: u32 = 7;
    pub const CFG_FRAME_MANUAL: u32 = 8;
    pub const CFG_CHECK_BOX: u32 = 9;
    pub const CFG_RADIO_BUTTON: u32 = 10;
    pub const CFG_BUTTON: u32 = 11;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_index_the_rows() {
        let localize = Localize {
            text: vec![
                String::new(),
                "product".into(),
                "title".into(),
            ],
            files: vec![String::new(), "gfx\\sys\\config\\button.png".into()],
        };
        assert_eq!(localize.text(text_id::SYS_TITLE), "title");
        assert_eq!(localize.text(0), "");
        assert_eq!(localize.text(99), "");
        // The file ids are row indexes too; row 1 is the first real entry.
        assert_eq!(localize.file(1), "gfx\\sys\\config\\button.png");
        assert_eq!(localize.file(file_id::CFG_BUTTON), "");
        assert!(!localize.is_empty());
    }
}
