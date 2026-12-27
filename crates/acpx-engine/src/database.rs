//! `mdb` database files of the ACPX engine (`data/db_scripts.bin`,
//! `db_graphics.bin`, `db_sounds.bin`, `db_localize.bin`).
//!
//! ```text
//! offset 0 : "mdb\0"
//! repeated until a zero word:
//!   u32 sheet_size
//!   sheet header, sheet_size bytes:
//!     u32 sheet name offset   (into this sheet's text blob)
//!     u32 column count
//!     column count * { u16 kind, u16 size, u32 name offset }
//!   u32 row data size
//!   row data, row data size bytes (rows are packed column values)
//!   u32 text size
//!   text blob, text size bytes (NUL separated Shift-JIS strings)
//! ```
//!
//! Strings in the header and in `kind == 4` columns are offsets into the
//! sheet's own text blob; the native loader rebases them onto the blob at load
//! time (`db_load` in the recovered `misc/game.c`), which is what this module
//! resolves on demand.
//!
//! Column kinds: `1` integer, `2` float, `3` fixed-size string, `4` string.
//! Only kinds `1` and `4` are needed by the sheets this port reads so far; the
//! other kinds are kept as raw bytes.

use anyhow::{bail, Result};

/// Magic of an `mdb` file.
pub const DB_MAGIC: &[u8; 4] = b"mdb\0";
/// Column kind: little-endian integer.
pub const KIND_INT: u16 = 1;
/// Column kind: little-endian float.
pub const KIND_FLOAT: u16 = 2;
/// Column kind: fixed-size string.
pub const KIND_FIXED_STRING: u16 = 3;
/// Column kind: string offset into the sheet text blob.
pub const KIND_STRING: u16 = 4;

/// One column of a sheet.
#[derive(Debug, Clone)]
pub struct DbColumn {
    pub kind: u16,
    pub size: u16,
    pub name: String,
}

/// One sheet (table) of a database file.
#[derive(Debug, Clone)]
pub struct DbTable {
    pub name: String,
    pub columns: Vec<DbColumn>,
    /// Packed rows; each row is `row_size()` bytes.
    pub rows: Vec<Vec<u8>>,
    text: Vec<u8>,
}

impl DbTable {
    /// Total size of one row.
    pub fn row_size(&self) -> usize {
        self.columns.iter().map(|column| column.size as usize).sum()
    }

    /// Byte offset of a column inside a row.
    fn column_offset(&self, column: usize) -> Option<usize> {
        if column >= self.columns.len() {
            return None;
        }
        Some(
            self.columns[..column]
                .iter()
                .map(|column| column.size as usize)
                .sum(),
        )
    }

    /// Number of rows.
    pub fn row_count(&self) -> usize {
        self.rows.len()
    }

    /// String value of a `KIND_STRING` column.
    pub fn string(&self, row: usize, column: usize) -> Option<String> {
        let row_bytes = self.rows.get(row)?;
        if self.columns.get(column)?.kind != KIND_STRING {
            return None;
        }
        let at = self.column_offset(column)?;
        let offset = u32::from_le_bytes([
            *row_bytes.get(at)?,
            *row_bytes.get(at + 1)?,
            *row_bytes.get(at + 2)?,
            *row_bytes.get(at + 3)?,
        ]);
        let start = offset as usize;
        if start >= self.text.len() {
            return Some(String::new());
        }
        let tail = &self.text[start..];
        let end = tail.iter().position(|byte| *byte == 0).unwrap_or(tail.len());
        let (decoded, _, _) = encoding_rs::SHIFT_JIS.decode(&tail[..end]);
        Some(decoded.into_owned())
    }

