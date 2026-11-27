//! `ESC-ARC2` archive reader for the ACPX (Escude) engine.
//!
//! ```text
//! offset 0  : "ESC-ARC2"          magic
//! offset 8  : u32                 key-stream seed
//! offset 12 : u32                 member count        (xor key)
//! offset 16 : u32                 name-table length   (xor key)
//! offset 20 : count * 12 bytes    index, 4 bytes at a time xor the key stream
//! offset 20 + count * 12
//!           : name-table length   NUL separated member names, plain text
//! then      : member payloads     see `lzw` for the compressed form
//! ```
//!
//! Index record: `name offset (into the name table)`, `payload offset`,
//! `payload length`. The key stream starts at the seed and every member is a
//! `u32` xor with the next key. Members whose payload begins with `acp\0`
//! are LZW compressed; images (PNG) and audio (OGG) are stored verbatim.
//!
//! This matches the native reader in `haison.exe` (`0x4ed557`): the 20 byte
//! header is read, the 8 magic bytes are compared against a constant table,
//! the member count and the name-table length are decrypted with the first
//! two keys, the index is allocated and decrypted with the following keys and
//! members are located by name. It also matches the public GARbro
//! `ArcBIN.cs` implementation of the same format, including the key update
//! function.

use anyhow::{bail, Context, Result};
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use crate::lzw;

/// Magic of an `ESC-ARC2` archive.
pub const ESC_ARC2_MAGIC: &[u8; 8] = b"ESC-ARC2";
/// Header length: magic plus three 32-bit words.
const HEADER_LEN: u64 = 20;
/// Length of one index record.
const INDEX_RECORD_LEN: u64 = 12;
/// Xor constant of the key-stream update.
const KEY_XOR: u32 = 0x65ac_9365;
/// Prefix bytes inspected to detect a compressed member.
const PAYLOAD_PROBE_LEN: u64 = 8;

/// One member of an archive.
#[derive(Debug, Clone)]
pub struct ArchiveEntry {
    /// Member name as stored in the archive (`adv\adv.c`, `z_flow_main.bin`).
    pub name: String,
    /// Offset of the payload inside the archive file.
    pub offset: u64,
    /// Stored payload length.
    pub compressed_size: u64,
    /// Declared size after decompression (equal to `compressed_size` when the
    /// payload is stored verbatim).
    pub uncompressed_size: u64,
    /// True when the payload starts with the `acp` magic.
    pub is_compressed: bool,
    /// Reserved; the format carries no per-member flags.
    pub flags: u32,
}

impl ArchiveEntry {
    /// Member name with archive-native separators replaced by `/`.
    pub fn path(&self) -> String {
        self.name.replace('\\', "/")
    }
}

/// Key stream used to xor the archive header and index.
struct KeyStream {
    state: u32,
}

impl KeyStream {
    fn new(seed: u32) -> Self {
        Self { state: seed }
    }

    fn next_key(&mut self) -> u32 {
        let state = self.state ^ KEY_XOR;
        let mixed = state ^ (((state >> 1) ^ state) >> 3) ^ (((state << 1) ^ state) << 3);
        self.state = mixed;
        mixed
    }
}

/// An opened `ESC-ARC2` archive.
pub struct Archive {
    path: PathBuf,
    file: File,
    entries: Vec<ArchiveEntry>,
    name_to_index: HashMap<String, usize>,
}

impl Archive {
    /// Open an archive and read its index.
    pub fn open(path: &Path) -> Result<Self> {
        let mut file = File::open(path)
            .with_context(|| format!("failed to open archive {}", path.display()))?;

        let mut header = [0u8; HEADER_LEN as usize];
        file.read_exact(&mut header)
            .with_context(|| format!("failed to read the header of {}", path.display()))?;
        if &header[..8] != ESC_ARC2_MAGIC {
            bail!(
                "{} is not an ESC-ARC2 archive (magic {:02x?})",
                path.display(),
                &header[..8]
            );
        }
        let seed = u32::from_le_bytes([header[8], header[9], header[10], header[11]]);
        let mut keys = KeyStream::new(seed);
        let count = u32::from_le_bytes([header[12], header[13], header[14], header[15]])
            ^ keys.next_key();
        let names_len = u32::from_le_bytes([header[16], header[17], header[18], header[19]])
            ^ keys.next_key();
        let count = count as u64;
        if count > 1_000_000 {
            bail!("{} declares an implausible {} members", path.display(), count);
        }

        let index_len = count * INDEX_RECORD_LEN;
        let mut index = vec![0u8; index_len as usize];
        file.read_exact(&mut index)
            .with_context(|| format!("failed to read the index of {}", path.display()))?;
        for chunk in index.chunks_exact_mut(4) {
            let value = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) ^ keys.next_key();
            chunk.copy_from_slice(&value.to_le_bytes());
        }

