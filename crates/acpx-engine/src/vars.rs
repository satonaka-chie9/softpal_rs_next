//! Script variable registry and interpolation table of `db_scripts.bin`.
//!
//! The bytecode never names a variable: `push_gvar` / `store_gvar` carry an
//! index into `var_dat[]`, which the native loader fills from the `変数` sheet
//! and which carries the bank (`scope`) and the slot inside that bank:
//!
//! * `scope != 0` - system bank, `system->var[index]`, `GVAR_MAX` (128) slots,
//! * `scope == 0` - scene bank, `save_temp->var[index]`, `LVAR_MAX` (1024).
//!
//! A few system slots are virtual (`GVAR_GAME_CLEAR`, `GVAR_RAND`,
//! `GVAR_PC_DATE`, ...) and computed on read; two scene slots map to dedicated
//! fields (`VAR_TEXT_FRAME` -> `save_temp->frame`, `VAR_GAME_COUNT` ->
//! `save_temp->clear_count`).
//!
//! The same file holds `補間アニメ` (`tween_dat[]`), the animation presets that
//! `proc_tween` queues as layer keyframes:
//!
//! ```text
//! TWEEN_T { name, time, param[6], rel_flag, def_flag }
//! ```
//!
//! Rows with an empty name and a non-zero `def_flag` continue the previous
//! preset, which is how `proc_tween` walks them.

use anyhow::Result;

use crate::database::Database;

/// Highest system variable slot (`GVAR_MAX`).
pub const GVAR_MAX: i32 = 128;
/// Size of the scene variable bank (`LVAR_MAX`).
pub const LVAR_MAX: i32 = 1024;

// Virtual system slots (`GVAR_*` of `global.h`).
pub const GVAR_GAME_CLEAR: i32 = 0;
pub const GVAR_GALLERY_COL: i32 = 1;
pub const GVAR_SCENE_COL: i32 = 2;
pub const GVAR_MUSIC_COL: i32 = 3;
pub const GVAR_RAND: i32 = 5;
pub const GVAR_PC_DATE: i32 = 6;
pub const GVAR_PC_TIME: i32 = 7;
pub const GVAR_FILE_ID: i32 = 8;

// Scene slots with dedicated storage (`VAR_*` of `global.h`).
pub const VAR_TEXT_FRAME: i32 = 1;
pub const VAR_GAME_COUNT: i32 = 13;

/// One row of the `変数` sheet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VarEntry {
    pub name: String,
    /// `0` scene bank, otherwise the system bank.
    pub scope: u32,
    pub index: i32,
    /// Initial value the engine seeds at boot.
    pub value: i32,
    /// `inherit`: carried across restarts.
    pub inherit: bool,
}

/// The variable registry (`var_dat[]`).
#[derive(Debug, Clone, Default)]
pub struct VarTable {
    entries: Vec<VarEntry>,
}

impl VarTable {
    /// Read the `変数` sheet.
    pub fn parse(database: &Database) -> Result<Self> {
        let Some(table) = database.table("変数") else {
            return Ok(Self::default());
        };
        let column = |name: &str| table.column_index(name);
        let scope_column = column("スコープ");
        let index_column = column("変数番号");
        let value_column = column("初期値");
        let inherit_column = column("継承");
        let name_column = column("ID");
        let mut entries = Vec::with_capacity(table.row_count());
        for row in 0..table.row_count() {
            let name = name_column
                .and_then(|column| table.string(row, column))
                .unwrap_or_default();
            let scope = scope_column
                .and_then(|column| table.int(row, column))
                .unwrap_or(0);
            let index = index_column
                .and_then(|column| table.int(row, column))
                .unwrap_or(0);
            let value = value_column
                .and_then(|column| table.int(row, column))
                .unwrap_or(0);
            let inherit = inherit_column
                .and_then(|column| table.int(row, column))
                .unwrap_or(0)
                != 0;
            entries.push(VarEntry {
                name,
                scope: scope.max(0) as u32,
                index,
                value,
                inherit,
            });
        }
        Ok(Self { entries })
    }

