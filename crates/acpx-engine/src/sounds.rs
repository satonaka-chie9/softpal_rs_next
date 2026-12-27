//! Sound registry of `db_sounds.bin` (`SoundTable` / `SoundRegistry`).
//!
//! The bytecode never names an audio file: `proc_bgm_play`, `proc_amb_play`
//! and `proc_se_play` carry a numeric id, which the native engine uses as an
//! index into `bgm_dat[]`, `amb_dat[]` and `se_dat[]`. Those arrays are the
//! sheets of `db_sounds.bin`:
//!
//! ```text
//! ＢＧＭ    ID, ファイル, 音量, 区間ﾘﾋﾟｰﾄ, 曲名, 曲順   (18 rows)
//! 環境音    ID, ファイル, 音量                          (77 rows)
//! 効果音    ID, ファイル, 音量, H効果音, 試聴           (5381 rows)
//! エフェクト ID, ファイル                                (9 rows)
//! ```
//!
//! Row 0 of every sheet is the empty entry `get_*_index` falls back to, so
//! ids are 1-based. `ID` is the lookup name (`get_bgm_index`, `get_amb_index`
//! and `get_se_index` compare it case-insensitively), `ファイル` is the asset
//! stem under `snd.bin` and `音量` (when present) is the per-entry base volume
//! the native fades scale from.

use anyhow::Result;

use crate::database::{Database, DbTable};

/// Default per-entry volume when a sheet has no `音量` column.
pub const SOUND_VOLUME_DEFAULT: u8 = 100;

/// One row of a sound sheet (`BGM_T` / `AMB_T` / `SE_T`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SoundEntry {
    /// Registry name the bytecode/engine looks the entry up by.
    pub id: String,
    /// Asset stem (`play_*_file` appends `EXT_SND`).
    pub file: String,
    /// Base volume, `0..=100`.
    pub volume: u8,
    /// BGM gallery order (`曲順`); `0` means the row is not in the gallery.
    pub order: i32,
    /// BGM gallery title (`曲名`); empty for non-gallery rows.
    pub title: String,
}

/// One sound sheet, indexed by the id the built-ins carry.
#[derive(Debug, Clone, Default)]
pub struct SoundTable {
    entries: Vec<SoundEntry>,
}

impl SoundTable {
    /// Read one sheet of `db_sounds.bin`. A missing sheet yields an empty
    /// table, like a sheet-less database does for the other registries.
    pub fn parse(database: &Database, sheet: &str) -> Result<Self> {
        let Some(table) = database.table(sheet) else {
            return Ok(Self::default());
        };
        Ok(Self::from_table(table))
    }

    fn from_table(table: &DbTable) -> Self {
        let column = |name: &str| table.column_index(name);
        let id_column = column("ID");
        let file_column = column("ファイル");
        let volume_column = column("音量");
        let order_column = column("曲順");
        let title_column = column("曲名");
        let mut entries = Vec::with_capacity(table.row_count());
        for row in 0..table.row_count() {
            let id = id_column
                .and_then(|column| table.string(row, column))
                .unwrap_or_default();
            let file = file_column
                .and_then(|column| table.string(row, column))
                .unwrap_or_default();
            let volume = volume_column
                .and_then(|column| table.int(row, column))
                .map(|volume| volume.clamp(0, 100) as u8)
                .unwrap_or(SOUND_VOLUME_DEFAULT);
            let order = order_column
                .and_then(|column| table.int(row, column))
                .unwrap_or(0);
            let title = title_column
                .and_then(|column| table.string(row, column))
                .unwrap_or_default();
            entries.push(SoundEntry {
                id,
                file,
                volume,
                order,
                title,
            });
        }
        Self { entries }
    }

    /// Entry `id` (`0` is the empty fallback entry).
    pub fn get(&self, id: i32) -> Option<&SoundEntry> {
        if id < 0 {
            return None;
        }
        self.entries.get(id as usize)
    }

    /// Number of rows, including entry 0.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// `get_bgm_index` / `get_amb_index` / `get_se_index`: the first row whose
    /// `ID` matches `name`, or `0` when nothing matches.
    pub fn index_of(&self, name: &str) -> i32 {
        if name.is_empty() {
            return 0;
        }
        for (index, entry) in self.entries.iter().enumerate().skip(1) {
            if names_match(&entry.id, name) {
                return index as i32;
            }
        }
        0
    }

    /// Asset stem of entry `id`.
    pub fn file_for(&self, id: i32) -> Option<&str> {
        let entry = self.get(id)?;
        (!entry.file.is_empty()).then_some(entry.file.as_str())
    }

    /// `(unlocked, total)` of the music-gallery rows, as `get_music_col` of
    /// `lithium.c` counts them: entries with a `曲順` and a `曲名`. The gallery
    /// bitset is indexed by `曲順`, not by the row id.
    pub fn music_unlocks(&self, is_open: impl Fn(u32) -> bool) -> (usize, usize) {
        let mut unlocked = 0;
        let mut total = 0;
        for entry in &self.entries {
            if entry.order > 0 && !entry.title.is_empty() {
                total += 1;
                if is_open(entry.order as u32) {
                    unlocked += 1;
                }
            }
        }
        (unlocked, total)
    }
}

