//! Multi-rename tool: pattern-based batch renaming with search/replace, case
//! conversion, prefix/suffix and a `[C]` counter token.
//!
//! Pattern tokens (case-insensitive):
//! - `[N]` original name without extension (directories: full name)
//! - `[E]` original extension without dot (directories: empty)
//! - `[C]` counter, zero padded to `counter_digits`
//! - `[YYYY]` `[MM]` `[DD]` `[hh]` `[nn]` `[ss]` local modification time
//! - any other text is copied literally; unknown `[X]` tokens are kept.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::config::DateFormat;
use super::ops::{OpReport, validate_item_name};
use super::platform::{format_local_datetime_with, path_key};
use super::search::compile_regex;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum CaseMode {
    #[default]
    Keep,
    Lower,
    Upper,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenameRules {
    pub pattern: String,
    pub search: String,
    pub replace: String,
    /// `search` 是正則表達式，`replace` 可用 `$1` 代表群組。
    pub regex: bool,
    pub case_mode: CaseMode,
    pub prefix: String,
    pub suffix: String,
    pub counter_start: u64,
    pub counter_digits: usize,
}

impl Default for RenameRules {
    fn default() -> Self {
        Self {
            pattern: "[N]".to_string(),
            search: String::new(),
            replace: String::new(),
            regex: false,
            case_mode: CaseMode::Keep,
            prefix: String::new(),
            suffix: String::new(),
            counter_start: 1,
            counter_digits: 2,
        }
    }
}

/// 使用者命名儲存的一組規則。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RenamePreset {
    pub name: String,
    pub rules: RenameRules,
}

impl RenameRules {
    /// 設定檔使用的欄位與值。
    pub fn to_fields(&self) -> [(&'static str, String); 9] {
        let case = match self.case_mode {
            CaseMode::Keep => "keep",
            CaseMode::Lower => "lower",
            CaseMode::Upper => "upper",
        };
        [
            ("pattern", self.pattern.clone()),
            ("search", self.search.clone()),
            ("replace", self.replace.clone()),
            ("regex", u8::from(self.regex).to_string()),
            ("case", case.to_string()),
            ("prefix", self.prefix.clone()),
            ("suffix", self.suffix.clone()),
            ("counter_start", self.counter_start.to_string()),
            ("counter_digits", self.counter_digits.to_string()),
        ]
    }

    /// 套用 [`Self::to_fields`] 的一個欄位；無法辨識的內容不變更。
    pub fn set_field(&mut self, key: &str, value: &str) {
        match key {
            "pattern" => self.pattern = value.to_string(),
            "search" => self.search = value.to_string(),
            "replace" => self.replace = value.to_string(),
            "regex" => self.regex = value.trim() == "1",
            "case" => {
                self.case_mode = match value.trim() {
                    "lower" => CaseMode::Lower,
                    "upper" => CaseMode::Upper,
                    _ => CaseMode::Keep,
                }
            }
            "prefix" => self.prefix = value.to_string(),
            "suffix" => self.suffix = value.to_string(),
            "counter_start" => {
                if let Ok(start) = value.trim().parse() {
                    self.counter_start = start;
                }
            }
            "counter_digits" => {
                if let Ok(digits) = value.trim().parse::<usize>() {
                    self.counter_digits = digits.clamp(1, 12);
                }
            }
            _ => {}
        }
    }
}

#[derive(Clone, Debug)]
pub struct RenamePlanItem {
    pub from: PathBuf,
    pub to: PathBuf,
    pub new_name: String,
    pub old_name: String,
    pub unchanged: bool,
}

fn split_name(path: &Path) -> (String, String, bool) {
    let is_dir = path.is_dir();
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if is_dir {
        (name, String::new(), true)
    } else {
        let stem = path
            .file_stem()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| name.clone());
        let ext = path
            .extension()
            .map(|e| e.to_string_lossy().into_owned())
            .unwrap_or_default();
        (stem, ext, false)
    }
}