    /// Registry entry for a `push_gvar` / `store_gvar` operand.
    pub fn get(&self, n: i32) -> Option<&VarEntry> {
        if n <= 0 {
            return None;
        }
        self.entries.get(n as usize)
    }

    /// Number of registry entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.len() <= 1
    }

    /// Entries that carry an initial value (used to seed a fresh state).
    pub fn initials(&self) -> impl Iterator<Item = &VarEntry> {
        self.entries.iter().filter(|entry| entry.value != 0)
    }
}

/// One row of the `補間アニメ` sheet (`TWEEN_T`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TweenEntry {
    pub name: String,
    /// Duration of the step in milliseconds.
    pub time: u32,
    pub param: [i32; 6],
    pub rel_flag: u8,
    pub def_flag: u8,
}

/// The animation presets (`tween_dat[]`).
#[derive(Debug, Clone, Default)]
pub struct TweenTable {
    entries: Vec<TweenEntry>,
}

impl TweenTable {
    /// Read the `補間アニメ` sheet.
    pub fn parse(database: &Database) -> Result<Self> {
        let Some(table) = database.table("補間アニメ") else {
            return Ok(Self::default());
        };
        let column = |name: &str| table.column_index(name);
        let time_column = column("時間");
        let rel_column = column("相対フラグ");
        let def_column = column("定義フラグ");
        let name_column = column("ID");
        // The six parameter columns are the layer parameters in `CV_*` order.
        let names = ["X座標", "Y座標", "横倍率", "縦倍率", "角度", "不透明度"];
        let params: Vec<Option<usize>> = names.iter().map(|name| column(name)).collect();
        let mut entries = Vec::with_capacity(table.row_count());
        for row in 0..table.row_count() {
            let mut entry = TweenEntry {
                name: name_column
                    .and_then(|column| table.string(row, column))
                    .unwrap_or_default(),
                time: time_column
                    .and_then(|column| table.int(row, column))
                    .unwrap_or(0)
                    .max(0) as u32,
                rel_flag: rel_column
                    .and_then(|column| table.int(row, column))
                    .unwrap_or(0) as u8,
                def_flag: def_column
                    .and_then(|column| table.int(row, column))
                    .unwrap_or(0) as u8,
                ..TweenEntry::default()
            };
            for (index, column) in params.iter().enumerate() {
                entry.param[index] = column
                    .and_then(|column| table.int(row, column))
                    .unwrap_or(0);
            }
            entries.push(entry);
        }
        Ok(Self { entries })
    }

    /// Build a preset table from rows, slot 0 being the empty entry.
    pub fn from_entries(entries: Vec<TweenEntry>) -> Self {
        Self { entries }
    }

    /// Preset `id`, 0 being the empty slot.
    pub fn get(&self, id: i32) -> Option<&TweenEntry> {
        if id <= 0 {
            return None;
        }
        self.entries.get(id as usize)
    }

    /// Number of presets including slot 0.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.len() <= 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variable_entries_are_addressed_by_operand() {
        let table = VarTable {
            entries: vec![
                VarEntry {
                    name: String::new(),
                    scope: 0,
                    index: 0,
                    value: 0,
                    inherit: false,
                },
                VarEntry {
                    name: "MULTI_CHAR".to_string(),
                    scope: 0,
                    index: 3,
                    value: 0,
                    inherit: false,
                },
            ],
        };
        assert_eq!(table.get(1).map(|entry| entry.index), Some(3));
        assert!(table.get(0).is_none());
        assert!(table.get(9).is_none());
    }

    #[test]
    fn tween_slots_start_at_one() {
        let table = TweenTable {
            entries: vec![
                TweenEntry::default(),
                TweenEntry {
                    name: "R_IN".to_string(),
                    time: 1000,
                    param: [200, 0, 0, 0, 0, 0],
                    rel_flag: 1,
                    def_flag: 1,
                },
            ],
        };
        assert_eq!(table.get(1).unwrap().time, 1000);
        assert!(table.get(0).is_none());
    }
}