/// The native lookup uses `strcmpi`, which folds ASCII only; Japanese entry
/// names compare exactly.
fn names_match(entry: &str, name: &str) -> bool {
    entry == name || (entry.len() == name.len() && entry.eq_ignore_ascii_case(name))
}

/// The sound sheets of `db_sounds.bin`, in the order the native loader reads
/// them into `bgm_dat[]`, `amb_dat[]`, `se_dat[]` and `effect_dat[]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SoundKind {
    Bgm,
    Amb,
    Se,
    Effect,
}

/// The four sheets of `db_sounds.bin`, in the order the native loader reads
/// them into `bgm_dat[]`, `amb_dat[]`, `se_dat[]` and `effect_dat[]`.
#[derive(Debug, Clone, Default)]
pub struct SoundRegistry {
    pub bgm: SoundTable,
    pub amb: SoundTable,
    pub se: SoundTable,
    pub effect: SoundTable,
}

impl SoundRegistry {
    /// Parse every sound sheet. Sheets the install does not ship stay empty.
    pub fn parse(database: &Database) -> Result<Self> {
        Ok(Self {
            bgm: SoundTable::parse(database, "ＢＧＭ")?,
            amb: SoundTable::parse(database, "環境音")?,
            se: SoundTable::parse(database, "効果音")?,
            effect: SoundTable::parse(database, "エフェクト")?,
        })
    }

    /// Sheet of `kind`.
    pub fn table(&self, kind: SoundKind) -> &SoundTable {
        match kind {
            SoundKind::Bgm => &self.bgm,
            SoundKind::Amb => &self.amb,
            SoundKind::Se => &self.se,
            SoundKind::Effect => &self.effect,
        }
    }

    /// Row named `name`: the `get_bgm_index` / `get_amb_index` /
    /// `get_se_index` lookup plus the row it resolves to.
    pub fn find(&self, kind: SoundKind, name: &str) -> Option<&SoundEntry> {
        let table = self.table(kind);
        let id = table.index_of(name);
        if id <= 0 {
            return None;
        }
        table.get(id)
    }

    /// Total number of rows across the four sheets.
    pub fn entry_count(&self) -> usize {
        self.bgm.len() + self.amb.len() + self.se.len() + self.effect.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(entries: &[(&str, &str, u8)]) -> SoundTable {
        let mut table = SoundTable::default();
        table.entries.push(SoundEntry::default());
        for (id, file, volume) in entries {
            table.entries.push(SoundEntry {
                id: (*id).to_string(),
                file: (*file).to_string(),
                volume: *volume,
                ..SoundEntry::default()
            });
        }
        table
    }

    #[test]
    fn sound_names_map_back_to_indices() {
        let table = table(&[
            ("amb_foresnight", "amb_foresnight", 100),
            ("amb_川a", "17_amb_river", 80),
        ]);
        assert_eq!(table.index_of("amb_foresnight"), 1);
        // `strcmpi` folds ASCII case.
        assert_eq!(table.index_of("AMB_FORESNIGHT"), 1);
        // `strcmpi` folds ASCII inside a Japanese name too.
        assert_eq!(table.index_of("amb_川a"), 2);
        assert_eq!(table.index_of("amb_川A"), 2);
        assert_eq!(table.index_of("amb_川b"), 0);
        assert_eq!(table.index_of(""), 0);
        assert_eq!(table.index_of("missing"), 0);
        // Entry 0 is the empty fallback: no file.
        assert_eq!(table.file_for(0), None);
        assert_eq!(table.file_for(2), Some("17_amb_river"));
        assert_eq!(table.file_for(9), None);
        assert_eq!(table.file_for(-1), None);
    }

    #[test]
    fn music_gallery_counts_only_titled_ordered_rows() {
        let mut table = table(&[("bgm_a", "bgm_a", 100), ("bgm_b", "bgm_b", 100)]);
        table.entries[1].order = 3;
        table.entries[1].title = "A".to_string();
        table.entries[2].order = 0;
        table.entries[2].title = "B".to_string();
        table.entries.push(SoundEntry {
            order: 4,
            title: "C".to_string(),
            ..SoundEntry::default()
        });
        assert_eq!(table.music_unlocks(|_| false), (0, 2));
        assert_eq!(table.music_unlocks(|order| order == 4), (1, 2));
        assert_eq!(table.music_unlocks(|order| order == 3 || order == 4), (2, 2));
        // A bit for an order no row uses does not count.
        assert_eq!(table.music_unlocks(|_| true), (2, 2));
    }

    #[test]
    fn empty_files_stay_unresolved() {
        let table = table(&[("amb_民家a", "", 100)]);
        assert_eq!(table.index_of("amb_民家a"), 1);
        assert_eq!(table.file_for(1), None);
    }
}