    /// Integer value of a `KIND_INT` column. Integer columns are 1, 2 or 4
    /// bytes wide in this database format (`変数.スコープ` is a single byte),
    /// and narrower values are sign-extended like the native struct load.
    pub fn int(&self, row: usize, column: usize) -> Option<i32> {
        let row_bytes = self.rows.get(row)?;
        let info = self.columns.get(column)?;
        if info.kind != KIND_INT {
            return None;
        }
        let at = self.column_offset(column)?;
        match info.size {
            1 => Some(*row_bytes.get(at)? as i8 as i32),
            2 => Some(i16::from_le_bytes([
                *row_bytes.get(at)?,
                *row_bytes.get(at + 1)?,
            ]) as i32),
            4 => Some(i32::from_le_bytes([
                *row_bytes.get(at)?,
                *row_bytes.get(at + 1)?,
                *row_bytes.get(at + 2)?,
                *row_bytes.get(at + 3)?,
            ])),
            _ => None,
        }
    }

    /// Index of a column by name.
    pub fn column_index(&self, name: &str) -> Option<usize> {
        self.columns.iter().position(|column| column.name == name)
    }
}

/// A parsed database file.
#[derive(Debug, Clone, Default)]
pub struct Database {
    pub tables: Vec<DbTable>,
}

impl Database {
    /// Parse a whole `mdb` file.
    pub fn parse(data: &[u8]) -> Result<Self> {
        if data.len() < 8 || &data[..4] != DB_MAGIC {
            bail!("not an mdb database");
        }
        let word = |at: usize| -> Option<u32> {
            Some(u32::from_le_bytes([
                *data.get(at)?,
                *data.get(at + 1)?,
                *data.get(at + 2)?,
                *data.get(at + 3)?,
            ]))
        };

        let mut tables = Vec::new();
        let mut at = 4usize;
        loop {
            let sheet_size = match word(at) {
                Some(size) => size as usize,
                None => bail!("truncated mdb sheet header at {at}"),
            };
            if sheet_size == 0 {
                break;
            }
            let header = at + 4;
            let name_offset = word(header).unwrap_or(0);
            let column_count = word(header + 4).unwrap_or(0) as usize;
            if header + 8 + column_count * 8 > data.len() {
                bail!("truncated mdb column list at {at}");
            }
            let mut columns = Vec::with_capacity(column_count);
            let mut names = Vec::with_capacity(column_count);
            for index in 0..column_count {
                let column = header + 8 + index * 8;
                let kind = u16::from_le_bytes([data[column], data[column + 1]]);
                let size = u16::from_le_bytes([data[column + 2], data[column + 3]]);
                let col_name_offset = word(column + 4).unwrap_or(0);
                names.push(col_name_offset);
                columns.push(DbColumn {
                    kind,
                    size,
                    name: String::new(),
                });
            }

            let data_size_at = at + 4 + sheet_size;
            let data_size = match word(data_size_at) {
                Some(size) => size as usize,
                None => bail!("truncated mdb row block at {data_size_at}"),
            };
            let data_at = data_size_at + 4;
            if data_at + data_size > data.len() {
                bail!("mdb row block at {data_at} runs past the file");
            }
            let text_size_at = data_at + data_size;
            let text_size = match word(text_size_at) {
                Some(size) => size as usize,
                None => bail!("truncated mdb text block at {text_size_at}"),
            };
            let text_at = text_size_at + 4;
            if text_at + text_size > data.len() {
                bail!("mdb text block at {text_at} runs past the file");
            }

            let mut table = DbTable {
                name: String::new(),
                columns,
                rows: Vec::new(),
                text: data[text_at..text_at + text_size].to_vec(),
            };
            let resolve = |offset: u32| -> String {
                let start = offset as usize;
                if start >= table.text.len() {
                    return String::new();
                }
                let tail = &table.text[start..];
                let end = tail
                    .iter()
                    .position(|byte| *byte == 0)
                    .unwrap_or(tail.len());
                let (decoded, _, _) = encoding_rs::SHIFT_JIS.decode(&tail[..end]);
                decoded.into_owned()
            };
            table.name = resolve(name_offset);
            for (column, name_offset) in table.columns.iter_mut().zip(names) {
                column.name = resolve(name_offset);
            }

            let row_size: usize = table.columns.iter().map(|column| column.size as usize).sum();
            if row_size > 0 {
                for chunk in data[data_at..data_at + data_size].chunks_exact(row_size) {
                    table.rows.push(chunk.to_vec());
                }
            }

            tables.push(table);
            at = text_at + text_size;
        }

        Ok(Self { tables })
    }

