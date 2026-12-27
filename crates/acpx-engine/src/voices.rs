//! Voice registry of `db_scripts.bin` (`voc_dat[]`).
//!
//! `proc_voc_play` and `proc_bgv_play` do not carry a file name: the operand is
//! `chr * VOC_MASK + idx` (`VOC_MASK` is `65536`), which `play_voc_id` and
//! `play_bgv_id` of `global.c` split into a row of `voc_dat[]` and a four-digit
//! sample number:
//!
//! ```text
//! 音声 識別子, サブフォルダ, 音声グループ, サンプル音声, サンプル音声数
//! ```
//!
//! The file is `<サブフォルダ>\<識別子><idx:04%04d>.ogg` inside `voc.bin`, and
//! the row's `音声グループ` selects the per-character volume/mute block of the
//! configuration screen (`system->snd_voice[group]`). Row 0 is the empty
//! entry, like the sound sheets of `db_sounds.bin`.

use anyhow::Result;

use crate::database::Database;

/// `VOC_MASK` of `global.h`: the sample number is the low 16 bits of the id.
pub const VOC_MASK: i32 = 65536;

/// One row of the `音声` sheet (`VOC_T`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VoiceEntry {
    /// Character identifier (`識別子`), the file-name stem.
    pub name: String,
    /// Sub folder under `voc.bin` (`サブフォルダ`), empty for the root.
    pub path: String,
    /// Voice group the per-character volume/mute controls index.
    pub group: u8,
}

/// Asset of one voice id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceFile {
    /// File stem inside `voc.bin` (`<name><idx:04>`).
    pub file: String,
    /// Voice group of the row.
    pub group: u8,
}

/// `voc_dat[]`, indexed by the identifier part of a voice id.
#[derive(Debug, Clone, Default)]
pub struct VoiceTable {
    entries: Vec<VoiceEntry>,
}

impl VoiceTable {
    /// Read the `音声` sheet. A sheet-less database yields an empty table.
    pub fn parse(database: &Database) -> Result<Self> {
        let Some(table) = database.table("音声") else {
            return Ok(Self::default());
        };
        let name_column = table.column_index("識別子");
        let path_column = table.column_index("サブフォルダ");
        let group_column = table.column_index("音声グループ");
        let mut entries = Vec::with_capacity(table.row_count());
        for row in 0..table.row_count() {
            let name = name_column
                .and_then(|column| table.string(row, column))
                .unwrap_or_default();
            let path = path_column
                .and_then(|column| table.string(row, column))
                .unwrap_or_default();
            let group = group_column
                .and_then(|column| table.int(row, column))
                .map(|group| group.clamp(0, 255) as u8)
                .unwrap_or(0);
            entries.push(VoiceEntry { name, path, group });
        }
        Ok(Self { entries })
    }

    /// Row `index` (`0` is the empty fallback entry).
    pub fn get(&self, index: usize) -> Option<&VoiceEntry> {
        self.entries.get(index)
    }

    /// Number of rows, including entry 0.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Asset of a voice id (`play_voc_id` / `play_bgv_id`): the identifier part
    /// picks the row, the low 16 bits the sample number. An id whose row or
    /// sample number is 0 names no file, which is the native "stop" case.
    pub fn file_for(&self, id: i32) -> Option<VoiceFile> {
        if id <= 0 {
            return None;
        }
        let chr = id / VOC_MASK;
        let idx = id % VOC_MASK;
        if chr <= 0 || idx <= 0 {
            return None;
        }
        let entry = self.entries.get(chr as usize)?;
        if entry.name.is_empty() {
            return None;
        }
        Some(VoiceFile {
            file: format!("{}{:04}", entry.name, idx),
            group: entry.group,
        })
    }

    /// Voice group of id, for the per-character volume lookup.
    pub fn group_for(&self, id: i32) -> Option<u8> {
        self.file_for(id).map(|voice| voice.group)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table() -> VoiceTable {
        VoiceTable {
            entries: vec![
                VoiceEntry::default(),
                VoiceEntry {
                    name: "kago".into(),
                    path: "kago".into(),
                    group: 0,
                },
                VoiceEntry {
                    name: "azus".into(),
                    path: "azus".into(),
                    group: 2,
                },
            ],
        }
    }

    #[test]
    fn a_voice_id_splits_into_a_row_and_a_sample_number() {
        let table = table();
        let voice = table.file_for(2 * VOC_MASK + 17).unwrap();
        assert_eq!(voice.file, "azus0017");
        assert_eq!(voice.group, 2);
        assert_eq!(table.file_for(1 * VOC_MASK + 9998).unwrap().file, "kago9998");
    }

    #[test]
    fn empty_rows_and_sample_zero_name_no_file() {
        let table = table();
        assert!(table.file_for(0).is_none());
        assert!(table.file_for(VOC_MASK).is_none());
        assert!(table.file_for(17).is_none());
        assert!(table.file_for(9 * VOC_MASK + 1).is_none());
        assert!(table.file_for(-1).is_none());
        assert_eq!(table.group_for(1 * VOC_MASK + 1), Some(0));
    }
}