        let mut names = vec![0u8; names_len as usize];
        file.read_exact(&mut names)
            .with_context(|| format!("failed to read the name table of {}", path.display()))?;

        let name_at = |offset: usize| -> &[u8] {
            let tail = &names[offset.min(names.len())..];
            match tail.iter().position(|byte| *byte == 0) {
                Some(end) => &tail[..end],
                None => tail,
            }
        };

        let mut entries = Vec::with_capacity(count as usize);
        let mut name_to_index = HashMap::with_capacity(count as usize);
        for record in index.chunks_exact(INDEX_RECORD_LEN as usize) {
            let name_offset = u32::from_le_bytes([record[0], record[1], record[2], record[3]]);
            let offset = u32::from_le_bytes([record[4], record[5], record[6], record[7]]);
            let length = u32::from_le_bytes([record[8], record[9], record[10], record[11]]);
            if name_offset as usize >= names.len() {
                bail!(
                    "{} has an index record pointing outside the name table",
                    path.display()
                );
            }
            let name = String::from_utf8_lossy(name_at(name_offset as usize)).into_owned();
            name_to_index.insert(name.clone(), entries.len());
            entries.push(ArchiveEntry {
                name,
                offset: u64::from(offset),
                compressed_size: u64::from(length),
                uncompressed_size: u64::from(length),
                is_compressed: false,
                flags: 0,
            });
        }

        // Probe every payload for the `acp` magic so callers know the decoded
        // size before reading a member.
        for entry in &mut entries {
            if entry.compressed_size < PAYLOAD_PROBE_LEN {
                continue;
            }
            file.seek(SeekFrom::Start(entry.offset))?;
            let mut probe = [0u8; PAYLOAD_PROBE_LEN as usize];
            if file.read_exact(&mut probe).is_err() {
                continue;
            }
            if lzw::is_acp_payload(&probe) {
                entry.is_compressed = true;
                if let Some(size) = lzw::declared_size(&probe) {
                    entry.uncompressed_size = size as u64;
                }
            }
        }

        Ok(Self {
            path: path.to_path_buf(),
            file,
            entries,
            name_to_index,
        })
    }

    /// Path this archive was opened from.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// All members in archive order.
    pub fn entries(&self) -> &[ArchiveEntry] {
        &self.entries
    }

    /// Look an entry up by its stored name.
    pub fn get_entry(&self, name: &str) -> Option<&ArchiveEntry> {
        self.name_to_index.get(name).map(|&i| &self.entries[i])
    }

    /// Read a member and return its final bytes (decompressing `acp` members).
    pub fn read_entry(&mut self, entry: &ArchiveEntry) -> Result<Vec<u8>> {
        let mut raw = vec![0u8; entry.compressed_size as usize];
        self.file.seek(SeekFrom::Start(entry.offset))?;
        self.file.read_exact(&mut raw).with_context(|| {
            format!(
                "failed to read member {} from {}",
                entry.name,
                self.path.display()
            )
        })?;

        if !lzw::is_acp_payload(&raw) {
            return Ok(raw);
        }
        lzw::decompress_acp(&raw)
            .with_context(|| format!("failed to decompress member {}", entry.name))
    }

    /// Read a member by name.
    pub fn read_named(&mut self, name: &str) -> Result<Option<Vec<u8>>> {
        // Fast path: exact match.
        let entry = if let Some(entry) = self.get_entry(name).cloned() {
            entry
        } else {
            // Fallback: case-insensitive, separator-normalized match.
            // Archive member names use Windows backslashes; callers on Linux may
            // supply forward slashes, or the casing may differ between builds.
            let normalized = name.to_ascii_lowercase().replace('\\', "/");
            match self
                .entries
                .iter()
                .find(|e| e.name.to_ascii_lowercase().replace('\\', "/") == normalized)
                .cloned()
            {
                Some(entry) => entry,
                None => return Ok(None),
            }
        };
        self.read_entry(&entry).map(Some)
    }

    /// Write every member under `output_dir`, preserving sub-directories.
    pub fn extract_all(&mut self, output_dir: &Path) -> Result<()> {
        std::fs::create_dir_all(output_dir)?;
        let entries = self.entries.clone();
        for entry in entries {
            if entry.name.is_empty() || entry.compressed_size == 0 {
                continue;
            }
            let relative = entry.path();
            let target = output_dir.join(&relative);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let data = self.read_entry(&entry)?;
            std::fs::write(&target, data)?;
        }
        Ok(())
    }
}