    /// Look a sheet up by name.
    pub fn table(&self, name: &str) -> Option<&DbTable> {
        self.tables.iter().find(|table| table.name == name)
    }
}

/// One row of the `スクリプト` sheet of `db_scripts.bin`.
#[derive(Debug, Clone, Default)]
pub struct ScriptEntry {
    /// Registration name, used as a script constant (`script_dat[i].name`).
    pub name: String,
    /// Script file stem; the engine opens `<file>.bin` and `<file>.001`.
    pub file: String,
    /// Display title.
    pub title: String,
}

/// The script registry (`script_dat[]`): the array index is the script id the
/// bytecode uses in `proc_call`, `set_pass` and packed return addresses.
#[derive(Debug, Clone, Default)]
pub struct ScriptTable {
    entries: Vec<ScriptEntry>,
}

impl ScriptTable {
    /// Read the `スクリプト` sheet of a `db_scripts.bin`.
    pub fn from_database(database: &Database) -> Result<Self> {
        let table = match database.table("スクリプト") {
            Some(table) => table,
            None => bail!("db_scripts has no スクリプト sheet"),
        };
        let name_column = table
            .column_index("ID")
            .ok_or_else(|| anyhow::anyhow!("スクリプト sheet has no ID column"))?;
        let file_column = table
            .column_index("ファイル")
            .ok_or_else(|| anyhow::anyhow!("スクリプト sheet has no ファイル column"))?;
        let title_column = table.column_index("タイトル");

        let mut entries = Vec::with_capacity(table.row_count());
        for row in 0..table.row_count() {
            entries.push(ScriptEntry {
                name: table.string(row, name_column).unwrap_or_default(),
                file: table.string(row, file_column).unwrap_or_default(),
                title: title_column
                    .and_then(|column| table.string(row, column))
                    .unwrap_or_default(),
            });
        }
        Ok(Self { entries })
    }

    /// Number of registered scripts (including the unused slot 0).
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True when no script is registered.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Script file stem of an id.
    pub fn file_for(&self, id: u32) -> Option<&str> {
        let entry = self.entries.get(id as usize)?;
        if entry.file.is_empty() {
            None
        } else {
            Some(entry.file.as_str())
        }
    }

    /// Entry of an id.
    pub fn entry(&self, id: u32) -> Option<&ScriptEntry> {
        self.entries.get(id as usize)
    }

    /// Id of a registration name.
    pub fn id_for_name(&self, name: &str) -> Option<u32> {
        self.entries
            .iter()
            .position(|entry| entry.name == name)
            .map(|index| index as u32)
    }

