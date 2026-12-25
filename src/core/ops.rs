//! File operations used by the commander panels: copy, move/rename, delete,
//! create directory/file and recycle-bin deletion.
//!
//! The `*_controlled` entry points accept a cancellation flag and a progress
//! callback so they can run on a background thread while the UI stays
//! responsive. The plain functions are thin convenience wrappers.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(windows)]
use super::platform::{RecycleError, RecycleUpdate};
use super::platform::{TrashBin, is_same_or_inside, path_key, same_path, strip_extended_prefix};

const COPY_BUFFER_BYTES: usize = 64 * 1024;
/// Unix 的 `rename` 屬輕量 syscall，逐項移動可提供最細取消粒度；
/// Windows 改由 `IFileOperation` 透過 `IFileOperationProgressSink` 回報細部進度與即時取消。
#[cfg(not(windows))]
const RECYCLE_BATCH_SIZE: usize = 1;

/// How to resolve existing destination paths during copy / move.
#[derive(Clone, Debug)]
pub enum ConflictPolicy {
    Overwrite,
    Skip,
    /// Overwrite everything except destinations whose `path_key` is listed.
    OverwriteExcept(HashSet<String>),
}

impl ConflictPolicy {
    pub fn overwrite_all() -> Self {
        ConflictPolicy::Overwrite
    }

    pub fn skip_all() -> Self {
        ConflictPolicy::Skip
    }

    pub fn new_overwrite_except(skip_keys: HashSet<String>) -> Self {
        ConflictPolicy::OverwriteExcept(skip_keys)
    }

    pub fn should_overwrite(&self, dest: &Path) -> bool {
        match self {
            ConflictPolicy::Overwrite => true,
            ConflictPolicy::Skip => false,
            ConflictPolicy::OverwriteExcept(skip) => !skip.contains(&path_key(dest)),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct OpReport {
    pub copied_files: u64,
    pub copied_bytes: u64,
    pub skipped: u64,
    pub removed: u64,
    pub moved: u64,
}

/// Snapshot of a background operation's progress.
#[derive(Clone, Debug, Default)]
pub struct JobProgress {
    /// "Preparing", "Copying", "Moving", "Deleting", "Recycling"
    pub phase: String,
    /// Item currently being processed (usually a path or file name).
    pub current: String,
    pub items_done: u64,
    pub items_total: u64,
    pub bytes_done: u64,
    pub bytes_total: u64,
    /// 細部作業進度比例（0.0..=1.0）。當單一項目內部進行且無法預知精確位元組數時
    /// （例如 Windows `IFileOperation` 回收大型資料夾），優先以此比例顯示進度。
    pub work_ratio: Option<f32>,
}

impl JobProgress {
    pub fn items_ratio(&self) -> f32 {
        if let Some(ratio) = self.work_ratio {
            return ratio.clamp(0.0, 1.0);
        }
        if self.items_total == 0 {
            0.0
        } else {
            (self.items_done as f32 / self.items_total as f32).clamp(0.0, 1.0)
        }
    }

    pub fn bytes_ratio(&self) -> f32 {
        if self.bytes_total == 0 {
            0.0
        } else {
            (self.bytes_done as f32 / self.bytes_total as f32).clamp(0.0, 1.0)
        }
    }
}

/// Result error that distinguishes a user cancellation from an I/O failure.
#[derive(Debug)]
pub enum OpError {
    Cancelled(OpReport),
    Io(io::Error),
}

impl OpError {
    pub fn into_io(self) -> io::Error {
        match self {
            OpError::Cancelled(_) => {
                io::Error::new(io::ErrorKind::Interrupted, tr!("Operation cancelled"))
            }
            OpError::Io(err) => err,
        }
    }

    pub fn is_cancelled(&self) -> bool {
        matches!(self, OpError::Cancelled(_))
    }
}

impl std::fmt::Display for OpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OpError::Cancelled(_) => f.write_str(tr!("Operation cancelled")),
            OpError::Io(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for OpError {}

impl From<io::Error> for OpError {
    fn from(err: io::Error) -> Self {
        OpError::Io(err)
    }
}

pub type ProgressFn<'a> = &'a mut dyn FnMut(&JobProgress);

fn emit(progress: &mut dyn FnMut(&JobProgress), state: &JobProgress, current: &str) {
    let mut snap = state.clone();
    snap.current = current.to_string();
    progress(&snap);
}

fn check_cancel(cancel: &AtomicBool, report: &OpReport) -> Result<(), OpError> {
    if cancel.load(Ordering::Relaxed) {
        Err(OpError::Cancelled(report.clone()))
    } else {
        Ok(())
    }
}

fn invalid_input(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

/// Remove the read-only attribute so that a file can be deleted or replaced.
/// Symlinks are left alone (`set_permissions` would change their target). On
/// Unix only the owner write bit is added.
fn clear_readonly(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() || !meta.permissions().readonly() {
        return Ok(());
    }
    #[cfg(unix)]
    let perms = {
        use std::os::unix::fs::PermissionsExt;
        fs::Permissions::from_mode(meta.permissions().mode() | 0o200)
    };
    #[cfg(not(unix))]
    let perms = {
        let mut perms = meta.permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        perms
    };
    fs::set_permissions(path, perms)
}

/// Delete a symlink itself (never its target). Windows directory links need
/// `remove_dir`; on Unix every symlink is removed with `unlink`.
fn remove_symlink(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    if path.is_dir() {
        return fs::remove_dir(path);
    }
    fs::remove_file(path)
}

/// Windows device names that cannot be used as file names (with any extension).
fn is_reserved_device_name(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.len() == 4
            && matches!(stem.as_bytes()[3], b'1'..=b'9'))
}

/// Validate a new item name typed by the user (no path separators or illegal
/// Windows filename characters).
pub fn validate_item_name(name: &str) -> Result<(), String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(tr!("The name must not be empty.").to_string());
    }
    if trimmed == "." || trimmed == ".." {
        return Err(tr!("The name is reserved.").to_string());
    }
    if name.ends_with(' ') || trimmed.ends_with('.') {
        return Err(tr!("The name must not end with a space or a dot.").to_string());
    }
    if is_reserved_device_name(trimmed) {
        return Err(tr!("The name is reserved.").to_string());
    }
    const ILLEGAL: &[char] = &['<', '>', ':', '"', '/', '\\', '|', '?', '*'];
    if trimmed
        .chars()
        .any(|c| ILLEGAL.contains(&c) || (c as u32) < 32)
    {
        return Err(tr!("The name contains characters that are not allowed.").to_string());
    }
    Ok(())
}

fn path_exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// Sizes counted for progress reporting.
#[derive(Clone, Copy, Debug, Default)]
pub struct TreeStats {
    /// Regular files (non-directory entries).
    pub files: u64,
    /// Total file bytes.
    pub bytes: u64,
    /// Files + directories (used as the progress item count).
    pub entries: u64,
}

pub fn tree_stats(path: &Path) -> TreeStats {
    let mut stats = TreeStats::default();
    accumulate_stats(path, &mut stats);
    stats
}

fn accumulate_stats(path: &Path, stats: &mut TreeStats) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    stats.entries += 1;
    if meta.file_type().is_symlink() {
        stats.files += 1;
        stats.bytes += meta.len();
        return;
    }
    if meta.is_dir() {
        if let Ok(reader) = fs::read_dir(path) {
            for item in reader.flatten() {
                accumulate_stats(&item.path(), stats);
            }
        }
    } else {
        stats.files += 1;
        stats.bytes += meta.len();
    }
}

pub fn scan_paths(sources: &[PathBuf]) -> TreeStats {
    let mut total = TreeStats::default();
    for src in sources {
        let s = tree_stats(src);
        total.files += s.files;
        total.bytes += s.bytes;
        total.entries += s.entries;
    }
    total
}

/// Compute total size of a directory tree.
pub fn directory_stats(path: &Path) -> (u64, u64) {
    let stats = tree_stats(path);
    (stats.files, stats.bytes)
}

/// List destination paths that already exist and would be overwritten by a
/// copy/move of `sources` into `dest_dir`.
pub fn collect_conflicts(sources: &[PathBuf], dest_dir: &Path) -> Vec<PathBuf> {
    let mut conflicts = Vec::new();
    for src in sources {
        let Some(name) = src.file_name() else {
            continue;
        };
        collect_conflict(src, &dest_dir.join(name), &mut conflicts);
    }
    conflicts
}

/// 列出把單一 `src` 複製到完整目的路徑 `dest`（可改名）時會覆寫的既有路徑。
/// 規則與 `collect_conflicts` 相同：`dest` 已存在時列出 `dest`；若來源與目的
/// 都是資料夾，則遞迴列出子項目中已存在的路徑。
pub fn collect_conflicts_to(src: &Path, dest: &Path) -> Vec<PathBuf> {
    let mut conflicts = Vec::new();
    collect_conflict(src, dest, &mut conflicts);
    conflicts
}

fn collect_conflict(src: &Path, dest: &Path, conflicts: &mut Vec<PathBuf>) {
    if !path_exists(dest) {
        return;
    }
    if is_real_dir(src) && is_real_dir(dest) {
        if let Ok(reader) = fs::read_dir(src) {
            for item in reader.flatten() {
                collect_conflict(&item.path(), &dest.join(item.file_name()), conflicts);
            }
        }
    } else {
        conflicts.push(dest.to_path_buf());
    }
}

/// Check that a copy is structurally possible before touching anything.
pub fn validate_copy(sources: &[PathBuf], dest_dir: &Path) -> io::Result<()> {
    let dest_meta = fs::metadata(dest_dir).map_err(|_| {
        io::Error::new(
            io::ErrorKind::NotFound,
            tr!("Target folder not found: {}", dest_dir.display()),
        )
    })?;
    if !dest_meta.is_dir() {
        return Err(invalid_input(tr!("The target is not a folder.")));
    }
    for src in sources {
        if !path_exists(src) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                tr!("Source not found: {}", src.display()),
            ));
        }
        let Some(name) = src.file_name() else {
            return Err(invalid_input(tr!("The source has no file name.")));
        };
        let dest = dest_dir.join(name);
        if same_path(src, &dest) {
            return Err(invalid_input(tr!(
                "Source and destination are identical. Choose another target folder."
            )));
        }
        if src.is_dir() && is_same_or_inside(src, dest_dir) {
            return Err(invalid_input(tr!("Cannot copy a folder into itself.")));
        }
    }
    Ok(())
}

