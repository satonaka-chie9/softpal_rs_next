//! Save file I/O of `sys\file.c` and `global.c`.
//!
//! The native engine keeps every slot in `<save_path>\save\`:
//! `save_%03d.dat` (`NSAVE_MAX` 200), `quick_save_%03d.dat` (`QSAVE_MAX` 10)
//! and `auto_save_%03d.dat` (`ASAVE_MAX` 1). Each file carries the native
//! `SAVEDATA` image, its crc32 and the preview thumbnail
//! (see [`crate::savefile`]).
//!
//! This manager mirrors the small registry the native screens keep on top of
//! the files: `exist[]` / `file_time[]` from `init_storage`, the
//! `update_latest_file` scan, the `get_qsave_date` display order of the
//! popup's quick-load strip and the rotating target of Q.SAVE.

use crate::savefile::{LoadSaveError, SaveRecord, SaveTime, ASAVE_INDEX, NSAVE_MAX, QSAVE_INDEX, QSAVE_MAX, SAVE_MAX};
use std::fs;
use std::path::{Path, PathBuf};

/// The save folder and the per-slot file state the screens read.
pub struct SaveManager {
    save_dir: PathBuf,
    /// `exist[SAVE_MAX]` of `sys/file.c`.
    exist: Vec<bool>,
    /// `file_time[SAVE_MAX]` of `sys/file.c`.
    times: Vec<Option<SaveTime>>,
}

impl SaveManager {
    /// Open (and create) the save directory of a user root.
    pub fn new(user_root: &Path) -> Self {
        let save_dir = user_root.join("save");
        if let Err(error) = fs::create_dir_all(&save_dir) {
            log::warn!("save: cannot create {:?}: {error:#}", save_dir);
        }
        let mut manager = Self {
            save_dir,
            exist: vec![false; SAVE_MAX],
            times: vec![None; SAVE_MAX],
        };
        manager.refresh();
        manager
    }

    /// Path of one slot (`get_save_path` of `global.c`).
    pub fn slot_path(&self, index: usize) -> Option<PathBuf> {
        crate::save_state::SaveKind::file_name(index).map(|name| self.save_dir.join(name))
    }

    /// `file_gettime` for every slot: existence and the file write time.
    pub fn refresh(&mut self) {
        for index in 0..SAVE_MAX {
            let (exist, time) = match self.slot_path(index) {
                Some(path) => match fs::metadata(&path).and_then(|meta| meta.modified()) {
                    Ok(modified) => {
                        let seconds = modified
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|age| age.as_secs())
                            .unwrap_or(0);
                        (true, Some(SaveTime::from_unix_seconds_local(seconds)))
                    }
                    Err(_) => (false, None),
                },
                None => (false, None),
            };
            self.exist[index] = exist;
            self.times[index] = time;
        }
    }

    /// `exist[num]`.
    pub fn exists(&self, index: usize) -> bool {
        self.exist.get(index).copied().unwrap_or(false)
    }

    /// `file_time[num]`.
    pub fn time(&self, index: usize) -> Option<SaveTime> {
        self.times.get(index).copied().flatten()
    }

    /// Unix seconds of a slot's write time, for the popup date strip.
    pub fn time_seconds(&self, index: usize) -> Option<u64> {
        self.time(index).map(|time| time.to_unix_seconds())
    }

    /// `update_latest_file`: the newest save among the normal slots, which
    /// the title screen's CONTINUE loads and the file tabs mark with NEW.
    pub fn latest(&self) -> Option<usize> {
        latest_in(&self.exist, &self.times, 0..NSAVE_MAX)
    }

    /// `update_quick_latest_file`.
    pub fn quick_latest(&self) -> Option<usize> {
        latest_in(&self.exist, &self.times, QSAVE_INDEX..QSAVE_INDEX + QSAVE_MAX)
    }

    /// Whether any save file exists at all (title CONTINUE/LOAD enable).
    pub fn any_exists(&self) -> bool {
        self.exist.iter().any(|exist| *exist)
    }

    /// `get_qsave_date`: the quick slots in the popup's display order —
    /// newest first, missing slots after that in index order.
    pub fn qsave_order(&self) -> Vec<usize> {
        let mut order: Vec<usize> = (0..QSAVE_MAX).collect();
        let seconds = |index: usize| self.time_seconds(QSAVE_INDEX + index).unwrap_or(0);
        order.sort_by(|a, b| seconds(*b).cmp(&seconds(*a)).then(b.cmp(a)));
        order
    }

    /// The slot Q.SAVE writes: `QSAVE_INDEX + qsave_order[QSAVE_MAX-1]` — the
    /// oldest existing quick save, or the lowest free slot.
    pub fn qsave_target(&self) -> usize {
        QSAVE_INDEX + self.qsave_order()[QSAVE_MAX - 1]
    }

    /// The slot `proc_auto_save` writes: `ASAVE_INDEX + asave_order[ASAVE_MAX-1]`.
    pub fn asave_target(&self) -> usize {
        ASAVE_INDEX
    }

    /// `save_game_data`: write one record and refresh the registry.
    pub fn write(&mut self, index: usize, record: &SaveRecord) -> std::io::Result<()> {
        let path = self
            .slot_path(index)
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "bad slot"))?;
        fs::write(&path, record.to_bytes())?;
        self.refresh();
        Ok(())
    }

    /// `load_game_data`: read one record.
    pub fn read(&self, index: usize) -> Result<SaveRecord, LoadSaveError> {
        let path = self
            .slot_path(index)
            .ok_or(LoadSaveError::Missing)?;
        let bytes = fs::read(&path).map_err(|_| LoadSaveError::Missing)?;
        SaveRecord::from_bytes(&bytes)
    }

    /// `delete_data` of `sys/file.c`.
    pub fn delete(&mut self, index: usize) {
        if let Some(path) = self.slot_path(index) {
            if let Err(error) = fs::remove_file(&path) {
                if error.kind() != std::io::ErrorKind::NotFound {
                    log::warn!("save: cannot delete {path:?}: {error:#}");
                }
            }
        }
        self.refresh();
    }

    /// `swap_data` of `sys/file.c`: move or exchange two slots on disk.
    pub fn swap(&mut self, a: usize, b: usize) {
        if a == b {
            return;
        }
        let (Some(path_a), Some(path_b)) = (self.slot_path(a), self.slot_path(b)) else {
            return;
        };
        if !self.exists(a) {
            return;
        }
        if !self.exists(b) {
            // move
            if let Err(error) = fs::rename(&path_a, &path_b) {
                log::warn!("save: cannot move {path_a:?}: {error:#}");
            }
        } else {
            // exchange through `save\save.tmp`
            let temp = self.save_dir.join("save.tmp");
            let _ = fs::remove_file(&temp);
            if let Err(error) = fs::rename(&path_b, &temp)
                .and_then(|()| fs::rename(&path_a, &path_b))
                .and_then(|()| fs::rename(&temp, &path_a))
            {
                log::warn!("save: cannot swap {path_a:?} and {path_b:?}: {error:#}");
            }
        }
        self.refresh();
    }
}