    /// Id of a script file stem.
    pub fn id_for_file(&self, file: &str) -> Option<u32> {
        self.entries
            .iter()
            .position(|entry| entry.file == file)
            .map(|index| index as u32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct SheetWriter {
        text: Vec<u8>,
    }

    impl SheetWriter {
        /// The native files store Shift-JIS, so the test writer does too.
        fn intern(&mut self, value: &str) -> u32 {
            let offset = self.text.len() as u32;
            let (bytes, _, _) = encoding_rs::SHIFT_JIS.encode(value);
            self.text.extend_from_slice(&bytes);
            self.text.push(0);
            offset
        }
    }

    /// Build an `mdb` file with one sheet, mirroring the native writer.
    /// `rows` hold, per column, either a string (appended to the text blob) or
    /// a raw integer value for `KIND_INT` columns.
    fn build_db(
        sheet: &str,
        columns: &[(&str, u16, u16)],
        rows: &[Vec<RowValue>],
    ) -> Vec<u8> {
        let mut writer = SheetWriter { text: Vec::new() };
        let sheet_name = writer.intern(sheet);
        let column_names: Vec<u32> = columns
            .iter()
            .map(|(name, _, _)| writer.intern(name))
            .collect();

        let mut header = Vec::new();
        header.extend_from_slice(&sheet_name.to_le_bytes());
        header.extend_from_slice(&(columns.len() as u32).to_le_bytes());
        for ((_, kind, size), name) in columns.iter().zip(&column_names) {
            header.extend_from_slice(&kind.to_le_bytes());
            header.extend_from_slice(&size.to_le_bytes());
            header.extend_from_slice(&name.to_le_bytes());
        }

        let mut data = Vec::new();
        for row in rows {
            for (index, value) in row.iter().enumerate() {
                match value {
                    RowValue::Str(text) => {
                        let offset = writer.intern(text);
                        data.extend_from_slice(&offset.to_le_bytes());
                    }
                    RowValue::Int(value) => data.extend_from_slice(&value.to_le_bytes()),
                }
                let _ = index;
            }
        }

        let mut out = Vec::new();
        out.extend_from_slice(DB_MAGIC);
        out.extend_from_slice(&(header.len() as u32).to_le_bytes());
        out.extend_from_slice(&header);
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&data);
        out.extend_from_slice(&(writer.text.len() as u32).to_le_bytes());
        out.extend_from_slice(&writer.text);
        out.extend_from_slice(&0u32.to_le_bytes());
        out
    }

    enum RowValue {
        Str(String),
        Int(u32),
    }

    fn script_columns() -> [(&'static str, u16, u16); 3] {
        [
            ("ID", KIND_STRING, 4),
            ("ファイル", KIND_STRING, 4),
            ("タイトル", KIND_STRING, 4),
        ]
    }

    #[test]
    fn parses_a_script_sheet() {
        let rows = vec![
            vec![
                RowValue::Str(String::new()),
                RowValue::Str(String::new()),
                RowValue::Str(String::new()),
            ],
            vec![
                RowValue::Str("z_flow_main".into()),
                RowValue::Str("z_flow_main".into()),
                RowValue::Str(String::new()),
            ],
            vec![
                RowValue::Str("prologue".into()),
                RowValue::Str("a_prologue_01_01".into()),
                RowValue::Str("序章".into()),
            ],
        ];
        let blob = build_db("スクリプト", &script_columns(), &rows);
        let database = Database::parse(&blob).unwrap();
        let table = database.table("スクリプト").unwrap();
        assert_eq!(table.row_count(), 3);
        assert_eq!(table.column_index("ファイル"), Some(1));
        assert_eq!(table.string(1, 1).as_deref(), Some("z_flow_main"));

        let scripts = ScriptTable::from_database(&database).unwrap();
        assert_eq!(scripts.len(), 3);
        assert_eq!(scripts.file_for(1), Some("z_flow_main"));
        assert_eq!(scripts.id_for_name("prologue"), Some(2));
        assert_eq!(scripts.id_for_file("a_prologue_01_01"), Some(2));
        assert_eq!(scripts.entry(2).unwrap().title, "序章");
        assert_eq!(scripts.file_for(0), None);
        assert_eq!(scripts.file_for(9), None);
    }

    #[test]
    fn integer_columns_read_as_numbers() {
        let columns = [("ID", KIND_STRING, 4u16), ("値", KIND_INT, 4)];
        let rows = vec![vec![RowValue::Str("one".into()), RowValue::Int(7)]];
        let blob = build_db("シート", &columns, &rows);
        let database = Database::parse(&blob).unwrap();
        let table = &database.tables[0];
        assert_eq!(table.name, "シート");
        assert_eq!(table.int(0, 1), Some(7));
        assert_eq!(table.string(0, 1), None);
        assert_eq!(table.string(0, 0).as_deref(), Some("one"));
    }

    #[test]
    fn rejects_foreign_files() {
        assert!(Database::parse(b"nope\0\0\0\0").is_err());
        assert!(Database::parse(b"mdb\0").is_err());
    }
}