/// 驗證「把單一 `src` 複製成完整目的路徑 `dest`」是否可行（供同目錄複製改名使用）。
/// 與 `validate_copy` 的規則相同，差別在於目的檔名由呼叫端指定，而不是固定沿用
/// 來源檔名：
/// - 來源必須存在；
/// - 目的名稱（`dest` 的最後一段）必須是合法的 Windows 檔名；
/// - 目的所在的資料夾必須存在；
/// - 不得與來源是同一個路徑（不分大小寫）；
/// - 來源是資料夾時，不得複製到自己的子樹內。
pub fn validate_copy_to(src: &Path, dest: &Path) -> io::Result<()> {
    if !path_exists(src) {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            tr!("Source not found: {}", src.display()),
        ));
    }
    let Some(dest_name) = dest.file_name() else {
        return Err(invalid_input(tr!("The destination has no file name.")));
    };
    validate_item_name(&dest_name.to_string_lossy()).map_err(|e| invalid_input(&e))?;
    let Some(parent) = dest.parent() else {
        return Err(invalid_input(tr!("The destination folder is missing.")));
    };
    let parent_meta = fs::metadata(parent).map_err(|_| {
        io::Error::new(
            io::ErrorKind::NotFound,
            tr!("Target folder not found: {}", parent.display()),
        )
    })?;
    if !parent_meta.is_dir() {
        return Err(invalid_input(tr!("The target is not a folder.")));
    }
    if same_path(src, dest) {
        return Err(invalid_input(tr!(
            "The new name is identical to the current name."
        )));
    }
    if src.is_dir() && is_same_or_inside(src, dest) {
        return Err(invalid_input(tr!("Cannot copy a folder into itself.")));
    }
    Ok(())
}

/// Check that moving `sources` into `dest_dir` is possible.
pub fn validate_move_to_dir(sources: &[PathBuf], dest_dir: &Path) -> io::Result<()> {
    let dest_meta = fs::metadata(dest_dir).map_err(|_| {
        io::Error::new(
            io::ErrorKind::NotFound,
            tr!("Target folder not found: {}", dest_dir.display()),
        )
    })?;
    if !dest_meta.is_dir() {
        return Err(invalid_input(tr!("The target is not a folder.")));
    }
    for src in sources {
        if !path_exists(src) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                tr!("Source not found: {}", src.display()),
            ));
        }
        let Some(name) = src.file_name() else {
            return Err(invalid_input(tr!("The source has no file name.")));
        };
        let dest = dest_dir.join(name);
        if same_path(src, &dest) {
            return Err(invalid_input(tr!(
                "Source and destination are the same folder. Choose another target."
            )));
        }
        if src.is_dir() && is_same_or_inside(src, dest_dir) {
            return Err(invalid_input(tr!("Cannot move a folder into itself.")));
        }
    }
    Ok(())
}

/// Recursively copy `sources` into `dest_dir` (synchronous convenience API).
pub fn execute_copy(
    sources: &[PathBuf],
    dest_dir: &Path,
    policy: ConflictPolicy,
) -> io::Result<OpReport> {
    let cancel = AtomicBool::new(false);
    let mut noop: Box<dyn FnMut(&JobProgress)> = Box::new(|_| {});
    execute_copy_controlled(sources, dest_dir, policy, &cancel, &mut *noop)
        .map_err(OpError::into_io)
}

/// Recursively copy `sources` into `dest_dir` with progress and cancellation.
pub fn execute_copy_controlled(
    sources: &[PathBuf],
    dest_dir: &Path,
    policy: ConflictPolicy,
    cancel: &AtomicBool,
    progress: ProgressFn,
) -> Result<OpReport, OpError> {
    validate_copy(sources, dest_dir)?;
    let totals = scan_paths(sources);
    let mut state = JobProgress {
        phase: tr!("Copying").to_string(),
        current: String::new(),
        items_done: 0,
        items_total: totals.entries,
        bytes_done: 0,
        bytes_total: totals.bytes,
        work_ratio: None,
    };
    emit(progress, &state, tr!("Preparing..."));
    let mut report = OpReport::default();
    for src in sources {
        check_cancel(cancel, &report)?;
        let Some(name) = src.file_name() else {
            continue;
        };
        let dest = dest_dir.join(name);
        copy_item(
            src,
            &dest,
            &policy,
            &mut report,
            cancel,
            progress,
            &mut state,
        )?;
    }
    emit(progress, &state, "");
    Ok(report)
}