/// Loads and caches the archives of a game installation.
pub struct ArchiveManager {
    archives: HashMap<String, Archive>,
    game_root: PathBuf,
}

impl ArchiveManager {
    /// Archives shipped by ACPX titles.
    pub const KNOWN_ARCHIVES: [&'static str; 9] = [
        "data.bin", "script.bin", "ev.bin", "bg.bin", "gfx.bin", "snd.bin", "st.bin", "voc.bin",
        "haison.bin",
    ];

    /// Open every archive that exists in `game_root`.
    pub async fn new(game_root: &Path) -> Result<Self> {
        let mut archives = HashMap::new();
        for name in Self::KNOWN_ARCHIVES {
            let path = game_root.join(name);
            if !path.exists() {
                continue;
            }
            match Archive::open(&path) {
                Ok(archive) => {
                    log::info!("{}: {} members", name, archive.entries().len());
                    archives.insert(name.to_string(), archive);
                }
                Err(error) => log::warn!("cannot open {}: {error:#}", path.display()),
            }
        }
        Ok(Self {
            archives,
            game_root: game_root.to_path_buf(),
        })
    }

    /// Borrow an opened archive.
    pub fn get_archive(&mut self, name: &str) -> Option<&mut Archive> {
        self.archives.get_mut(name)
    }

    /// Read a member from an archive, decompressing it when needed.
    pub fn get_file(&mut self, archive_name: &str, file_name: &str) -> Option<Vec<u8>> {
        let archive = self.archives.get_mut(archive_name)?;
        match archive.read_named(file_name) {
            Ok(data) => data,
            Err(error) => {
                log::warn!("cannot read {file_name} from {archive_name}: {error:#}");
                None
            }
        }
    }

    /// Member names of an archive.
    pub fn list_files(&self, archive_name: &str) -> Option<Vec<String>> {
        self.archives
            .get(archive_name)
            .map(|archive| archive.entries().iter().map(|e| e.name.clone()).collect())
    }

    /// Directory the archives were opened from.
    pub fn game_root(&self) -> &Path {
        &self.game_root
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archive_magic_is_stable() {
        assert_eq!(ESC_ARC2_MAGIC, b"ESC-ARC2");
    }

    /// The key stream is bit-for-bit the native one. `script.bin` of the
    /// verified install stores 527 members and a 9919 byte name table with a
    /// seed of 0x3a17fd5e, so the first two keys must decrypt to exactly
    /// those values.
    #[test]
    fn key_stream_matches_the_native_reader() {
        let mut keys = KeyStream::new(0x3a17_fd5e);
        assert_eq!(0x57da_2578u32 ^ keys.next_key(), 527);
        assert_eq!(0x83c1_cedeu32 ^ keys.next_key(), 9919);
    }

    #[test]
    fn decrypting_a_record_is_reversible() {
        // A key stream is an xor pad, so applying it twice restores the data.
        let mut keys = KeyStream::new(0x1234_5678);
        let plain = [1u32, 2, 3, 4];
        let mut cipher = Vec::new();
        for value in plain {
            cipher.extend_from_slice(&(value ^ keys.next_key()).to_le_bytes());
        }
        let mut keys = KeyStream::new(0x1234_5678);
        let mut restored = Vec::new();
        for chunk in cipher.chunks_exact(4) {
            let value =
                u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) ^ keys.next_key();
            restored.extend_from_slice(&value.to_le_bytes());
        }
        for (chunk, expected) in restored.chunks_exact(4).zip(plain) {
            assert_eq!(
                u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]),
                expected
            );
        }
    }

    #[test]
    fn entry_paths_use_forward_slashes() {
        let entry = ArchiveEntry {
            name: "adv\\adv.c".to_string(),
            offset: 0,
            compressed_size: 0,
            uncompressed_size: 0,
            is_compressed: true,
            flags: 0,
        };
        assert_eq!(entry.path(), "adv/adv.c");
    }
}
