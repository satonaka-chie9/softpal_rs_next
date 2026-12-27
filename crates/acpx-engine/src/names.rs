//! Speaker registry: the `登場人物` sheet of `db_scripts.bin`.
//!
//! `adv_inst_name` stores a row index in `save_temp->text.name`, and
//! `update_name` reads that row's display name (`名前`) and text color
//! (`文字色`) to draw the speaker label. Row 0 is the empty entry, so ids
//! index the rows directly.
//!
//! The backlog needs the remaining `NAME_T` columns as well: `音声グループ`
//! decides whether a record can register a favorite voice and `顔画像` names
//! the `face\log\*.png` portrait drawn next to the record.

use anyhow::Result;

use crate::database::Database;

/// One row of the `登場人物` sheet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NameEntry {
    /// Display name (`名前`).
    pub text: String,
    /// Text color (`文字色`, `0xRRGGBB`).
    pub color: u32,
    /// Standing-image character id (`キャラID`).
    pub id: u32,
    /// Voice group (`音声グループ`), which the per-character voice controls
    /// and the backlog's voice-save button index.
    pub group: u32,
    /// Face file name (`顔画像`), without folder or extension.
    pub face: String,
}

/// The speaker registry (`name_dat[]`).
#[derive(Debug, Clone, Default)]
pub struct NameTable {
    entries: Vec<NameEntry>,
}

impl NameTable {
    /// Read the `登場人物` sheet.
    pub fn parse(database: &Database) -> Result<Self> {
        let Some(table) = database.table("登場人物") else {
            return Ok(Self::default());
        };
        let text_column = table.column_index("名前");
        let color_column = table.column_index("文字色");
        let id_column = table.column_index("キャラID");
        let group_column = table.column_index("音声グループ");
        let face_column = table.column_index("顔画像");
        let mut entries = Vec::with_capacity(table.row_count());
        for row in 0..table.row_count() {
            let text = text_column
                .and_then(|column| table.string(row, column))
                .unwrap_or_default();
            let color = color_column
                .and_then(|column| table.int(row, column))
                .unwrap_or(0) as u32
                & 0x00ff_ffff;
            let id = id_column
                .and_then(|column| table.int(row, column))
                .unwrap_or(0)
                .max(0) as u32;
            let group = group_column
                .and_then(|column| table.int(row, column))
                .unwrap_or(0)
                .max(0) as u32;
            let face = face_column
                .and_then(|column| table.string(row, column))
                .unwrap_or_default();
            entries.push(NameEntry {
                text,
                color,
                id,
                group,
                face,
            });
        }
        Ok(Self { entries })
    }

    /// Row `id`, or `None` for the empty entry and out-of-range ids
    /// (`update_name` ignores those).
    pub fn get(&self, id: i32) -> Option<&NameEntry> {
        if id <= 0 {
            return None;
        }
        self.entries.get(id as usize)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
impl NameTable {
    /// Append one row (the tests of the screens that read the registry).
    pub(crate) fn push(&mut self, entry: NameEntry) {
        self.entries.push(entry);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_index_rows_and_zero_is_empty() {
        let mut table = NameTable::default();
        table.entries.push(NameEntry {
            text: String::new(),
            color: 0,
            id: 0,
            group: 0,
            face: String::new(),
        });
        table.entries.push(NameEntry {
            text: "一樹".to_string(),
            color: 0x9999ff,
            id: 0,
            group: 9,
            face: "itsu".to_string(),
        });
        assert_eq!(table.get(0), None);
        assert_eq!(table.get(1).map(|entry| entry.text.as_str()), Some("一樹"));
        assert_eq!(table.get(1).map(|entry| entry.face.as_str()), Some("itsu"));
        assert_eq!(table.get(-1), None);
        assert_eq!(table.get(2), None);
    }
}