/// 日期欄位與其在 `YYYY-MM-DD HH:MM:SS` 中的位置；分鐘用 `[nn]`，與月份 `[MM]` 區分。
const DATE_TOKENS: [(&str, std::ops::Range<usize>); 6] = [
    ("YYYY", 0..4),
    ("MM", 5..7),
    ("DD", 8..10),
    ("HH", 11..13),
    ("NN", 14..16),
    ("SS", 17..19),
];

fn uses_date_tokens(pattern: &str) -> bool {
    let upper = pattern.to_uppercase();
    DATE_TOKENS
        .iter()
        .any(|(token, _)| upper.contains(&format!("[{token}]")))
}

/// 檔案的本地修改時間，格式為 `YYYY-MM-DD HH:MM:SS`。
fn modified_text(path: &Path) -> Option<String> {
    let modified = fs::symlink_metadata(path).ok()?.modified().ok()?;
    let text = format_local_datetime_with(modified, DateFormat::WithSeconds);
    (text.len() == 19).then_some(text)
}

/// 把 `$1` 改寫成 `${1}`；否則 `$1_x` 會被當成名為 `1_x` 的群組而變成空字串。
fn brace_group_numbers(replace: &str) -> String {
    let mut out = String::new();
    let mut chars = replace.chars().peekable();
    while let Some(ch) = chars.next() {
        out.push(ch);
        if ch != '$' {
            continue;
        }
        if chars.peek() == Some(&'$') {
            out.push('$');
            chars.next();
            continue;
        }
        let mut digits = String::new();
        while let Some(digit) = chars.next_if(char::is_ascii_digit) {
            digits.push(digit);
        }
        if !digits.is_empty() {
            out.push_str(&format!("{{{digits}}}"));
        }
    }
    out
}

