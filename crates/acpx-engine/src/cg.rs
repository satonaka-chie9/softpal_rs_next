//! Image database of the ADV view (`data/db_graphics.bin`).
//!
//! The native engine keeps four `CGINFO` tables (`bg_dat[]`, `ev_dat[]`,
//! `st_dat[]`, `efx_dat[]`) loaded from the sheets of `db_graphics.bin`, and
//! addresses them with one packed id:
//!
//! ```text
//! kind  = id / CG_MASK     0 background, 1 event CG, 2 standing art, 3 effect
//! index = id % CG_MASK     row of the sheet, 0 is the empty slot
//! ```
//!
//! `get_cg_info` (`global.c`) fills a `CGINFO` from the table of the kind, and
//! the libretto-style built-ins (`proc_cg`, `open_cg_flag`, `proc_lsf_*`) branch
//! on `kind`, `index`, `option` and `coverd`. This module reproduces that
//! lookup from the sheets:
//!
//! | sheet | kind | used columns |
//! |-------|------|--------------|
//! | `背景` | 0 | `ID`, `ファイル`, `オプション`, `白消し`, `フィルタ`, `画像ID`, `関連座標`, `CG鑑賞`, `関連CG` |
//! | `イベント` | 1 | the same, with `キャラID` instead of `画像ID` |
//! | `立ち` | 2 | the same, with `背景フィルタ` instead of `フィルタ` |
//! | `エフェクト` | 3 | `ID`, `ファイル`, `座標`, `相対X`, `相対Y`, `倍率`, `保存` |
//!
//! `option` is the animation flavour (`"mot"` for effects, other tags for
//! layered art); `coverd` is the white-out id and `color` the base filter.

use anyhow::Result;

use crate::database::{Database, DbTable};

/// Id stride between the image kinds (`CG_MASK`).
pub const CG_MASK: i32 = 100_000;
/// Kind of a background image (`CG_BG`).
pub const CG_BG: i32 = 0;
/// Kind of an event CG (`CG_EV`).
pub const CG_EV: i32 = 1;
/// Kind of a standing character image (`CG_ST`).
pub const CG_ST: i32 = 2;
/// Kind of an effect / animation image (`CG_EFX`).
pub const CG_EFX: i32 = 3;
/// Number of kinds (`CG_MAX`).
pub const CG_KIND_COUNT: usize = 4;

/// One row of a CG sheet (`CGINFO` without the fixed-size string buffers).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CgInfo {
    pub kind: i32,
    pub index: i32,
    /// Registration name (`CGINFO.name`), used by the `proc_cg` string form.
    pub name: String,
    /// Asset file name (`CGINFO.file`).
    pub file: String,
    /// Animation option tag (`CGINFO.option`).
    pub option: String,
    /// White-out id (`CGINFO.coverd`).
    pub cover: i32,
    /// Base filter colour (`CGINFO.color`).
    pub color: i32,
    /// Character id (`CGINFO.id`), 0 for backgrounds and effects.
    pub character: i32,
    /// Coordinate list id (`CGINFO.loc`).
    pub loc: i32,
    /// Gallery order (`CGINFO.order`), 0 hides the entry.
    pub order: i32,
    /// Related image, unlocked with this one (`CGINFO.link`).
    pub link: i32,
    /// Effect placement (`CGINFO.spot`, `x`, `y`, `scale`).
    pub spot: i32,
    pub x: i32,
    pub y: i32,
    pub scale: i32,
    /// `CGINFO.loop`.
    pub looped: bool,
}

/// One kind of image, indexed like the native array (slot 0 is empty).
#[derive(Debug, Clone, Default)]
pub struct CgTable {
    entries: Vec<CgInfo>,
}

impl CgTable {
    /// Entry at a sheet index. The native lookups require `index > 0` and
    /// `index < count`, so slot 0 and out-of-range indices yield `None`.
    pub fn get(&self, index: i32) -> Option<&CgInfo> {
        if index <= 0 {
            return None;
        }
        self.entries.get(index as usize)
    }

    /// Number of entries including the empty slot 0.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.len() <= 1
    }

    /// Index of the entry whose registration name matches `name`
    /// (`get_bg_index` / `get_ev_index` / `get_st_index`).
    pub fn index_for_name(&self, name: &str) -> Option<i32> {
        self.entries
            .iter()
            .skip(1)
            .position(|entry| entry.name.eq_ignore_ascii_case(name))
            .map(|offset| offset as i32 + 1)
    }
}

/// The four image tables.
#[derive(Debug, Clone, Default)]
pub struct CgDatabase {
    tables: [CgTable; CG_KIND_COUNT],
}

impl CgDatabase {
    /// Read `db_graphics.bin`.
    pub fn parse(database: &Database) -> Result<Self> {
        Ok(Self {
            tables: [
                parse_sheet(database, "背景", CG_BG)?,
                parse_sheet(database, "イベント", CG_EV)?,
                parse_sheet(database, "立ち", CG_ST)?,
                parse_sheet(database, "エフェクト", CG_EFX)?,
            ],
        })
    }