/// 把單一 `src` 複製成指定路徑 `dest`（可改名；供 Shift+F5 同目錄複製改名使用）。
/// 重用與 `execute_copy_controlled` 相同的 `copy_item`、衝突政策、進度回報與取消機制。
pub fn execute_copy_to_controlled(
    src: &Path,
    dest: &Path,
    policy: ConflictPolicy,
    cancel: &AtomicBool,
    progress: ProgressFn,
) -> Result<OpReport, OpError> {
    validate_copy_to(src, dest)?;
    let totals = tree_stats(src);
    let mut state = JobProgress {
        phase: tr!("Copying").to_string(),
        current: String::new(),
        items_done: 0,
        items_total: totals.entries,
        bytes_done: 0,
        bytes_total: totals.bytes,
        work_ratio: None,
    };
    emit(progress, &state, tr!("Preparing..."));
    let mut report = OpReport::default();
    check_cancel(cancel, &report)?;
    copy_item(
        src,
        dest,
        &policy,
        &mut report,
        cancel,
        progress,
        &mut state,
    )?;
    emit(progress, &state, "");
    Ok(report)
}

fn copy_item(
    src: &Path,
    dest: &Path,
    policy: &ConflictPolicy,
    report: &mut OpReport,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&JobProgress),
    state: &mut JobProgress,
) -> Result<(), OpError> {
    check_cancel(cancel, report)?;
    if same_path(src, dest) {
        return Err(OpError::Io(invalid_input(tr!(
            "Source and destination are identical."
        ))));
    }
    let meta = fs::symlink_metadata(src)?;
    let name = src
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();

    if meta.file_type().is_symlink() {
        if path_exists(dest) {
            if !policy.should_overwrite(dest) {
                report.skipped += 1;
                state.items_done += 1;
                emit(progress, state, &name);
                return Ok(());
            }
            remove_path(dest)?;
        }
        copy_symlink(src, dest)?;
        report.copied_files += 1;
        state.items_done += 1;
        state.bytes_done += meta.len();
        emit(progress, state, &name);
        return Ok(());
    }

    if meta.is_dir() {
        if path_exists(dest) {
            let dest_meta = fs::symlink_metadata(dest)?;
            if !dest_meta.is_dir() {
                if !policy.should_overwrite(dest) {
                    let sub = tree_stats(src);
                    report.skipped += 1;
                    state.items_done += sub.entries;
                    state.bytes_done += sub.bytes;
                    emit(progress, state, &name);
                    return Ok(());
                }
                remove_path(dest)?;
            }
        }
        if !path_exists(dest) {
            fs::create_dir_all(dest)?;
        }
        state.items_done += 1;
        emit(progress, state, &name);
        for item in fs::read_dir(src)? {
            let item = item?;
            copy_item(
                &item.path(),
                &dest.join(item.file_name()),
                policy,
                report,
                cancel,
                progress,
                state,
            )?;
        }
        Ok(())
    } else {
        if path_exists(dest) {
            if policy.should_overwrite(dest) {
                remove_path(dest)?;
            } else {
                report.skipped += 1;
                state.items_done += 1;
                state.bytes_done += meta.len();
                emit(progress, state, &name);
                return Ok(());
            }
        }
        copy_file_contents(src, dest, &meta, report, cancel, progress, state, &name)?;
        report.copied_files += 1;
        report.copied_bytes += meta.len();
        state.items_done += 1;
        emit(progress, state, &name);
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
fn copy_file_contents(
    src: &Path,
    dest: &Path,
    meta: &fs::Metadata,
    report: &OpReport,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&JobProgress),
    state: &mut JobProgress,
    name: &str,
) -> Result<(), OpError> {
    let mut reader = File::open(src)?;
    let mut writer = File::create(dest)?;
    let mut buffer = vec![0u8; COPY_BUFFER_BYTES];
    let result = (|| -> Result<(), OpError> {
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(OpError::Cancelled(report.clone()));
            }
            let read = reader.read(&mut buffer)?;
            if read == 0 {
                return Ok(());
            }
            writer.write_all(&buffer[..read])?;
            state.bytes_done += read as u64;
            emit(progress, state, name);
        }
    })();
    drop(writer);
    if result.is_err() {
        // Never leave a half-written destination behind.
        let _ = fs::remove_file(dest);
        return result;
    }
    let _ = fs::set_permissions(dest, meta.permissions());
    Ok(())
}

/// Recreate the symlink `src` at `dest` (the link itself, not its target).
fn copy_symlink(src: &Path, dest: &Path) -> io::Result<()> {
    let target = fs::read_link(src)?;
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&target, dest)
    }
    #[cfg(windows)]
    {
        if src.is_dir() {
            std::os::windows::fs::symlink_dir(&target, dest)
        } else {
            std::os::windows::fs::symlink_file(&target, dest)
        }
    }
}

/// Delete a file or directory tree (clears read-only attributes first).
pub fn remove_path(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        return remove_symlink(path);
    }
    if meta.is_dir() {
        // A read-only folder cannot have its entries removed on Unix.
        let _ = clear_readonly(path);
        for item in fs::read_dir(path)? {
            let item = item?;
            remove_path(&item.path())?;
        }
        return fs::remove_dir(path);
    }
    clear_readonly(path)?;
    fs::remove_file(path)
}

/// Permanently delete the given paths. Returns the number of top-level items.
pub fn delete_items(paths: &[PathBuf]) -> io::Result<OpReport> {
    let cancel = AtomicBool::new(false);
    let mut noop: Box<dyn FnMut(&JobProgress)> = Box::new(|_| {});
    delete_items_controlled(paths, &cancel, &mut *noop).map_err(OpError::into_io)
}

/// Permanently delete paths with progress and cancellation.
pub fn delete_items_controlled(
    paths: &[PathBuf],
    cancel: &AtomicBool,
    progress: ProgressFn,
) -> Result<OpReport, OpError> {
    let totals = scan_paths(paths);
    let mut state = JobProgress {
        phase: tr!("Deleting").to_string(),
        current: String::new(),
        items_done: 0,
        items_total: totals.entries,
        bytes_done: 0,
        bytes_total: totals.bytes,
        work_ratio: None,
    };
    emit(progress, &state, tr!("Preparing..."));
    let mut report = OpReport::default();
    for path in paths {
        check_cancel(cancel, &report)?;
        delete_item(path, cancel, progress, &mut state).map_err(|err| match err {
            // Keep the count of items already deleted before the cancel.
            OpError::Cancelled(_) => OpError::Cancelled(report.clone()),
            other => other,
        })?;
        report.removed += 1;
    }
    emit(progress, &state, "");
    Ok(report)
}

