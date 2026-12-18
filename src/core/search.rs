//! Recursive file search used by Find Files (Alt+F7): name mask and optional
//! text content search with progress and cancellation.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

use super::platform::path_key;
use super::wildcard::matches_mask;

const MAX_CONTENT_SCAN_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct SearchQuery {
    pub root: PathBuf,
    /// `;` separated file masks (empty / `*.*` matches all).
    pub mask: String,
    /// When non-empty, only files whose content contains this text match.
    pub contains: String,
    pub case_sensitive: bool,
    pub include_subdirs: bool,
    pub max_results: usize,
}

impl Default for SearchQuery {
    fn default() -> Self {
        Self {
            root: PathBuf::new(),
            mask: "*.*".to_string(),
            contains: String::new(),
            case_sensitive: false,
            include_subdirs: true,
            max_results: 5000,
        }
    }
}

#[derive(Clone, Debug)]
pub struct SearchMatch {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
    /// 1-based line number when the match came from a content search.
    pub line_number: Option<u64>,
    /// Preview of the matching line (content search only).
    pub line_preview: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct SearchProgress {
    pub dirs_scanned: u64,
    pub files_scanned: u64,
    pub matches: u64,
    pub current_dir: String,
}

#[derive(Clone, Debug, Default)]
pub struct SearchResult {
    pub matches: Vec<SearchMatch>,
    pub cancelled: bool,
    pub truncated: bool,
    pub dirs_scanned: u64,
    pub files_scanned: u64,
}

fn search_content(
    path: &Path,
    needle: &str,
    case_sensitive: bool,
) -> io::Result<Option<(u64, String)>> {
    if needle.is_empty() {
        return Ok(None);
    }
    let file = File::open(path)?;
    let mut buffer = Vec::new();
    file.take(MAX_CONTENT_SCAN_BYTES).read_to_end(&mut buffer)?;
    if buffer.is_empty() {
        return Ok(None);
    }
    let text = String::from_utf8_lossy(&buffer);
    let (haystack, needle_cmp) = if case_sensitive {
        (text.to_string(), needle.to_string())
    } else {
        (text.to_lowercase(), needle.to_lowercase())
    };
    let Some(pos) = haystack.find(&needle_cmp) else {
        return Ok(None);
    };
    // Character offset is not needed for line counting; count newlines in the
    // lowercased/haystack prefix (ASCII newlines are unaffected by lowercase).
    let line_number = haystack[..pos].bytes().filter(|b| *b == b'\n').count() as u64 + 1;
    let line_index = (line_number.saturating_sub(1)) as usize;
    let line_text = text
        .lines()
        .nth(line_index)
        .or_else(|| haystack.lines().nth(line_index))
        .unwrap_or("")
        .trim();
    let mut preview: String = line_text.chars().take(200).collect();
    if preview.chars().count() < line_text.chars().count() {
        preview.push_str("...");
    }
    Ok(Some((line_number, preview)))
}

/// Search `query.root` recursively. Individual unreadable files/folders are
/// skipped; a missing/unreadable root is an error.
pub fn search_files(
    query: &SearchQuery,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&SearchProgress),
) -> io::Result<SearchResult> {
    let root_meta = fs::metadata(&query.root).map_err(|_| {
        io::Error::new(
            io::ErrorKind::NotFound,
            tr!("Search root not found: {}", query.root.display()),
        )
    })?;
    if !root_meta.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr!("The search root is not a folder."),
        ));
    }
    let mut result = SearchResult::default();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut stats = SearchProgress::default();
    let content_needle = query.contains.trim().to_string();
    let content_search = !content_needle.is_empty();
    let max_results = if query.max_results == 0 {
        5000
    } else {
        query.max_results
    };

    fn walk(
        dir: &Path,
        query: &SearchQuery,
        content_search: bool,
        content_needle: &str,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(&SearchProgress),
        result: &mut SearchResult,
        seen: &mut std::collections::HashSet<String>,
        stats: &mut SearchProgress,
        max_results: usize,
    ) {
        if cancel.load(Ordering::Relaxed) || result.truncated {
            return;
        }
        stats.dirs_scanned += 1;
        stats.current_dir = dir.to_string_lossy().into_owned();
        progress(stats);
        let reader = match fs::read_dir(dir) {
            Ok(reader) => reader,
            Err(_) => return,
        };
        let mut entries: Vec<fs::DirEntry> = reader.flatten().collect();
        entries.sort_by_key(|entry| entry.file_name().to_string_lossy().to_lowercase());
        for entry in entries {
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            if result.matches.len() >= max_results {
                result.truncated = true;
                return;
            }
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            if file_type.is_dir() {
                if !content_search && matches_mask(&query.mask, &name) && !name.is_empty() {
                    let key = path_key(&path);
                    if seen.insert(key) {
                        result.matches.push(SearchMatch {
                            path: path.clone(),
                            name: name.clone(),
                            is_dir: true,
                            size: 0,
                            modified: entry.metadata().ok().and_then(|m| m.modified().ok()),
                            line_number: None,
                            line_preview: None,
                        });
                        stats.matches = result.matches.len() as u64;
                        progress(stats);
                    }
                }
                if query.include_subdirs {
                    walk(
                        &path,
                        query,
                        content_search,
                        content_needle,
                        cancel,
                        progress,
                        result,
                        seen,
                        stats,
                        max_results,
                    );
                    if result.truncated {
                        return;
                    }
                }
                continue;
            }
            if !file_type.is_file() {
                continue;
            }
            stats.files_scanned += 1;
            if stats.files_scanned % 32 == 0 {
                progress(stats);
            }
            if !matches_mask(&query.mask, &name) {
                continue;
            }
            let meta = entry.metadata().ok();
            if content_search {
                match search_content(&path, content_needle, query.case_sensitive) {
                    Ok(Some((line_number, line_preview))) => {
                        let key = path_key(&path);
                        if seen.insert(key) {
                            result.matches.push(SearchMatch {
                                path: path.clone(),
                                name: name.clone(),
                                is_dir: false,
                                size: meta.as_ref().map(|m| m.len()).unwrap_or(0),
                                modified: meta.as_ref().and_then(|m| m.modified().ok()),
                                line_number: Some(line_number),
                                line_preview: Some(line_preview),
                            });
                            stats.matches = result.matches.len() as u64;
                            progress(stats);
                        }
                    }
                    Ok(None) => {}
                    Err(_) => continue,
                }
            } else {
                let key = path_key(&path);
                if seen.insert(key) {
                    result.matches.push(SearchMatch {
                        path: path.clone(),
                        name: name.clone(),
                        is_dir: false,
                        size: meta.as_ref().map(|m| m.len()).unwrap_or(0),
                        modified: meta.as_ref().and_then(|m| m.modified().ok()),
                        line_number: None,
                        line_preview: None,
                    });
                    stats.matches = result.matches.len() as u64;
                    progress(stats);
                }
            }
        }
    }

    walk(
        &query.root,
        query,
        content_search,
        &content_needle,
        cancel,
        progress,
        &mut result,
        &mut seen,
        &mut stats,
        max_results,
    );
    result.cancelled = cancel.load(Ordering::Relaxed);
    result.dirs_scanned = stats.dirs_scanned;
    result.files_scanned = stats.files_scanned;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rscommander_search_{}_{}_{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn names(result: &SearchResult) -> Vec<String> {
        let mut names: Vec<String> = result.matches.iter().map(|m| m.name.clone()).collect();
        names.sort();
        names
    }

    #[test]
    fn finds_files_by_mask_recursively() {
        let root = temp_dir("mask");
        fs::create_dir_all(root.join("sub").join("deep")).unwrap();
        fs::write(root.join("a.txt"), b"a").unwrap();
        fs::write(root.join("b.rs"), b"b").unwrap();
        fs::write(root.join("c.txt"), b"c").unwrap();
        fs::write(root.join("sub").join("d.txt"), b"d").unwrap();
        fs::write(root.join("sub").join("deep").join("e.txt"), b"e").unwrap();

        let query = SearchQuery {
            root: root.clone(),
            mask: "*.txt".to_string(),
            ..Default::default()
        };
        let cancel = AtomicBool::new(false);
        let mut noop = |_p: &SearchProgress| {};
        let result = search_files(&query, &cancel, &mut noop).unwrap();
        assert_eq!(names(&result), vec!["a.txt", "c.txt", "d.txt", "e.txt"]);
        assert!(result.dirs_scanned >= 3);
        assert!(!result.cancelled);
        assert!(!result.truncated);

        let shallow = SearchQuery {
            include_subdirs: false,
            ..query
        };
        let result = search_files(&shallow, &cancel, &mut noop).unwrap();
        assert_eq!(names(&result), vec!["a.txt", "c.txt"]);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn searches_content_case_and_line_numbers() {
        let root = temp_dir("content");
        fs::create_dir_all(root.join("docs")).unwrap();
        fs::write(
            root.join("docs").join("note.txt"),
            b"first line\nHello Needle world\nthird line\n",
        )
        .unwrap();
        fs::write(root.join("docs").join("other.txt"), b"nothing here\n").unwrap();
        fs::write(root.join("docs").join("code.rs"), b"let needle = 1;\n").unwrap();

        let query = SearchQuery {
            root: root.clone(),
            mask: "*.txt".to_string(),
            contains: "needle".to_string(),
            case_sensitive: false,
            include_subdirs: true,
            max_results: 100,
        };
        let cancel = AtomicBool::new(false);
        let mut noop = |_p: &SearchProgress| {};
        let result = search_files(&query, &cancel, &mut noop).unwrap();
        assert_eq!(result.matches.len(), 1);
        let m = &result.matches[0];
        assert_eq!(m.name, "note.txt");
        assert_eq!(m.line_number, Some(2));
        assert!(m.line_preview.as_deref().unwrap().contains("Hello Needle"));

        let case_sensitive = SearchQuery {
            case_sensitive: true,
            ..query.clone()
        };
        let result = search_files(&case_sensitive, &cancel, &mut noop).unwrap();
        assert!(result.matches.is_empty());

        // Directories are not matched during a content search; code.rs is
        // excluded by the mask.
        let all = SearchQuery {
            mask: "*.*".to_string(),
            contains: "needle".to_string(),
            ..Default::default()
        };
        let all = SearchQuery {
            root: root.clone(),
            ..all
        };
        let result = search_files(&all, &cancel, &mut noop).unwrap();
        assert_eq!(names(&result), vec!["code.rs", "note.txt"]);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn reports_progress_cancellation_truncation_and_missing_root() {
        let root = temp_dir("cancel");
        for i in 0..10 {
            fs::write(root.join(format!("f{i}.txt")), b"x").unwrap();
        }
        let query = SearchQuery {
            root: root.clone(),
            mask: "*.txt".to_string(),
            max_results: 3,
            ..Default::default()
        };
        let cancel = AtomicBool::new(false);
        let mut updates = 0usize;
        let mut sink = |_p: &SearchProgress| updates += 1;
        let result = search_files(&query, &cancel, &mut sink).unwrap();
        assert_eq!(result.matches.len(), 3);
        assert!(result.truncated);
        assert!(updates > 0);

        let cancel = AtomicBool::new(true);
        let mut noop = |_p: &SearchProgress| {};
        let result = search_files(&query, &cancel, &mut noop).unwrap();
        assert!(result.cancelled);
        assert!(result.matches.is_empty());

        let missing = SearchQuery {
            root: root.join("does-not-exist"),
            ..Default::default()
        };
        assert!(search_files(&missing, &AtomicBool::new(false), &mut noop).is_err());

        let _ = fs::remove_dir_all(&root);
    }
}
