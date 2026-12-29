//! 找出內容相同的檔案：先依大小分組，再比對開頭與完整內容的 SHA-256。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use sha2::{Digest, Sha256};

use super::checksum::{ChecksumAlgo, ChecksumError, hash_file};
use super::platform::hard_link_id;
use super::search::{SearchMatch, SearchProgress, SearchQuery, SearchResult, search_files};

/// 大檔案先比對開頭這麼多位元組，多數不同的檔案不必讀完。
const PREFIX_BYTES: u64 = 64 * 1024;

/// 依 `query` 的條件收集檔案並找出重複檔。
///
/// 結果依大小由大到小排列，同組檔案相鄰且 [`SearchMatch::group`] 相同。
/// 空檔案不列入；指向同一份資料的硬連結只算一個檔案，因為刪除它不會釋放空間。
/// 取消時只傳回已確認的群組。
pub fn find_duplicates(
    query: &SearchQuery,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&SearchProgress),
) -> io::Result<SearchResult> {
    let query = SearchQuery {
        min_size: Some(query.min_size.unwrap_or(0).max(1)),
        max_results: usize::MAX,
        ..query.clone()
    };
    let mut result = search_files(&query, cancel, progress)?;
    let mut by_size: BTreeMap<u64, Vec<SearchMatch>> = BTreeMap::new();
    for item in std::mem::take(&mut result.matches) {
        by_size.entry(item.size).or_default().push(item);
    }
    for files in by_size.values_mut() {
        if files.len() > 1 {
            let mut seen = HashSet::new();
            files.retain(|f| hard_link_id(&f.path).is_none_or(|id| seen.insert(id)));
        }
    }
    by_size.retain(|_, files| files.len() > 1);

    let mut stats = SearchProgress {
        dirs_scanned: result.dirs_scanned,
        files_scanned: result.files_scanned,
        compare_total: by_size
            .iter()
            .map(|(size, files)| size.saturating_mul(files.len() as u64))
            .sum(),
        ..SearchProgress::default()
    };
    let mut groups = 0;
    for (size, files) in by_size.into_iter().rev() {
        let candidates = if size > PREFIX_BYTES {
            let total = files.len() as u64;
            let split = split_by_key(files, &mut result.unreadable, |file| {
                check_cancelled(cancel)?;
                prefix_hash(&file.path)
            });
            let Some(split) = split else { break };
            // 開頭就不同的檔案不必讀完，進度直接跳過。
            let left: u64 = split.iter().map(|group| group.len() as u64).sum();
            stats.compared += size * (total - left);
            split
        } else {
            vec![files]
        };
        for files in candidates {
            let split = split_by_key(files, &mut result.unreadable, |file| {
                stats.current_dir = file.path.to_string_lossy().into_owned();
                progress(&stats);
                hash_file(&file.path, ChecksumAlgo::Sha256, cancel, &mut |bytes| {
                    stats.compared += bytes;
                    progress(&stats);
                })
                .map_err(|err| match err {
                    ChecksumError::Cancelled { .. } => io::ErrorKind::Interrupted.into(),
                    ChecksumError::Message(text) => io::Error::other(text),
                })
            });
            let Some(split) = split else {
                result.cancelled = true;
                return Ok(result);
            };
            for mut group in split {
                group.sort_by(|a, b| a.path.cmp(&b.path));
                groups += 1;
                stats.matches += group.len() as u64;
                result
                    .matches
                    .extend(group.into_iter().map(|file| SearchMatch {
                        group: Some(groups),
                        ..file
                    }));
            }
        }
    }
    result.cancelled |= cancel.load(Ordering::Relaxed);
    Ok(result)
}

/// 刪除重複檔後最多可釋放的空間（每組保留一個）。
pub fn reclaimable_bytes(matches: &[SearchMatch]) -> u64 {
    matches
        .windows(2)
        .filter(|pair| pair[0].group.is_some() && pair[0].group == pair[1].group)
        .map(|pair| pair[1].size)
        .sum()
}