/// `update_latest_file`: the newest slot of a range by wall clock, ties
/// resolved by the lower index (the native scan keeps the first candidate
/// when all six fields compare equal).
fn latest_in(
    exist: &[bool],
    times: &[Option<SaveTime>],
    range: std::ops::Range<usize>,
) -> Option<usize> {
    let mut latest: Option<usize> = None;
    for index in range {
        if !exist.get(index).copied().unwrap_or(false) {
            continue;
        }
        let Some(time) = times.get(index).copied().flatten() else {
            continue;
        };
        let Some(current) = latest else {
            latest = Some(index);
            continue;
        };
        let other = times[current].unwrap_or_default();
        if newer(time, other) {
            latest = Some(index);
        }
    }
    latest
}

/// True when `a` is strictly newer than `b` (the six-field compare of
/// `update_latest_file`).
fn newer(a: SaveTime, b: SaveTime) -> bool {
    (
        a.year,
        a.month,
        a.day,
        a.hour,
        a.minute,
        a.second,
    ) > (b.year, b.month, b.day, b.hour, b.minute, b.second)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manager(dir: &Path) -> SaveManager {
        SaveManager::new(dir)
    }

    /// Slots map onto the native file names under `<user_root>/save`.
    #[test]
    fn slots_write_the_native_file_names() {
        let dir = std::env::temp_dir().join(format!("acpx-save-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut saves = manager(&dir);
        assert_eq!(
            saves.slot_path(0).unwrap(),
            dir.join("save").join("save_001.dat")
        );
        assert_eq!(
            saves.slot_path(209).unwrap(),
            dir.join("save").join("quick_save_010.dat")
        );
        assert_eq!(
            saves.slot_path(210).unwrap(),
            dir.join("save").join("auto_save_001.dat")
        );

        let record = SaveRecord {
            image: crate::savefile::SaveImage::new(),
            preview: vec![0; crate::savefile::PREVIEW_BYTES],
        };
        saves.write(4, &record).unwrap();
        assert!(saves.exists(4));
        assert!(saves.any_exists());
        assert_eq!(saves.latest(), Some(4));
        assert!(saves.read(4).is_ok());
        saves.delete(4);
        assert!(!saves.exists(4));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The quick-load order: newest first, then missing slots.
    #[test]
    fn qsave_order_lists_newest_first() {
        let dir = std::env::temp_dir().join(format!("acpx-save-order-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut saves = manager(&dir);
        // No quick saves: the order is the plain index order and Q.SAVE
        // targets the first slot.
        assert_eq!(saves.qsave_target(), QSAVE_INDEX);
        // Write three quick saves with distinct mtimes.
        let record = SaveRecord {
            image: crate::savefile::SaveImage::new(),
            preview: vec![0; crate::savefile::PREVIEW_BYTES],
        };
        for slot in [QSAVE_INDEX, QSAVE_INDEX + 1, QSAVE_INDEX + 2] {
            saves.write(slot, &record).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        let order = saves.qsave_order();
        // The strip lists the local slots newest first.
        assert_eq!(order.first().copied(), Some(2));
        // The rotation target is the next free slot while the bank is not
        // full (`qsave_order[QSAVE_MAX-1]` is the lowest missing slot), and
        // the oldest one once all ten exist.
        assert_eq!(saves.qsave_target(), QSAVE_INDEX + 3);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