fn delete_item(
    path: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&JobProgress),
    state: &mut JobProgress,
) -> Result<(), OpError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(OpError::Cancelled(OpReport::default()));
    }
    let meta = fs::symlink_metadata(path)?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned());
    if meta.file_type().is_symlink() {
        remove_symlink(path)?;
        state.items_done += 1;
        emit(progress, state, &name);
        return Ok(());
    }
    if meta.is_dir() {
        let _ = clear_readonly(path);
        for item in fs::read_dir(path)? {
            let item = item?;
            delete_item(&item.path(), cancel, progress, state)?;
        }
        fs::remove_dir(path)?;
        state.items_done += 1;
        emit(progress, state, &name);
        Ok(())
    } else {
        clear_readonly(path)?;
        fs::remove_file(path)?;
        state.items_done += 1;
        state.bytes_done += meta.len();
        emit(progress, state, &name);
        Ok(())
    }
}

/// 把項目移到資源回收筒 / 垃圾桶：
/// - Windows 透過 COM `IFileOperation` + `IFileOperationProgressSink`，在單一大型資料夾內
///   也會回報細部進度並即時回應暫停／取消；
/// - Unix 以頂層項目逐項搬移並在項目間檢查取消。
///
/// 已移走的項目不會還原；取消時 `OpError::Cancelled` 的報告記錄已移走的頂層項目數量。
pub fn recycle_items_controlled(
    paths: &[PathBuf],
    cancel: &AtomicBool,
    progress: ProgressFn,
) -> Result<OpReport, OpError> {
    if paths.is_empty() {
        return Ok(OpReport::default());
    }
    check_cancel(cancel, &OpReport::default())?;
    let bin = TrashBin::open()?;
    #[cfg(windows)]
    {
        let mut state = JobProgress {
            phase: tr!("Recycling").to_string(),
            current: tr!("Preparing...").to_string(),
            items_done: 0,
            items_total: paths.len() as u64,
            bytes_done: 0,
            bytes_total: 0,
            work_ratio: None,
        };
        progress(&state);
        let mut on_update = |update: RecycleUpdate| {
            state.current = update.current;
            state.items_done = update.items_done;
            state.work_ratio = update.work_ratio;
            progress(&state);
        };
        match bin.recycle_controlled(paths, cancel, &mut on_update) {
            Ok(removed) => {
                state.items_done = removed.max(paths.len() as u64);
                state.work_ratio = None;
                emit(progress, &state, "");
                Ok(OpReport {
                    removed,
                    ..Default::default()
                })
            }
            Err(RecycleError::Cancelled { removed }) => Err(OpError::Cancelled(OpReport {
                removed,
                ..Default::default()
            })),
            Err(RecycleError::Io { err, removed }) => {
                if removed > 0 {
                    Err(OpError::Io(io::Error::new(
                        err.kind(),
                        tr!(
                            "{} ({} item(s) already moved to the Recycle Bin)",
                            err,
                            removed
                        ),
                    )))
                } else {
                    Err(OpError::Io(err))
                }
            }
        }
    }
    #[cfg(not(windows))]
    {
        recycle_each(paths, RECYCLE_BATCH_SIZE, cancel, progress, &mut |batch| {
            bin.recycle(batch)
        })
    }
}

#[cfg_attr(windows, allow(dead_code))]
fn recycle_each(
    paths: &[PathBuf],
    batch_size: usize,
    cancel: &AtomicBool,
    progress: ProgressFn,
    recycle: &mut dyn FnMut(&[PathBuf]) -> io::Result<()>,
) -> Result<OpReport, OpError> {
    let mut state = JobProgress {
        phase: tr!("Recycling").to_string(),
        current: String::new(),
        items_done: 0,
        items_total: paths.len() as u64,
        bytes_done: 0,
        bytes_total: 0,
        work_ratio: None,
    };
    let mut report = OpReport::default();
    let step = batch_size.max(1);
    for chunk in paths.chunks(step) {
        check_cancel(cancel, &report)?;
        let first = &chunk[0];
        let name = first
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| first.to_string_lossy().into_owned());
        emit(progress, &state, &name);
        if let Err(err) = recycle(chunk) {
            if report.removed > 0 {
                return Err(OpError::Io(io::Error::new(
                    err.kind(),
                    tr!(
                        "{} ({} item(s) already moved to the Recycle Bin)",
                        err,
                        report.removed
                    ),
                )));
            }
            return Err(OpError::Io(err));
        }
        let moved = chunk.len() as u64;
        state.items_done += moved;
        report.removed += moved;
        emit(progress, &state, &name);
    }
    emit(progress, &state, "");
    Ok(report)
}

/// Move or rename `src` to the exact destination path `dest` (synchronous).
pub fn move_item(src: &Path, dest: &Path) -> io::Result<()> {
    let cancel = AtomicBool::new(false);
    let mut noop: Box<dyn FnMut(&JobProgress)> = Box::new(|_| {});
    move_item_controlled(src, dest, false, &cancel, &mut *noop).map_err(OpError::into_io)
}

/// Move or rename `src` to the exact destination path `dest`.
///
/// `replace_existing`：目標已存在且不是資料夾時（使用者已確認覆寫），以來源取代它；
/// 為 false 時目標已存在一律回報錯誤。資料夾目標永遠不會被整個取代（要合併請用
/// [`execute_move_to_dir_controlled`]）。
pub fn move_item_controlled(
    src: &Path,
    dest: &Path,
    replace_existing: bool,
    cancel: &AtomicBool,
    progress: ProgressFn,
) -> Result<(), OpError> {
    if !path_exists(src) {
        return Err(OpError::Io(io::Error::new(
            io::ErrorKind::NotFound,
            tr!("Source not found: {}", src.display()),
        )));
    }
    if same_path(src, dest) {
        // Same path (including a case-only difference on Windows): use a
        // temporary name so case-only renames work reliably.
        if src == dest {
            return Ok(());
        }
        let Some(parent) = src.parent() else {
            return Err(OpError::Io(invalid_input(tr!(
                "The item has no parent folder."
            ))));
        };
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let pid = std::process::id();
        let mut temp = parent.join(format!(".rscommander_case_{}_{}", pid, nanos));
        let mut counter = 0u32;
        while temp.exists() {
            counter += 1;
            temp = parent.join(format!(".rscommander_case_{}_{}_{}", pid, nanos, counter));
        }
        fs::rename(src, &temp)?;
        return match fs::rename(&temp, dest) {
            Ok(()) => Ok(()),
            Err(err) => {
                let _ = fs::rename(&temp, src);
                Err(OpError::Io(err))
            }
        };
    }
    if src.is_dir() && is_same_or_inside(src, dest) {
        return Err(OpError::Io(invalid_input(tr!(
            "Cannot move a folder into itself."
        ))));
    }
    let replacing = path_exists(dest) && replace_existing && !is_real_dir(dest);
    if path_exists(dest) && !replacing {
        return Err(OpError::Io(io::Error::new(
            io::ErrorKind::AlreadyExists,
            tr!(
                "Target already exists: {}",
                strip_extended_prefix(&dest.to_string_lossy())
            ),
        )));
    }
    let Some(parent) = dest.parent() else {
        return Err(OpError::Io(invalid_input(tr!(
            "The target path has no parent folder."
        ))));
    };
    let parent_meta = fs::metadata(parent).map_err(|_| {
        io::Error::new(
            io::ErrorKind::NotFound,
            tr!("Target folder not found: {}", parent.display()),
        )
    })?;
    if !parent_meta.is_dir() {
        return Err(OpError::Io(invalid_input(tr!(
            "The target folder is not a directory."
        ))));
    }

    let stats = tree_stats(src);
    let mut state = JobProgress {
        phase: tr!("Moving").to_string(),
        current: String::new(),
        items_done: 0,
        items_total: stats.entries.max(1),
        bytes_done: 0,
        bytes_total: stats.bytes,
        work_ratio: None,
    };
    let name = src
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    emit(progress, &state, &name);
    check_cancel(cancel, &OpReport::default())?;

    // 資料夾無法 rename 蓋過檔案：先移除被確認覆寫的目標檔。
    if replacing && is_real_dir(src) {
        remove_path(dest)?;
    }
    let renamed = match fs::rename(src, dest) {
        // 同磁碟區的檔案 rename 會直接取代目標；失敗（例如 Windows 唯讀目標）時移除後再試一次。
        Err(err) if replacing && !is_cross_device(&err) && path_exists(dest) => {
            remove_path(dest)?;
            fs::rename(src, dest)
        }
        other => other,
    };
    match renamed {
        Ok(()) => {
            state.items_done = state.items_total;
            state.bytes_done = state.bytes_total;
            emit(progress, &state, &name);
            Ok(())
        }
        Err(err) if !is_cross_device(&err) => Err(OpError::Io(err)),
        Err(_) => {
            // Cross-volume move: copy then delete.
            let mut report = OpReport::default();
            copy_item(
                src,
                dest,
                &ConflictPolicy::Overwrite,
                &mut report,
                cancel,
                progress,
                &mut state,
            )?;
            remove_path(src)?;
            state.items_done = state.items_total;
            state.bytes_done = state.bytes_total;
            emit(progress, &state, &name);
            Ok(())
        }
    }
}