/// 依 `key` 分組，只留下兩個以上的群組；讀不到的檔案計入 `unreadable`。取消時傳回 `None`。
fn split_by_key<K: std::hash::Hash + Eq>(
    files: Vec<SearchMatch>,
    unreadable: &mut u64,
    mut key: impl FnMut(&SearchMatch) -> io::Result<K>,
) -> Option<Vec<Vec<SearchMatch>>> {
    let mut index: HashMap<K, usize> = HashMap::new();
    let mut groups: Vec<Vec<SearchMatch>> = Vec::new();
    for file in files {
        match key(&file) {
            Ok(key) => {
                let slot = *index.entry(key).or_insert_with(|| {
                    groups.push(Vec::new());
                    groups.len() - 1
                });
                groups[slot].push(file);
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => return None,
            Err(_) => *unreadable += 1,
        }
    }
    groups.retain(|group| group.len() > 1);
    Some(groups)
}

fn check_cancelled(cancel: &AtomicBool) -> io::Result<()> {
    if cancel.load(Ordering::Relaxed) {
        return Err(io::ErrorKind::Interrupted.into());
    }
    Ok(())
}

fn prefix_hash(path: &Path) -> io::Result<[u8; 32]> {
    let mut buffer = Vec::new();
    File::open(path)?
        .take(PREFIX_BYTES)
        .read_to_end(&mut buffer)?;
    Ok(Sha256::digest(&buffer).into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "rscommander_dup_{tag}_{}_{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(dir.join("sub")).unwrap();
        dir
    }

    fn scan(root: &Path, cancel: &AtomicBool) -> SearchResult {
        let query = SearchQuery {
            root: root.to_path_buf(),
            ..Default::default()
        };
        find_duplicates(&query, cancel, &mut |_| {}).unwrap()
    }

    fn grouped(result: &SearchResult) -> Vec<(usize, &str)> {
        result
            .matches
            .iter()
            .map(|m| (m.group.unwrap(), m.name.as_str()))
            .collect()
    }

    #[test]
    fn groups_identical_content_and_ignores_lookalikes() {
        let root = temp_dir("groups");
        fs::write(root.join("a.txt"), "same").unwrap();
        fs::write(root.join("sub/b.txt"), "same").unwrap();
        fs::write(root.join("c.txt"), "diff").unwrap();
        fs::write(root.join("empty1"), "").unwrap();
        fs::write(root.join("empty2"), "").unwrap();
        // 超過開頭比對範圍：big3 只有最後一個位元組不同，big4 從第一個位元組就不同。
        let mut big = vec![1u8; PREFIX_BYTES as usize + 100];
        fs::write(root.join("big1"), &big).unwrap();
        fs::write(root.join("big2"), &big).unwrap();
        *big.last_mut().unwrap() = 2;
        fs::write(root.join("big3"), &big).unwrap();
        big[0] = 9;
        fs::write(root.join("big4"), &big).unwrap();

        let result = scan(&root, &AtomicBool::new(false));
        assert_eq!(
            grouped(&result),
            [(1, "big1"), (1, "big2"), (2, "a.txt"), (2, "b.txt")]
        );
        assert_eq!(result.unreadable, 0);
        assert!(!result.cancelled);
        assert_eq!(reclaimable_bytes(&result.matches), PREFIX_BYTES + 100 + 4);
        let _ = fs::remove_dir_all(&root);
    }

    /// 硬連結只算一個檔案；另有真正的複本時仍要列出。
    #[test]
    fn hard_links_are_not_duplicates() {
        let root = temp_dir("links");
        fs::write(root.join("a"), "payload").unwrap();
        fs::hard_link(root.join("a"), root.join("b")).unwrap();
        assert!(scan(&root, &AtomicBool::new(false)).matches.is_empty());
        fs::write(root.join("copy"), "payload").unwrap();
        assert_eq!(scan(&root, &AtomicBool::new(false)).matches.len(), 2);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn progress_reaches_total_and_cancel_keeps_confirmed_groups() {
        let root = temp_dir("cancel");
        for (name, len) in [
            ("a1", 90_000),
            ("a2", 90_000),
            ("b1", 80_000),
            ("b2", 80_000),
        ] {
            fs::write(root.join(name), vec![7u8; len]).unwrap();
        }
        fs::write(root.join("a3"), vec![8u8; 90_000]).unwrap();
        let query = SearchQuery {
            root: root.clone(),
            ..Default::default()
        };
        let mut last = SearchProgress::default();
        let never = AtomicBool::new(false);
        let result = find_duplicates(&query, &never, &mut |p| last = p.clone()).unwrap();
        assert_eq!(result.matches.len(), 4);
        assert_eq!((last.compared, last.compare_total), (430_000, 430_000));

        // 確認第一組後取消：保留第一組，不回報未完成的第二組。
        let cancel = AtomicBool::new(false);
        let result = find_duplicates(&query, &cancel, &mut |p| {
            if p.compare_total > 0 && p.matches == 2 {
                cancel.store(true, Ordering::Relaxed);
            }
        })
        .unwrap();
        assert!(result.cancelled);
        assert_eq!(grouped(&result), [(1, "a1"), (1, "a2")]);
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_files_are_counted_not_grouped() {
        use std::os::unix::fs::PermissionsExt;
        let root = temp_dir("unreadable");
        for name in ["a", "b", "c"] {
            fs::write(root.join(name), "same").unwrap();
        }
        let locked = root.join("c");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        // 以 root 執行時權限不生效，無法模擬。
        if File::open(&locked).is_err() {
            let result = scan(&root, &AtomicBool::new(false));
            assert_eq!(grouped(&result), [(1, "a"), (1, "b")]);
            assert_eq!(result.unreadable, 1);
        }
        let _ = fs::remove_dir_all(&root);
    }
}