fn expand_pattern(
    pattern: &str,
    original_base: &str,
    extension: &str,
    counter: u64,
    digits: usize,
    modified: &str,
) -> String {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = String::new();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '['
            && let Some(close_rel) = chars[i + 1..].iter().position(|&c| c == ']')
        {
            let close = i + 1 + close_rel;
            let token: String = chars[i + 1..close].iter().collect();
            match token.to_uppercase().as_str() {
                "N" => out.push_str(original_base),
                "E" => out.push_str(extension),
                "C" => {
                    let width = digits.max(1);
                    out.push_str(&format!("{:0width$}", counter, width = width));
                }
                upper => {
                    let date = DATE_TOKENS
                        .iter()
                        .find(|(name, _)| *name == upper)
                        .and_then(|(_, range)| modified.get(range.clone()));
                    match date {
                        Some(part) => out.push_str(part),
                        None => out.push_str(&format!("[{token}]")),
                    }
                }
            }
            i = close + 1;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn transform_case(text: &str, mode: CaseMode) -> String {
    match mode {
        CaseMode::Keep => text.to_string(),
        CaseMode::Lower => text.to_lowercase(),
        CaseMode::Upper => text.to_uppercase(),
    }
}

/// Build a rename plan for `sources` using `rules`.
///
/// Returns a list of planned renames with unchanged items included (flagged
/// `unchanged`). Errors (invalid names, duplicate destinations) are returned
/// as human-readable strings.
pub fn build_rename_plan(
    sources: &[PathBuf],
    rules: &RenameRules,
) -> Result<Vec<RenamePlanItem>, Vec<String>> {
    let mut errors: Vec<String> = Vec::new();
    let mut plan: Vec<RenamePlanItem> = Vec::new();
    let mut seen: HashMap<String, String> = HashMap::new();
    let regex = if rules.regex && !rules.search.is_empty() {
        Some(compile_regex(&rules.search, true).map_err(|err| vec![err])?)
    } else {
        None
    };
    let regex_replace = brace_group_numbers(&rules.replace);
    let needs_date = uses_date_tokens(&rules.pattern);

    for (index, source) in sources.iter().enumerate() {
        let (base, ext, _) = split_name(source);
        let old_name = source
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let counter = rules.counter_start.saturating_add(index as u64);
        let modified = if needs_date {
            let Some(text) = modified_text(source) else {
                errors.push(tr!("{}: cannot read the modification time", old_name));
                continue;
            };
            text
        } else {
            String::new()
        };
        let expanded = expand_pattern(
            &rules.pattern,
            &base,
            &ext,
            counter,
            rules.counter_digits,
            &modified,
        );
        let replaced = if let Some(regex) = &regex {
            regex
                .replace_all(&expanded, regex_replace.as_str())
                .into_owned()
        } else if rules.search.is_empty() {
            expanded
        } else {
            expanded.replace(&rules.search, &rules.replace)
        };
        let cased = transform_case(&replaced, rules.case_mode);
        let base_name = format!("{}{}{}", rules.prefix, cased, rules.suffix);
        // 樣式已用 `[E]` 自行放入副檔名時，不再自動附加一次。
        let new_name = if ext.is_empty() || rules.pattern.to_ascii_uppercase().contains("[E]") {
            base_name
        } else {
            format!("{base_name}.{ext}")
        };

        if let Err(err) = validate_item_name(&new_name) {
            errors.push(format!("{old_name}: {err}"));
            continue;
        }
        let Some(parent) = source.parent() else {
            errors.push(tr!("{}: item has no parent folder", old_name));
            continue;
        };
        let target = parent.join(&new_name);
        let key = path_key(&target);
        if let Some(previous) = seen.get(&key) {
            errors.push(tr!(
                "{}: new name '{}' collides with '{}'",
                old_name,
                new_name,
                previous
            ));
            continue;
        }
        seen.insert(key, old_name.clone());
        let unchanged = new_name == old_name;
        plan.push(RenamePlanItem {
            from: source.clone(),
            to: target,
            new_name,
            old_name,
            unchanged,
        });
    }

    if errors.is_empty() {
        Ok(plan)
    } else {
        Err(errors)
    }
}

/// Existence check that does not follow symlinks (a broken link still exists).
fn exists_no_follow(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// Execute a rename plan safely using a temporary-name phase, which also
/// supports case-only renames and swapping two names (A<->B).
pub fn execute_rename_plan(plan: &[RenamePlanItem]) -> io::Result<OpReport> {
    let active: Vec<&RenamePlanItem> = plan.iter().filter(|item| !item.unchanged).collect();
    let mut report = OpReport::default();
    if active.is_empty() {
        return Ok(report);
    }

    // Validate names and duplicate destinations.
    let mut targets: HashMap<String, ()> = HashMap::new();
    // 只有實際要改名的來源會讓出名稱；未變更的項目仍佔用其名稱。
    let source_keys: HashMap<String, ()> = active
        .iter()
        .filter(|item| exists_no_follow(&item.from))
        .map(|item| (path_key(&item.from), ()))
        .collect();
    for item in &active {
        if !exists_no_follow(&item.from) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                tr!("Source not found: {}", item.from.display()),
            ));
        }
        let Some(name) = item.to.file_name() else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                tr!("Target has no file name."),
            ));
        };
        validate_item_name(&name.to_string_lossy())
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        let Some(parent) = item.to.parent() else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                tr!("Target has no parent folder."),
            ));
        };
        if !parent.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                tr!("Target folder not found: {}", parent.display()),
            ));
        }
        let key = path_key(&item.to);
        if targets.insert(key.clone(), ()).is_some() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                tr!("Two or more items would be renamed to '{}'.", item.new_name),
            ));
        }
        if exists_no_follow(&item.to) && !source_keys.contains_key(&key) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                tr!("Target already exists: {}", item.to.display()),
            ));
        }
    }

    // Phase 1: move every source to a unique temporary name in the same folder.
    let pid = std::process::id();
    let mut temps: Vec<Option<PathBuf>> = Vec::with_capacity(active.len());
    for (idx, item) in active.iter().enumerate() {
        let parent = item.from.parent().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                tr!("Source has no parent folder."),
            )
        })?;
        let mut temp = parent.join(format!(".rscommander_tmp_{}_{}", pid, idx));
        let mut counter = 0u32;
        while exists_no_follow(&temp) {
            counter += 1;
            temp = parent.join(format!(".rscommander_tmp_{}_{}_{}", pid, idx, counter));
        }
        if let Err(err) = fs::rename(&item.from, &temp) {
            // Roll back already-temporary items.
            for (done_idx, previous) in temps.iter().enumerate() {
                if let Some(temp_path) = previous {
                    let _ = fs::rename(temp_path, &active[done_idx].from);
                }
            }
            return Err(err);
        }
        temps.push(Some(temp));
    }

    // Phase 2: temporary name -> final target.
    let mut completed: Vec<usize> = Vec::new();
    for (idx, item) in active.iter().enumerate() {
        let temp = temps[idx].as_ref().expect("temp name").clone();
        match fs::rename(&temp, &item.to) {
            Ok(()) => {
                completed.push(idx);
                report.moved += 1;
            }
            Err(err) => {
                // Best-effort rollback: move completed targets back to their
                // temporary names, then restore every temporary to its source.
                for &done_idx in completed.iter().rev() {
                    let _ = fs::rename(&active[done_idx].to, temps[done_idx].as_ref().unwrap());
                }
                for (rollback_idx, temp_path) in temps.iter().enumerate() {
                    if let Some(t) = temp_path
                        && exists_no_follow(t)
                    {
                        let _ = fs::rename(t, &active[rollback_idx].from);
                    }
                }
                return Err(err);
            }
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rscommander_rename_{}_{}_{}",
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

    #[test]
    fn pattern_tokens_and_counter() {
        let root = temp_dir("pattern");
        let files: Vec<PathBuf> = ["one.txt", "two.txt"]
            .iter()
            .map(|n| {
                let p = root.join(n);
                fs::write(&p, "x").unwrap();
                p
            })
            .collect();
        let rules = RenameRules {
            pattern: "[N]_[C]".to_string(),
            counter_digits: 3,
            ..RenameRules::default()
        };
        let plan = build_rename_plan(&files, &rules).unwrap();
        assert_eq!(plan[0].new_name, "one_001.txt");
        assert_eq!(plan[1].new_name, "two_002.txt");
        assert!(!plan[0].unchanged);
        let report = execute_rename_plan(&plan).unwrap();
        assert_eq!(report.moved, 2);
        assert!(root.join("one_001.txt").is_file());
        assert!(root.join("two_002.txt").is_file());
        assert!(!root.join("one.txt").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn extension_token_is_not_appended_twice() {
        let rules = RenameRules {
            pattern: "[N]-copy.[E]".to_string(),
            ..RenameRules::default()
        };
        let plan = build_rename_plan(&[PathBuf::from("/tmp/file.txt")], &rules).unwrap();
        assert_eq!(plan[0].new_name, "file-copy.txt");
    }

    #[test]
    fn search_replace_case_prefix_suffix() {
        let root = temp_dir("replace");
        let file = root.join("Report_2026.TXT");
        fs::write(&file, "x").unwrap();
        let rules = RenameRules {
            search: "_2026".to_string(),
            replace: "_final".to_string(),
            case_mode: CaseMode::Lower,
            prefix: "pre-".to_string(),
            suffix: "-v1".to_string(),
            ..RenameRules::default()
        };
        let plan = build_rename_plan(&[file], &rules).unwrap();
        assert_eq!(plan[0].new_name, "pre-report_final-v1.TXT");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn regex_replace_supports_groups_and_reports_errors() {
        let rules = |search: &str, replace: &str| RenameRules {
            search: search.to_string(),
            replace: replace.to_string(),
            regex: true,
            ..RenameRules::default()
        };
        let source = [PathBuf::from("/tmp/IMG_2026_07.jpg")];
        for (search, replace, expected) in [
            (r"IMG_(\d+)_(\d+)", "$2-$1", "07-2026.jpg"),
            (r"IMG_(\d+)_(\d+)", "$1_x", "2026_x.jpg"),
            (r"_(\d+)", "$$", "IMG$$.jpg"),
            (r"img", "x", "IMG_2026_07.jpg"),
            (r"(?i)img", "x", "x_2026_07.jpg"),
        ] {
            let plan = build_rename_plan(&source, &rules(search, replace)).unwrap();
            assert_eq!(plan[0].new_name, expected, "{search} {replace}");
        }
        assert_eq!(
            build_rename_plan(&source, &rules("(", ""))
                .unwrap_err()
                .len(),
            1
        );

        let both = [PathBuf::from("/tmp/a1.txt"), PathBuf::from("/tmp/a2.txt")];
        let errs = build_rename_plan(&both, &rules(r"\d", "")).unwrap_err();
        assert!(errs[0].contains("collides"));
    }

    #[test]
    fn date_tokens_use_local_modification_time() {
        let root = temp_dir("date");
        let file = root.join("a.txt");
        fs::write(&file, "x").unwrap();
        let time = crate::core::platform::local_datetime_to_system_time(2024, 7, 5, 13, 4, 9);
        fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(time.unwrap())
            .unwrap();
        let rules = RenameRules {
            pattern: "[YYYY][MM][DD]_[hh][nn][ss]_[N][X]".to_string(),
            ..RenameRules::default()
        };
        let plan = build_rename_plan(std::slice::from_ref(&file), &rules).unwrap();
        assert_eq!(plan[0].new_name, "20240705_130409_a[X].txt");
        fs::remove_file(&file).unwrap();
        assert!(build_rename_plan(&[file], &rules).is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_invalid_and_duplicate_names() {
        let root = temp_dir("invalid");
        let a = root.join("a.txt");
        let b = root.join("b.txt");
        fs::write(&a, "x").unwrap();
        fs::write(&b, "y").unwrap();

        let rules = RenameRules {
            pattern: "same".to_string(),
            ..RenameRules::default()
        };
        let errs = build_rename_plan(&[a.clone(), b.clone()], &rules).unwrap_err();
        assert!(errs.iter().any(|e| e.contains("collides")));

        let bad = RenameRules {
            pattern: "bad/name".to_string(),
            ..RenameRules::default()
        };
        let errs = build_rename_plan(std::slice::from_ref(&a), &bad).unwrap_err();
        assert!(errs.iter().any(|e| e.contains("not allowed")));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn swaps_names_in_two_phases() {
        let root = temp_dir("swap");
        let a = root.join("alpha.txt");
        let b = root.join("beta.txt");
        fs::write(&a, "A").unwrap();
        fs::write(&b, "B").unwrap();
        let plan = vec![
            RenamePlanItem {
                from: a.clone(),
                to: b.clone(),
                new_name: "beta.txt".into(),
                old_name: "alpha.txt".into(),
                unchanged: false,
            },
            RenamePlanItem {
                from: b.clone(),
                to: a.clone(),
                new_name: "alpha.txt".into(),
                old_name: "beta.txt".into(),
                unchanged: false,
            },
        ];
        execute_rename_plan(&plan).unwrap();
        assert_eq!(fs::read_to_string(&a).unwrap(), "B");
        assert_eq!(fs::read_to_string(&b).unwrap(), "A");

        // Swapping with an unrelated existing target name is rejected.
        let c = root.join("gamma.txt");
        fs::write(&c, "C").unwrap();
        let conflict = vec![RenamePlanItem {
            from: a.clone(),
            to: c.clone(),
            new_name: "gamma.txt".into(),
            old_name: "alpha.txt".into(),
            unchanged: false,
        }];
        assert!(execute_rename_plan(&conflict).is_err());
        let _ = fs::remove_dir_all(&root);
    }
}