    /// Table of one kind.
    pub fn table(&self, kind: i32) -> Option<&CgTable> {
        if !(0..CG_KIND_COUNT as i32).contains(&kind) {
            return None;
        }
        Some(&self.tables[kind as usize])
    }

    /// `get_cg_info`: resolve a packed id. A kind outside the table yields
    /// `None` (the native `CG_ERR` case).
    pub fn info(&self, id: i32) -> Option<&CgInfo> {
        if id <= 0 {
            return None;
        }
        let kind = id / CG_MASK;
        let index = id % CG_MASK;
        self.table(kind)?.get(index)
    }

    /// `get_cg_incex`: registration name to packed id, searched in the native
    /// order (event, standing, background) as the recovered source does.
    pub fn id_for_name(&self, name: &str) -> Option<i32> {
        for (kind, bias) in [
            (CG_EV, CG_EV),
            (CG_ST, CG_ST),
            (CG_BG, CG_BG),
        ] {
            if let Some(index) = self.table(kind).and_then(|table| table.index_for_name(name)) {
                return Some(index + bias * CG_MASK);
            }
        }
        None
    }

    /// Total number of entries across the kinds, for logs.
    pub fn entry_count(&self) -> usize {
        self.tables.iter().map(|table| table.len().saturating_sub(1)).sum()
    }
}

/// Column set differences between the sheets.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Sheet {
    Image,
    Character,
    Effect,
}

fn parse_sheet(database: &Database, name: &str, kind: i32) -> Result<CgTable> {
    let shape = if kind == CG_EFX {
        Sheet::Effect
    } else if kind == CG_BG {
        Sheet::Image
    } else {
        Sheet::Character
    };
    let Some(table) = database.table(name) else {
        return Ok(CgTable::default());
    };
    Ok(CgTable {
        entries: parse_rows(table, kind, shape),
    })
}

fn parse_rows(table: &DbTable, kind: i32, shape: Sheet) -> Vec<CgInfo> {
    let color_column = if kind == CG_ST {
        "背景フィルタ"
    } else {
        "フィルタ"
    };
    let character_column = if kind == CG_BG { "画像ID" } else { "キャラID" };
    let mut entries = Vec::with_capacity(table.row_count());
    for row in 0..table.row_count() {
        let text = |column: &str| {
            table
                .column_index(column)
                .and_then(|index| table.string(row, index))
                .unwrap_or_default()
        };
        let number = |column: &str| {
            table
                .column_index(column)
                .and_then(|index| table.int(row, index))
                .unwrap_or(0)
        };
        let mut info = CgInfo {
            kind,
            index: row as i32,
            name: text("ID"),
            file: text("ファイル"),
            ..CgInfo::default()
        };
        match shape {
            Sheet::Image | Sheet::Character => {
                info.option = text("オプション");
                info.cover = number("白消し");
                info.color = number(color_column);
                info.character = number(character_column);
                info.loc = number("関連座標");
                info.order = number("CG鑑賞");
                info.link = number("関連CG");
                info.looped = true;
            }
            Sheet::Effect => {
                // `get_cg_info` forces the animation option for effects.
                info.option = "mot".to_string();
                info.spot = number("座標");
                info.x = number("相対X");
                info.y = number("相対Y");
                info.scale = number("倍率");
                info.looped = number("保存") != 0;
            }
        }
        entries.push(info);
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(entries: &[(&str, i32)]) -> CgTable {
        let mut table = CgTable::default();
        table.entries.push(CgInfo::default());
        for (name, character) in entries {
            table.entries.push(CgInfo {
                kind: CG_ST,
                index: table.entries.len() as i32,
                name: (*name).to_string(),
                character: *character,
                ..CgInfo::default()
            });
        }
        table
    }

    #[test]
    fn packed_ids_split_into_kind_and_index() {
        let database = CgDatabase {
            tables: [
                CgTable::default(),
                CgTable::default(),
                table(&[("st_test", 7)]),
                CgTable::default(),
            ],
        };
        assert_eq!(database.info(2 * CG_MASK + 1).map(|info| info.name.as_str()), Some("st_test"));
        // Slot 0 and unknown kinds are empty, like `CG_ERR`.
        assert!(database.info(2 * CG_MASK).is_none());
        assert!(database.info(9 * CG_MASK + 1).is_none());
        assert!(database.info(-1).is_none());
    }

    #[test]
    fn names_map_back_to_packed_ids() {
        let database = CgDatabase {
            tables: [
                CgTable::default(),
                CgTable::default(),
                table(&[("st_akari", 3)]),
                CgTable::default(),
            ],
        };
        assert_eq!(database.id_for_name("st_akari"), Some(CG_ST * CG_MASK + 1));
        assert_eq!(database.id_for_name("ST_AKARI"), Some(CG_ST * CG_MASK + 1));
        assert_eq!(database.id_for_name("missing"), None);
        assert_eq!(database.entry_count(), 1);
    }
}
