//! 操作復原（Undo，`Ctrl+Z`）堆疊：僅記錄安全可逆的本機檔案操作。

use std::fs;
use std::path::{Path, PathBuf};

use super::ops;
use super::platform::strip_extended_prefix;

const MAX_UNDO_ENTRIES: usize = 50;

/// 單一可安全復原的本機操作記錄。
#[derive(Clone, Debug)]
pub enum UndoEntry {
    /// 單一檔案／資料夾改名或同磁碟無覆寫移動（`from -> to`）。
    Rename { from: PathBuf, to: PathBuf },
    /// 多重改名（已實際變更的 `(old_path, new_path)` 配對）。
    MultiRename { pairs: Vec<(PathBuf, PathBuf)> },
    /// 多項目無覆寫移動（已實際移動的 `(old_path, new_path)` 配對）。
    Move { pairs: Vec<(PathBuf, PathBuf)> },
    /// 建立空資料夾（僅在資料夾仍為空時才移除）。
    NewFolder { path: PathBuf },
    /// 建立符號連結或硬連結（移除該連結本身，不動目標檔）。
    CreateLink { path: PathBuf },
}

impl UndoEntry {
    pub fn summary(&self) -> String {
        match self {
            UndoEntry::Rename { from, to } => format!("{} <- {}", short_name(from), short_name(to)),
            UndoEntry::MultiRename { pairs } => {
                tr!("Multi-rename ({} item(s))", pairs.len())
            }
            UndoEntry::Move { pairs } => tr!("Move ({} item(s))", pairs.len()),
            UndoEntry::NewFolder { path } => tr!("New folder ({})", short_name(path)),
            UndoEntry::CreateLink { path } => tr!("Create link ({})", short_name(path)),
        }
    }
}

fn short_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| strip_extended_prefix(&path.to_string_lossy()))
}

/// 有限容量的復原堆疊。
#[derive(Clone, Debug, Default)]
pub struct UndoStack {
    entries: Vec<UndoEntry>,
}