/// Move several sources into `dest_dir` with conflicts and cancellation.
pub fn execute_move_to_dir_controlled(
    sources: &[PathBuf],
    dest_dir: &Path,
    policy: ConflictPolicy,
    cancel: &AtomicBool,
    progress: ProgressFn,
) -> Result<OpReport, OpError> {
    validate_move_to_dir(sources, dest_dir)?;
    let per_source: Vec<TreeStats> = sources.iter().map(|p| tree_stats(p)).collect();
    let mut total = TreeStats::default();
    for s in &per_source {
        total.files += s.files;
        total.bytes += s.bytes;
        total.entries += s.entries;
    }
    let mut state = JobProgress {
        phase: tr!("Moving").to_string(),
        current: String::new(),
        items_done: 0,
        items_total: total.entries,
        bytes_done: 0,
        bytes_total: total.bytes,
        work_ratio: None,
    };
    emit(progress, &state, tr!("Preparing..."));
    let mut report = OpReport::default();
    for (src, stats) in sources.iter().zip(per_source.iter()) {
        check_cancel(cancel, &report)?;
        let Some(name) = src.file_name() else {
            continue;
        };
        let dest = dest_dir.join(name);
        let name_text = name.to_string_lossy().into_owned();
        if path_exists(&dest) {
            if is_real_dir(src) && is_real_dir(&dest) {
                // 資料夾搬到既有同名資料夾：逐項合併，只覆寫政策允許的子項目。
                merge_move_dir(
                    src,
                    &dest,
                    &policy,
                    &mut report,
                    cancel,
                    progress,
                    &mut state,
                )?;
                report.moved += 1;
                state.items_done = state.items_done.min(state.items_total);
                emit(progress, &state, &name_text);
                continue;
            }
            if policy.should_overwrite(&dest) {
                remove_path(&dest)?;
            } else {
                report.skipped += 1;
                state.items_done += stats.entries;
                state.bytes_done += stats.bytes;
                emit(progress, &state, &name_text);
                continue;
            }
        }
        move_entry(
            src,
            &dest,
            *stats,
            &mut report,
            cancel,
            progress,
            &mut state,
        )?;
        report.moved += 1;
        state.items_done = state.items_done.min(state.items_total);
        emit(progress, &state, &name_text);
    }
    emit(progress, &state, "");
    Ok(report)
}

/// True when `path` itself (not following symlinks) is a directory.
fn is_real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
}

fn is_cross_device(err: &io::Error) -> bool {
    err.kind() == io::ErrorKind::CrossesDevices
}

/// Move `src` to a destination that does not exist: rename, or copy + delete
/// when the rename crosses volumes.
fn move_entry(
    src: &Path,
    dest: &Path,
    stats: TreeStats,
    report: &mut OpReport,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&JobProgress),
    state: &mut JobProgress,
) -> Result<(), OpError> {
    match fs::rename(src, dest) {
        Ok(()) => {
            state.items_done += stats.entries;
            state.bytes_done += stats.bytes;
            Ok(())
        }
        Err(err) if is_cross_device(&err) => {
            copy_item(
                src,
                dest,
                &ConflictPolicy::Overwrite,
                report,
                cancel,
                progress,
                state,
            )?;
            remove_path(src)?;
            Ok(())
        }
        Err(err) => Err(OpError::Io(err)),
    }
}

/// Merge the directory `src` into the existing directory `dest`, applying
/// `policy` to each conflicting child. `src` is removed only when emptied.
fn merge_move_dir(
    src: &Path,
    dest: &Path,
    policy: &ConflictPolicy,
    report: &mut OpReport,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&JobProgress),
    state: &mut JobProgress,
) -> Result<(), OpError> {
    for item in fs::read_dir(src)? {
        check_cancel(cancel, report)?;
        let item = item?;
        let child_src = item.path();
        let child_dest = dest.join(item.file_name());
        let name = item.file_name().to_string_lossy().into_owned();
        let stats = tree_stats(&child_src);
        if path_exists(&child_dest) {
            if is_real_dir(&child_src) && is_real_dir(&child_dest) {
                merge_move_dir(
                    &child_src,
                    &child_dest,
                    policy,
                    report,
                    cancel,
                    progress,
                    state,
                )?;
                emit(progress, state, &name);
                continue;
            }
            if !policy.should_overwrite(&child_dest) {
                report.skipped += 1;
                state.items_done += stats.entries;
                state.bytes_done += stats.bytes;
                emit(progress, state, &name);
                continue;
            }
            remove_path(&child_dest)?;
        }
        move_entry(
            &child_src,
            &child_dest,
            stats,
            report,
            cancel,
            progress,
            state,
        )?;
        emit(progress, state, &name);
    }
    state.items_done += 1;
    // 有被略過的子項目時來源資料夾不是空的，保留它。
    let _ = fs::remove_dir(src);
    Ok(())
}

/// Move several sources into `dest_dir` (synchronous convenience API).
pub fn move_to_dir(
    sources: &[PathBuf],
    dest_dir: &Path,
    policy: ConflictPolicy,
) -> io::Result<OpReport> {
    let cancel = AtomicBool::new(false);
    let mut noop: Box<dyn FnMut(&JobProgress)> = Box::new(|_| {});
    execute_move_to_dir_controlled(sources, dest_dir, policy, &cancel, &mut *noop)
        .map_err(OpError::into_io)
}

/// Replace the last path component (rename inside the same directory).
pub fn rename_in_place(src: &Path, new_name: &str) -> io::Result<PathBuf> {
    validate_item_name(new_name).map_err(|e| invalid_input(&e))?;
    let parent = src
        .parent()
        .ok_or_else(|| invalid_input(tr!("The item has no parent folder.")))?;
    let dest = parent.join(new_name.trim());
    move_item(src, &dest)?;
    Ok(dest)
}

pub fn create_directory(parent: &Path, name: &str) -> io::Result<PathBuf> {
    validate_item_name(name).map_err(|e| invalid_input(&e))?;
    let path = parent.join(name.trim());
    if path_exists(&path) {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            tr!("An item with this name already exists."),
        ));
    }
    fs::create_dir(&path)?;
    Ok(path)
}

pub fn create_empty_file(parent: &Path, name: &str) -> io::Result<PathBuf> {
    validate_item_name(name).map_err(|e| invalid_input(&e))?;
    let path = parent.join(name.trim());
    if path_exists(&path) {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            tr!("An item with this name already exists."),
        ));
    }
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::io::Write;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rscommander_ops_{}_{}_{}",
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
    fn copies_files_and_conflicts() {
        let root = temp_dir("copy");
        let src_dir = root.join("src");
        let dst_dir = root.join("dst");
        fs::create_dir_all(&src_dir).unwrap();
        fs::create_dir_all(&dst_dir).unwrap();
        let src = src_dir.join("a.txt");
        let mut f = File::create(&src).unwrap();
        writeln!(f, "hello").unwrap();

        let dest = dst_dir.join("a.txt");
        File::create(&dest).unwrap();
        let conflicts = collect_conflicts(std::slice::from_ref(&src), &dst_dir);
        assert_eq!(conflicts, vec![dest.clone()]);

        let report =
            execute_copy(std::slice::from_ref(&src), &dst_dir, ConflictPolicy::Skip).unwrap();
        assert_eq!(report.skipped, 1);
        assert_eq!(fs::read_to_string(&dest).unwrap(), "");

        let report = execute_copy(
            std::slice::from_ref(&src),
            &dst_dir,
            ConflictPolicy::Overwrite,
        )
        .unwrap();
        assert_eq!(report.copied_files, 1);
        assert_eq!(fs::read_to_string(&dest).unwrap(), "hello\n");

        // Copying a file onto itself is refused.
        assert!(
            execute_copy(
                std::slice::from_ref(&dest),
                &dst_dir,
                ConflictPolicy::Overwrite
            )
            .is_err()
        );

        // OverwriteExcept: skip one destination and overwrite another.
        let src2 = src_dir.join("b.txt");
        fs::write(&src2, "bbb").unwrap();
        let dest2 = dst_dir.join("b.txt");
        fs::write(&dest2, "old").unwrap();
        fs::write(&dest, "old-a").unwrap();
        let skip = HashSet::from([path_key(&dest)]);
        let policy = ConflictPolicy::new_overwrite_except(skip);
        let report = execute_copy(&[src.clone(), src2.clone()], &dst_dir, policy).unwrap();
        assert_eq!(report.skipped, 1);
        assert_eq!(report.copied_files, 1);
        assert_eq!(fs::read_to_string(&dest).unwrap(), "old-a");
        assert_eq!(fs::read_to_string(&dest2).unwrap(), "bbb");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn copies_to_new_name_in_same_folder() {
        let root = temp_dir("copyrename");
        let src = root.join("a.txt");
        fs::write(&src, "hello").unwrap();

        // 新名稱：沒有衝突時可驗證並複製，原檔保留。
        let dest = root.join("b.txt");
        assert!(validate_copy_to(&src, &dest).is_ok());
        assert!(collect_conflicts_to(&src, &dest).is_empty());
        let cancel = AtomicBool::new(false);
        let mut sink = |_p: &JobProgress| {};
        let report =
            execute_copy_to_controlled(&src, &dest, ConflictPolicy::Overwrite, &cancel, &mut sink)
                .unwrap();
        assert_eq!(report.copied_files, 1);
        assert_eq!(fs::read_to_string(&src).unwrap(), "hello");
        assert_eq!(fs::read_to_string(&dest).unwrap(), "hello");

        // 目的檔已存在時列為衝突：Skip 不覆寫，Overwrite 才覆寫。
        fs::write(&dest, "old").unwrap();
        fs::write(&src, "new").unwrap();
        assert_eq!(collect_conflicts_to(&src, &dest), vec![dest.clone()]);
        let report =
            execute_copy_to_controlled(&src, &dest, ConflictPolicy::Skip, &cancel, &mut sink)
                .unwrap();
        assert_eq!(report.skipped, 1);
        assert_eq!(fs::read_to_string(&dest).unwrap(), "old");
        let report =
            execute_copy_to_controlled(&src, &dest, ConflictPolicy::Overwrite, &cancel, &mut sink)
                .unwrap();
        assert_eq!(report.copied_files, 1);
        assert_eq!(fs::read_to_string(&dest).unwrap(), "new");

        // 同名與非法字元都要拒絕；大小寫不同只在不分大小寫的檔案系統上視為同名。
        assert_eq!(
            validate_copy_to(&src, &root.join("A.TXT")).is_err(),
            crate::core::platform::CASE_INSENSITIVE_FS
        );
        assert!(validate_copy_to(&src, &src).is_err());
        assert!(validate_copy_to(&src, &root.join("bad:name.txt")).is_err());
        // 目標資料夾不存在也要拒絕。
        let missing = root.join("missing").join("c.txt");
        assert!(validate_copy_to(&src, &missing).is_err());

        // 資料夾改名複製，且不得複製到自己的子樹。
        let dir_src = root.join("folder");
        fs::create_dir_all(dir_src.join("inner")).unwrap();
        fs::write(dir_src.join("inner").join("x.txt"), "x").unwrap();
        let dir_dest = root.join("folder - Copy");
        assert!(validate_copy_to(&dir_src, &dir_dest).is_ok());
        let report = execute_copy_to_controlled(
            &dir_src,
            &dir_dest,
            ConflictPolicy::Overwrite,
            &cancel,
            &mut sink,
        )
        .unwrap();
        assert_eq!(report.copied_files, 1);
        assert_eq!(
            fs::read_to_string(dir_dest.join("inner").join("x.txt")).unwrap(),
            "x"
        );
        assert!(validate_copy_to(&dir_src, &dir_src.join("nested")).is_err());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn copies_directories_recursively() {
        let root = temp_dir("dirs");
        let src = root.join("source");
        let dst = root.join("target");
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::create_dir_all(&dst).unwrap();
        File::create(src.join("sub").join("x.bin")).unwrap();

        let report =
            execute_copy(std::slice::from_ref(&src), &dst, ConflictPolicy::Overwrite).unwrap();
        assert_eq!(report.copied_files, 1);
        assert!(dst.join("source").join("sub").join("x.bin").is_file());

        // Copying a folder into itself is refused.
        assert!(execute_copy(std::slice::from_ref(&src), &src, ConflictPolicy::Overwrite).is_err());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn controlled_copy_reports_progress_and_cancels() {
        let root = temp_dir("progress");
        let src_dir = root.join("src");
        let dst_dir = root.join("dst");
        fs::create_dir_all(&src_dir).unwrap();
        fs::create_dir_all(&dst_dir).unwrap();
        fs::write(src_dir.join("a.bin"), vec![7u8; 200_000]).unwrap();

        let cancel = AtomicBool::new(false);
        let mut updates: Vec<JobProgress> = Vec::new();
        let mut sink = |p: &JobProgress| updates.push(p.clone());
        let report = execute_copy_controlled(
            &[src_dir.join("a.bin")],
            &dst_dir,
            ConflictPolicy::Overwrite,
            &cancel,
            &mut sink,
        )
        .unwrap();
        assert_eq!(report.copied_files, 1);
        assert_eq!(report.copied_bytes, 200_000);
        assert!(updates.iter().any(|p| p.bytes_total == 200_000));
        assert!(updates.last().unwrap().bytes_done == 200_000);
        assert!(dst_dir.join("a.bin").is_file());

        // Pre-cancelled run copies nothing.
        let cancel = AtomicBool::new(true);
        let dst2 = root.join("dst2");
        fs::create_dir_all(&dst2).unwrap();
        let mut sink = |_p: &JobProgress| {};
        let err = execute_copy_controlled(
            &[src_dir.join("a.bin")],
            &dst2,
            ConflictPolicy::Overwrite,
            &cancel,
            &mut sink,
        )
        .unwrap_err();
        assert!(err.is_cancelled());
        assert!(!dst2.join("a.bin").exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn single_move_replaces_existing_file_only_when_confirmed() {
        let root = temp_dir("replace");
        let src = root.join("a.txt");
        let dest = root.join("b.txt");
        fs::write(&src, "new").unwrap();
        fs::write(&dest, "old").unwrap();
        let cancel = AtomicBool::new(false);
        let mut sink = |_p: &JobProgress| {};
        // Without confirmation the existing file is kept.
        assert!(move_item_controlled(&src, &dest, false, &cancel, &mut sink).is_err());
        assert_eq!(fs::read_to_string(&dest).unwrap(), "old");
        // Confirmed overwrite replaces it.
        move_item_controlled(&src, &dest, true, &cancel, &mut sink).unwrap();
        assert_eq!(fs::read_to_string(&dest).unwrap(), "new");
        assert!(!src.exists());
        // A folder target is never replaced wholesale, even with confirmation.
        let folder = root.join("folder");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("keep.txt"), "keep").unwrap();
        assert!(move_item_controlled(&dest, &folder, true, &cancel, &mut sink).is_err());
        assert!(folder.join("keep.txt").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn moves_renames_and_deletes() {
        let root = temp_dir("move");
        let src = root.join("a.txt");
        File::create(&src).unwrap();
        let dest = root.join("b.txt");
        move_item(&src, &dest).unwrap();
        assert!(!src.exists());
        assert!(dest.exists());

        // Moving onto an existing file is refused.
        File::create(&src).unwrap();
        assert!(move_item(&src, &dest).is_err());

        let renamed = rename_in_place(&dest, "c.txt").unwrap();
        assert!(renamed.exists());
        assert!(!dest.exists());

        let dir = root.join("nested");
        fs::create_dir(&dir).unwrap();
        File::create(dir.join("inner.txt")).unwrap();
        delete_items(std::slice::from_ref(&dir)).unwrap();
        assert!(!dir.exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn moves_multiple_items_into_target_folder() {
        let root = temp_dir("multimove");
        let src_dir = root.join("src");
        let dst_dir = root.join("dst");
        fs::create_dir_all(&src_dir).unwrap();
        fs::create_dir_all(&dst_dir).unwrap();
        let a = src_dir.join("a.txt");
        let b = src_dir.join("b.txt");
        fs::write(&a, "a").unwrap();
        fs::write(&b, "b").unwrap();
        fs::write(dst_dir.join("b.txt"), "existing").unwrap();

        let report = move_to_dir(&[a.clone(), b.clone()], &dst_dir, ConflictPolicy::Skip).unwrap();
        assert_eq!(report.moved, 1);
        assert_eq!(report.skipped, 1);
        assert!(dst_dir.join("a.txt").is_file());
        assert!(!a.exists());
        assert!(b.exists());
        assert_eq!(
            fs::read_to_string(dst_dir.join("b.txt")).unwrap(),
            "existing"
        );

        // Moving all items to the same directory is rejected.
        assert!(move_to_dir(std::slice::from_ref(&b), &src_dir, ConflictPolicy::Skip).is_err());

        // Move the remaining item with overwrite.
        let report = move_to_dir(
            std::slice::from_ref(&b),
            &dst_dir,
            ConflictPolicy::Overwrite,
        )
        .unwrap();
        assert_eq!(report.moved, 1);
        assert_eq!(fs::read_to_string(dst_dir.join("b.txt")).unwrap(), "b");
        assert!(!b.exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn moving_folder_onto_existing_folder_merges_instead_of_deleting() {
        let root = temp_dir("mergemove");
        let src = root.join("src").join("docs");
        let dst_dir = root.join("dst");
        let dest = dst_dir.join("docs");
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::create_dir_all(dest.join("sub")).unwrap();
        fs::write(src.join("new.txt"), "new").unwrap();
        fs::write(src.join("keep.txt"), "src-keep").unwrap();
        fs::write(src.join("over.txt"), "src-over").unwrap();
        fs::write(src.join("sub").join("deep.txt"), "src-deep").unwrap();
        fs::write(dest.join("keep.txt"), "dst-keep").unwrap();
        fs::write(dest.join("over.txt"), "dst-over").unwrap();
        fs::write(dest.join("only_dst.txt"), "untouched").unwrap();
        fs::write(dest.join("sub").join("only_dst_deep.txt"), "untouched").unwrap();

        let conflicts = collect_conflicts(std::slice::from_ref(&src), &dst_dir);
        assert_eq!(conflicts.len(), 2);
        let policy =
            ConflictPolicy::new_overwrite_except(HashSet::from([path_key(&dest.join("keep.txt"))]));
        let report = move_to_dir(std::slice::from_ref(&src), &dst_dir, policy).unwrap();
        assert_eq!(report.skipped, 1);
        assert_eq!(
            fs::read_to_string(dest.join("only_dst.txt")).unwrap(),
            "untouched"
        );
        assert_eq!(
            fs::read_to_string(dest.join("sub").join("only_dst_deep.txt")).unwrap(),
            "untouched"
        );
        assert_eq!(
            fs::read_to_string(dest.join("keep.txt")).unwrap(),
            "dst-keep"
        );
        assert_eq!(
            fs::read_to_string(dest.join("over.txt")).unwrap(),
            "src-over"
        );
        assert_eq!(fs::read_to_string(dest.join("new.txt")).unwrap(), "new");
        assert_eq!(
            fs::read_to_string(dest.join("sub").join("deep.txt")).unwrap(),
            "src-deep"
        );
        // The skipped file stays in the source folder.
        assert_eq!(
            fs::read_to_string(src.join("keep.txt")).unwrap(),
            "src-keep"
        );
        assert!(!src.join("over.txt").exists());

        // Overwrite-all still merges: existing destination-only files survive.
        let report = move_to_dir(
            std::slice::from_ref(&src),
            &dst_dir,
            ConflictPolicy::Overwrite,
        )
        .unwrap();
        assert_eq!(report.skipped, 0);
        assert!(!src.exists());
        assert_eq!(
            fs::read_to_string(dest.join("keep.txt")).unwrap(),
            "src-keep"
        );
        assert_eq!(
            fs::read_to_string(dest.join("only_dst.txt")).unwrap(),
            "untouched"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_copied_and_deleted_as_links() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let root = temp_dir("symlinks");
        let src_dir = root.join("src");
        let target_dir = root.join("target_dir");
        let dst_dir = root.join("dst");
        fs::create_dir_all(&src_dir).unwrap();
        fs::create_dir_all(&target_dir).unwrap();
        fs::create_dir_all(&dst_dir).unwrap();
        fs::write(target_dir.join("inside.txt"), "x").unwrap();
        let target_file = root.join("target.txt");
        fs::write(&target_file, "t").unwrap();
        fs::set_permissions(&target_file, fs::Permissions::from_mode(0o444)).unwrap();
        symlink(&target_dir, src_dir.join("dir_link")).unwrap();
        symlink(&target_file, src_dir.join("file_link")).unwrap();
        symlink(root.join("missing"), src_dir.join("broken_link")).unwrap();

        execute_copy(
            std::slice::from_ref(&src_dir),
            &dst_dir,
            ConflictPolicy::Overwrite,
        )
        .unwrap();
        for name in ["dir_link", "file_link", "broken_link"] {
            let copied = dst_dir.join("src").join(name);
            assert!(
                fs::symlink_metadata(&copied)
                    .unwrap()
                    .file_type()
                    .is_symlink()
            );
            assert_eq!(
                fs::read_link(&copied).unwrap(),
                fs::read_link(src_dir.join(name)).unwrap()
            );
        }

        delete_items(&[src_dir.join("dir_link"), src_dir.join("file_link")]).unwrap();
        remove_path(&dst_dir.join("src")).unwrap();
        // Targets are untouched, including their permissions.
        assert!(target_dir.join("inside.txt").exists());
        let mode = fs::metadata(&target_file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o444);

        fs::set_permissions(&target_file, fs::Permissions::from_mode(0o644)).unwrap();
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_reserved_and_trailing_names() {
        assert!(validate_item_name("CON").is_err());
        assert!(validate_item_name("com1.txt").is_err());
        assert!(validate_item_name("name ").is_err());
        assert!(validate_item_name("console").is_ok());
        assert!(validate_item_name("COM0").is_ok());
    }

    #[test]
    fn controlled_delete_reports_and_clears_readonly() {
        let root = temp_dir("delctl");
        let file = root.join("ro.txt");
        fs::write(&file, "x").unwrap();
        let mut perms = fs::metadata(&file).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&file, perms).unwrap();

        let cancel = AtomicBool::new(false);
        let mut updates = Vec::new();
        let mut sink = |p: &JobProgress| updates.push(p.clone());
        let report =
            delete_items_controlled(std::slice::from_ref(&root), &cancel, &mut sink).unwrap();
        assert_eq!(report.removed, 1);
        assert!(!root.exists());
        assert!(updates.iter().any(|p| p.items_total >= 2));
    }

    #[test]
    fn creates_named_items() {
        let root = temp_dir("create");
        let new_dir = create_directory(&root, "folder").unwrap();
        assert!(new_dir.is_dir());
        assert!(create_directory(&root, "folder").is_err());
        assert!(create_directory(&root, "bad/name").is_err());

        let new_file = create_empty_file(&root, "note.txt").unwrap();
        assert!(new_file.is_file());
        assert!(create_empty_file(&root, "note.txt").is_err());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn recycle_reports_progress_and_stops_on_cancel() {
        let root = temp_dir("recycle");
        let trash = root.join("trash");
        fs::create_dir_all(&trash).unwrap();
        let first = root.join("dir");
        fs::create_dir_all(&first).unwrap();
        File::create(first.join("a.txt"))
            .unwrap()
            .write_all(b"hello")
            .unwrap();
        let second = root.join("b.txt");
        File::create(&second).unwrap().write_all(b"abc").unwrap();
        let paths = vec![first.clone(), second.clone()];

        // 第一個項目移走後按下取消：第二個項目要保留，報告記錄已移走 1 個；
        // 以頂層項目計數且不先送 Preparing...（第一筆進度直接顯示第一個項目名稱）。
        let cancel = AtomicBool::new(false);
        let mut snapshots: Vec<JobProgress> = Vec::new();
        let mut progress = |p: &JobProgress| snapshots.push(p.clone());
        let mut recycle = |batch: &[PathBuf]| {
            for path in batch {
                fs::rename(path, trash.join(path.file_name().unwrap()))?;
            }
            cancel.store(true, Ordering::Relaxed);
            Ok(())
        };
        let result = recycle_each(&paths, 1, &cancel, &mut progress, &mut recycle);
        match result {
            Err(OpError::Cancelled(report)) => assert_eq!(report.removed, 1),
            other => panic!("expected cancellation, got {other:?}"),
        }
        assert!(!first.exists());
        assert!(trash.join("dir").join("a.txt").exists());
        assert!(second.exists());

        assert_eq!(snapshots.first().unwrap().current, "dir");
        let last = snapshots.last().unwrap();
        assert_eq!(last.phase, tr!("Recycling"));
        assert_eq!(last.current, "dir");
        assert_eq!((last.items_done, last.items_total), (1, 2));
        assert_eq!((last.bytes_done, last.bytes_total), (0, 0));

        // 批次模式（batch_size = 2）中途錯誤時，錯誤訊息包含已移走的項目數。
        let third = root.join("c.txt");
        let fourth = root.join("d.txt");
        File::create(&third).unwrap().write_all(b"1").unwrap();
        File::create(&fourth).unwrap().write_all(b"2").unwrap();
        let batch_paths = vec![second.clone(), third.clone(), fourth.clone()];
        let cancel = AtomicBool::new(false);
        let mut noop = |_: &JobProgress| {};
        let mut calls = 0usize;
        let mut fail_second_batch = |batch: &[PathBuf]| {
            calls += 1;
            if calls == 1 {
                assert_eq!(batch.len(), 2);
                Ok(())
            } else {
                Err(io::Error::new(io::ErrorKind::PermissionDenied, "denied"))
            }
        };
        let err =
            recycle_each(&batch_paths, 2, &cancel, &mut noop, &mut fail_second_batch).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("2 item(s) already moved to the "),
            "unexpected error: {msg}"
        );

        // 事先取消時不會移動任何項目。
        let cancel = AtomicBool::new(true);
        let result = recycle_items_controlled(std::slice::from_ref(&second), &cancel, &mut noop);
        assert!(matches!(result, Err(OpError::Cancelled(ref r)) if r.removed == 0));
        assert!(second.exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn job_progress_items_ratio_prefers_clamped_work_ratio() {
        let mut p = JobProgress {
            phase: "Recycling".into(),
            current: "HugeFolder".into(),
            items_done: 0,
            items_total: 1,
            bytes_done: 0,
            bytes_total: 0,
            work_ratio: Some(0.45),
        };
        assert!((p.items_ratio() - 0.45).abs() < 1e-6);
        p.work_ratio = Some(1.5);
        assert_eq!(p.items_ratio(), 1.0);
        p.work_ratio = Some(-0.2);
        assert_eq!(p.items_ratio(), 0.0);
        p.work_ratio = None;
        assert_eq!(p.items_ratio(), 0.0);
    }
}