impl UndoStack {
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    pub fn push(&mut self, entry: UndoEntry) {
        self.entries.push(entry);
        if self.entries.len() > MAX_UNDO_ENTRIES {
            let drain = self.entries.len() - MAX_UNDO_ENTRIES;
            self.entries.drain(0..drain);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 彈出並執行最近一筆可復原操作；回傳完成摘要或拒絕原因（不會靜默覆蓋使用者檔案）。
    pub fn undo_last(&mut self) -> Result<String, String> {
        let Some(entry) = self.entries.pop() else {
            return Err(tr!("Nothing to undo.").to_string());
        };
        let label = entry.summary();
        match entry {
            UndoEntry::Rename { from, to } => {
                if !to.exists() && fs::symlink_metadata(&to).is_err() {
                    return Err(tr!("Cannot undo: {} no longer exists.", short_name(&to)));
                }
                if fs::symlink_metadata(&from).is_ok() {
                    return Err(tr!(
                        "Cannot undo: original path {} already exists.",
                        short_name(&from)
                    ));
                }
                move_back_no_overwrite(&to, &from)?;
                Ok(tr!("Undone: {}", label))
            }
            UndoEntry::MultiRename { pairs } => {
                if pairs.is_empty() {
                    return Err(tr!("Nothing to undo.").to_string());
                }
                // 先確認所有現路徑存在，避免中途才失敗。
                for (_, new_path) in &pairs {
                    if fs::symlink_metadata(new_path).is_err() {
                        return Err(tr!(
                            "Cannot undo: {} no longer exists.",
                            short_name(new_path)
                        ));
                    }
                }
                // 兩階段還原避免環狀改名衝突（如 a->b, b->a）。
                let mut temps: Vec<(PathBuf, PathBuf)> = Vec::with_capacity(pairs.len());
                let pid = std::process::id();
                for (i, (old_path, new_path)) in pairs.iter().enumerate() {
                    let parent = new_path.parent().unwrap_or_else(|| Path::new("."));
                    let mut tmp = parent.join(format!(".rscommander-undo-{pid}-{i}.tmp"));
                    let mut n = 0usize;
                    while fs::symlink_metadata(&tmp).is_ok() {
                        n += 1;
                        tmp = parent.join(format!(".rscommander-undo-{pid}-{i}-{n}.tmp"));
                    }
                    fs::rename(new_path, &tmp)
                        .map_err(|err| format!("{}: {}", short_name(new_path), err))?;
                    temps.push((tmp, old_path.clone()));
                }
                for (tmp, old_path) in temps {
                    if fs::symlink_metadata(&old_path).is_ok() {
                        return Err(tr!(
                            "Cannot undo: original path {} already exists.",
                            short_name(&old_path)
                        ));
                    }
                    fs::rename(&tmp, &old_path)
                        .map_err(|err| format!("{}: {}", short_name(&old_path), err))?;
                }
                Ok(tr!("Undone: {}", label))
            }
            UndoEntry::Move { pairs } => {
                if pairs.is_empty() {
                    return Err(tr!("Nothing to undo.").to_string());
                }
                for (old_path, new_path) in &pairs {
                    if fs::symlink_metadata(new_path).is_err() {
                        return Err(tr!(
                            "Cannot undo: {} no longer exists.",
                            short_name(new_path)
                        ));
                    }
                    if fs::symlink_metadata(old_path).is_ok() {
                        return Err(tr!(
                            "Cannot undo: original path {} already exists.",
                            short_name(old_path)
                        ));
                    }
                }
                for (old_path, new_path) in pairs {
                    move_back_no_overwrite(&new_path, &old_path)?;
                }
                Ok(tr!("Undone: {}", label))
            }
            UndoEntry::NewFolder { path } => {
                let meta = fs::symlink_metadata(&path)
                    .map_err(|_| tr!("Cannot undo: {} no longer exists.", short_name(&path)))?;
                if !meta.is_dir() {
                    return Err(tr!("Cannot undo: {} is not a folder.", short_name(&path)));
                }
                fs::remove_dir(&path)
                    .map_err(|_| tr!("Cannot undo: folder {} is not empty.", short_name(&path)))?;
                Ok(tr!("Undone: {}", label))
            }
            UndoEntry::CreateLink { path } => {
                let meta = fs::symlink_metadata(&path)
                    .map_err(|_| tr!("Cannot undo: {} no longer exists.", short_name(&path)))?;
                if meta.file_type().is_symlink() {
                    if meta.is_dir() {
                        fs::remove_dir(&path)
                            .or_else(|_| fs::remove_file(&path))
                            .map_err(|err| format!("{}: {}", short_name(&path), err))?;
                    } else {
                        fs::remove_file(&path)
                            .map_err(|err| format!("{}: {}", short_name(&path), err))?;
                    }
                } else {
                    // 硬連結移除檔案本身。
                    fs::remove_file(&path)
                        .map_err(|err| format!("{}: {}", short_name(&path), err))?;
                }
                Ok(tr!("Undone: {}", label))
            }
        }
    }
}

fn move_back_no_overwrite(from: &Path, to: &Path) -> Result<(), String> {
    if let Some(parent) = to.parent()
        && !parent.exists()
    {
        fs::create_dir_all(parent).map_err(|err| format!("{}: {}", parent.display(), err))?;
    }
    match fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(_) => ops::move_item(from, to).map_err(|err| err.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rscommander_undo_{}_{}_{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        crate::panel::normalize_dir(&dir).unwrap()
    }

    #[test]
    fn undoes_rename_new_folder_and_refuses_non_empty_or_conflicts() {
        let root = temp_dir("basic");
        let a = root.join("a.txt");
        let b = root.join("b.txt");
        fs::write(&a, b"hi").unwrap();
        fs::rename(&a, &b).unwrap();

        let mut stack = UndoStack::new();
        stack.push(UndoEntry::Rename {
            from: a.clone(),
            to: b.clone(),
        });
        assert!(!stack.is_empty());
        stack.undo_last().unwrap();
        assert!(a.exists() && !b.exists());

        // 空資料夾可復原；非空資料夾拒絕刪除。
        let empty_dir = root.join("empty");
        fs::create_dir(&empty_dir).unwrap();
        stack.push(UndoEntry::NewFolder {
            path: empty_dir.clone(),
        });
        stack.undo_last().unwrap();
        assert!(!empty_dir.exists());

        let non_empty = root.join("non_empty");
        fs::create_dir(&non_empty).unwrap();
        fs::write(non_empty.join("keep.txt"), b"1").unwrap();
        stack.push(UndoEntry::NewFolder {
            path: non_empty.clone(),
        });
        assert!(stack.undo_last().is_err());
        assert!(non_empty.join("keep.txt").exists());

        // Multi-rename 環狀改名也能安全還原。
        let x = root.join("x.txt");
        let y = root.join("y.txt");
        fs::write(&x, b"X").unwrap();
        fs::write(&y, b"Y").unwrap();
        let tmp = root.join("swap.tmp");
        fs::rename(&x, &tmp).unwrap();
        fs::rename(&y, &x).unwrap();
        fs::rename(&tmp, &y).unwrap();
        stack.push(UndoEntry::MultiRename {
            pairs: vec![(x.clone(), y.clone()), (y.clone(), x.clone())],
        });
        stack.undo_last().unwrap();
        assert_eq!(fs::read(&x).unwrap(), b"X");
        assert_eq!(fs::read(&y).unwrap(), b"Y");

        let _ = fs::remove_dir_all(&root);
    }
}
