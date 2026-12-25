//! Synchronize two directories: scan both trees, classify files as left-only,
//! right-only, different or identical, then execute the chosen copy/delete
//! actions with progress and cancellation.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, FileTimes};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use super::ops::{self, JobProgress, OpError, OpReport};
use super::platform::{TrashBin, is_same_or_inside, same_path};

const COPY_BUFFER_BYTES: usize = 64 * 1024;
/// Tolerance when comparing modification times (FAT vs NTFS rounding).
pub const MTIME_TOLERANCE: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncStatus {
    LeftOnly,
    RightOnly,
    Different,
}

impl SyncStatus {
    pub fn label(self) -> &'static str {
        match self {
            SyncStatus::LeftOnly => tr!("Left only"),
            SyncStatus::RightOnly => tr!("Right only"),
            SyncStatus::Different => tr!("Different"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncAction {
    Skip,
    CopyLeftToRight,
    CopyRightToLeft,
    DeleteLeft,
    DeleteRight,
}

impl SyncAction {
    pub fn label(self) -> &'static str {
        match self {
            SyncAction::Skip => tr!("Skip"),
            SyncAction::CopyLeftToRight => tr!("To right"),
            SyncAction::CopyRightToLeft => tr!("To left"),
            SyncAction::DeleteLeft => tr!("Delete left"),
            SyncAction::DeleteRight => tr!("Delete right"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct SyncItem {
    /// Forward-slash separated path relative to the sync roots.
    pub relative_path: String,
    pub left_path: Option<PathBuf>,
    pub right_path: Option<PathBuf>,
    pub left_size: Option<u64>,
    pub right_size: Option<u64>,
    pub left_modified: Option<SystemTime>,
    pub right_modified: Option<SystemTime>,
    pub status: SyncStatus,
    /// 只存在於單側的空資料夾（有內容的資料夾由其中的檔案代表）。
    pub is_dir: bool,
}

impl SyncItem {
    pub fn allowed_actions(&self) -> &'static [SyncAction] {
        match self.status {
            SyncStatus::LeftOnly => &[
                SyncAction::Skip,
                SyncAction::CopyLeftToRight,
                SyncAction::DeleteLeft,
            ],
            SyncStatus::RightOnly => &[
                SyncAction::Skip,
                SyncAction::CopyRightToLeft,
                SyncAction::DeleteRight,
            ],
            SyncStatus::Different => &[
                SyncAction::Skip,
                SyncAction::CopyLeftToRight,
                SyncAction::CopyRightToLeft,
            ],
        }
    }

    /// Default suggested action: copy a one-sided file to the other side;
    /// for different files copy from the newer side, or skip when the
    /// modification times are equal within tolerance.
    pub fn suggested_action(&self) -> SyncAction {
        match self.status {
            SyncStatus::LeftOnly => SyncAction::CopyLeftToRight,
            SyncStatus::RightOnly => SyncAction::CopyRightToLeft,
            SyncStatus::Different => match (self.left_modified, self.right_modified) {
                (Some(left), Some(right)) => {
                    if left > right + MTIME_TOLERANCE {
                        SyncAction::CopyLeftToRight
                    } else if right > left + MTIME_TOLERANCE {
                        SyncAction::CopyRightToLeft
                    } else {
                        SyncAction::Skip
                    }
                }
                _ => SyncAction::Skip,
            },
        }
    }

    pub fn next_action(&self, current: SyncAction) -> SyncAction {
        let allowed = self.allowed_actions();
        let pos = allowed
            .iter()
            .position(|action| *action == current)
            .unwrap_or(0);
        allowed[(pos + 1) % allowed.len()]
    }

    pub fn to_task(&self, action: SyncAction) -> SyncTask {
        let size = match action {
            SyncAction::CopyLeftToRight | SyncAction::DeleteLeft => self.left_size.unwrap_or(0),
            SyncAction::CopyRightToLeft | SyncAction::DeleteRight => self.right_size.unwrap_or(0),
            SyncAction::Skip => 0,
        };
        SyncTask {
            relative_path: self.relative_path.clone(),
            action,
            size,
            is_dir: self.is_dir,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct SyncOptions {
    pub include_subdirs: bool,
    pub compare_content: bool,
}

impl Default for SyncOptions {
    fn default() -> Self {
        SyncOptions {
            include_subdirs: true,
            compare_content: false,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct SyncProgress {
    pub phase: String,
    pub current: String,
    pub dirs_scanned: u64,
    pub files_scanned: u64,
    pub differences: u64,
    /// 略過的符號連結數量。
    pub skipped_links: u64,
    /// 無法讀取而略過的資料夾數量；其內容可能被誤認為只存在於另一側。
    pub unreadable_dirs: u64,
}

#[derive(Clone, Debug, Default)]
pub struct SyncPlan {
    pub items: Vec<SyncItem>,
    pub same_files: u64,
    pub scanned_files: u64,
    pub scanned_dirs: u64,
    /// 略過的符號連結數量。
    pub skipped_links: u64,
    /// 無法讀取而略過的資料夾數量；其內容可能被誤認為只存在於另一側。
    pub unreadable_dirs: u64,
    pub cancelled: bool,
}

#[derive(Clone, Debug)]
pub struct SyncTask {
    pub relative_path: String,
    pub action: SyncAction,
    pub size: u64,
    pub is_dir: bool,
}

impl SyncTask {
    pub fn label(&self) -> String {
        format!("{} {}", self.action.label(), self.relative_path)
    }
}

/// Validate that both roots are folders and do not overlap.
pub fn validate_sync_roots(left: &Path, right: &Path) -> io::Result<()> {
    let left_meta = fs::metadata(left).map_err(|_| {
        io::Error::new(
            io::ErrorKind::NotFound,
            tr!("Left folder not found: {}", left.display()),
        )
    })?;
    let right_meta = fs::metadata(right).map_err(|_| {
        io::Error::new(
            io::ErrorKind::NotFound,
            tr!("Right folder not found: {}", right.display()),
        )
    })?;
    if !left_meta.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr!("Left path is not a folder."),
        ));
    }
    if !right_meta.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr!("Right path is not a folder."),
        ));
    }
    if same_path(left, right) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr!("Left and right panels point to the same folder."),
        ));
    }
    if is_same_or_inside(left, right) || is_same_or_inside(right, left) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr!("Cannot synchronize folders that are nested inside each other."),
        ));
    }
    Ok(())
}

#[derive(Clone, Debug)]
struct FileInfo {
    /// Relative path with the on-disk spelling of this side.
    rel: String,
    path: PathBuf,
    size: u64,
    modified: Option<SystemTime>,
}

/// Map key used to pair files of both sides. On case-insensitive file
/// systems (Windows, macOS default) `README.md` and `readme.md` are the same
/// file, so they must pair up instead of showing as two one-sided files.
fn match_key(rel: &str) -> String {
    if cfg!(any(windows, target_os = "macos")) {
        rel.to_lowercase()
    } else {
        rel.to_string()
    }
}

fn relative_key(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_string()
    } else {
        format!("{prefix}/{name}")
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_files(
    root: &Path,
    dir: &Path,
    prefix: &str,
    include_subdirs: bool,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&SyncProgress),
    files: &mut BTreeMap<String, FileInfo>,
    empty_dirs: &mut Vec<(String, PathBuf)>,
    stats: &mut SyncProgress,
) -> io::Result<bool> {
    if cancel.load(Ordering::Relaxed) {
        return Ok(false);
    }
    stats.phase = tr!("Scanning").to_string();
    stats.current = display_dir(dir, root);
    stats.dirs_scanned += 1;
    progress(stats);
    let reader = match fs::read_dir(dir) {
        Ok(reader) => reader,
        Err(_) => {
            stats.unreadable_dirs += 1;
            return Ok(true);
        }
    };
    let entries: Vec<io::Result<fs::DirEntry>> = reader.collect();
    // 讀取失敗的項目也算「有內容」，避免把不完整的清單誤判為空資料夾。
    if entries.is_empty() && !prefix.is_empty() {
        empty_dirs.push((prefix.to_string(), dir.to_path_buf()));
    }
    for entry in entries.into_iter().flatten() {
        if cancel.load(Ordering::Relaxed) {
            return Ok(false);
        }
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            stats.skipped_links += 1;
            continue;
        }
        let path = entry.path();
        let Some(name) = entry.file_name().to_str().map(|s| s.to_string()) else {
            continue;
        };
        if file_type.is_dir() {
            if !include_subdirs {
                continue;
            }
            let child_prefix = relative_key(prefix, &name);
            if !collect_files(
                root,
                &path,
                &child_prefix,
                true,
                cancel,
                progress,
                files,
                empty_dirs,
                stats,
            )? {
                return Ok(false);
            }
        } else if file_type.is_file() {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let rel = relative_key(prefix, &name);
            files.insert(
                match_key(&rel),
                FileInfo {
                    rel,
                    path,
                    size: meta.len(),
                    modified: meta.modified().ok(),
                },
            );
        }
    }
    Ok(true)
}

fn display_dir(dir: &Path, root: &Path) -> String {
    display_relative(dir.strip_prefix(root).unwrap_or(dir))
}

fn display_relative(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    if text == "." { String::new() } else { text }
}

/// Fill `buf` as far as possible; returns fewer bytes only at end of file.
fn read_full(file: &mut File, buf: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match file.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(err) => return Err(err),
        }
    }
    Ok(filled)
}

fn files_equal_contents(left: &Path, right: &Path, cancel: &AtomicBool) -> io::Result<bool> {
    let mut left_file = File::open(left)?;
    let mut right_file = File::open(right)?;
    let mut left_buf = vec![0u8; COPY_BUFFER_BYTES];
    let mut right_buf = vec![0u8; COPY_BUFFER_BYTES];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(io::Error::from(io::ErrorKind::Interrupted));
        }
        let left_n = read_full(&mut left_file, &mut left_buf)?;
        let right_n = read_full(&mut right_file, &mut right_buf)?;
        if left_n != right_n || left_buf[..left_n] != right_buf[..right_n] {
            return Ok(false);
        }
        if left_n == 0 {
            return Ok(true);
        }
    }
}

fn times_differ(left: Option<SystemTime>, right: Option<SystemTime>) -> bool {
    match (left, right) {
        (Some(l), Some(r)) => match l.duration_since(r) {
            Ok(diff) => diff > MTIME_TOLERANCE,
            Err(err) => err.duration() > MTIME_TOLERANCE,
        },
        (None, Some(_)) | (Some(_), None) => true,
        (None, None) => false,
    }
}

/// Scan both trees and return only items that differ.
pub fn scan_sync(
    left_root: &Path,
    right_root: &Path,
    options: SyncOptions,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&SyncProgress),
) -> io::Result<SyncPlan> {
    validate_sync_roots(left_root, right_root)?;
    let mut stats = SyncProgress {
        phase: tr!("Scanning").to_string(),
        ..Default::default()
    };
    let mut left_files = BTreeMap::new();
    let mut right_files = BTreeMap::new();
    let mut left_empty = Vec::new();
    let mut right_empty = Vec::new();

    let completed = collect_files(
        left_root,
        left_root,
        "",
        options.include_subdirs,
        cancel,
        progress,
        &mut left_files,
        &mut left_empty,
        &mut stats,
    )?;
    if !completed {
        stats.phase = tr!("Cancelled").to_string();
        progress(&stats);
        return Ok(SyncPlan {
            scanned_dirs: stats.dirs_scanned,
            cancelled: true,
            ..Default::default()
        });
    }
    let completed = collect_files(
        right_root,
        right_root,
        "",
        options.include_subdirs,
        cancel,
        progress,
        &mut right_files,
        &mut right_empty,
        &mut stats,
    )?;
    if !completed {
        stats.phase = tr!("Cancelled").to_string();
        progress(&stats);
        return Ok(SyncPlan {
            scanned_dirs: stats.dirs_scanned,
            cancelled: true,
            ..Default::default()
        });
    }

    let mut keys = BTreeSet::new();
    keys.extend(left_files.keys().cloned());
    keys.extend(right_files.keys().cloned());
    let mut plan = SyncPlan::default();
    for key in keys {
        if cancel.load(Ordering::Relaxed) {
            plan.cancelled = true;
            plan.scanned_dirs = stats.dirs_scanned;
            plan.scanned_files = stats.files_scanned;
            plan.same_files = stats.files_scanned.saturating_sub(plan.items.len() as u64);
            stats.phase = tr!("Cancelled").to_string();
            progress(&stats);
            return Ok(plan);
        }
        let left = left_files.get(&key);
        let right = right_files.get(&key);
        let item_status = match (left, right) {
            (Some(_), None) => Some(SyncStatus::LeftOnly),
            (None, Some(_)) => Some(SyncStatus::RightOnly),
            (Some(l), Some(r)) => {
                let different = if l.size != r.size {
                    true
                } else if options.compare_content {
                    match files_equal_contents(&l.path, &r.path, cancel) {
                        Ok(equal) => !equal,
                        Err(_) => true,
                    }
                } else {
                    times_differ(l.modified, r.modified)
                };
                if different {
                    Some(SyncStatus::Different)
                } else {
                    None
                }
            }
            (None, None) => None,
        };
        stats.files_scanned += 1;
        stats.current = key.clone();
        if let Some(status) = item_status {
            plan.items.push(SyncItem {
                relative_path: left.or(right).map(|f| f.rel.clone()).unwrap_or(key.clone()),
                left_path: left.map(|f| f.path.clone()),
                right_path: right.map(|f| f.path.clone()),
                left_size: left.map(|f| f.size),
                right_size: right.map(|f| f.size),
                left_modified: left.and_then(|f| f.modified),
                right_modified: right.and_then(|f| f.modified),
                status,
                is_dir: false,
            });
            stats.differences = plan.items.len() as u64;
        } else {
            plan.same_files += 1;
        }
        progress(&stats);
    }
    for (empty_dirs, other_root, status) in [
        (left_empty, right_root, SyncStatus::LeftOnly),
        (right_empty, left_root, SyncStatus::RightOnly),
    ] {
        for (rel, path) in empty_dirs {
            // 另一側同名位置已有任何項目（資料夾、檔案或 symlink）時不列出。
            if fs::symlink_metadata(other_root.join(&rel)).is_ok() {
                continue;
            }
            let (left_path, right_path) = if status == SyncStatus::LeftOnly {
                (Some(path), None)
            } else {
                (None, Some(path))
            };
            plan.items.push(SyncItem {
                relative_path: rel,
                left_path,
                right_path,
                left_size: None,
                right_size: None,
                left_modified: None,
                right_modified: None,
                status,
                is_dir: true,
            });
        }
    }
    plan.items
        .sort_by_cached_key(|item| match_key(&item.relative_path));
    stats.differences = plan.items.len() as u64;
    plan.scanned_dirs = stats.dirs_scanned;
    plan.scanned_files = stats.files_scanned;
    plan.skipped_links = stats.skipped_links;
    plan.unreadable_dirs = stats.unreadable_dirs;
    stats.phase = tr!("Done").to_string();
    stats.current.clear();
    progress(&stats);
    Ok(plan)
}

/// Turn a task's `/`-separated relative path into a path below a root,
/// refusing anything that could escape it (`..`, absolute paths, drives).
fn relative_to_path(relative: &str) -> io::Result<PathBuf> {
    let valid = !relative.is_empty()
        && relative.split('/').all(|part| {
            !part.is_empty() && part != "." && part != ".." && !part.contains(['\\', ':'])
        });
    if !valid {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr!("Invalid relative path: {}", relative),
        ));
    }
    Ok(relative.split('/').collect())
}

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

fn copy_with_progress(
    src: &Path,
    dest: &Path,
    cancel: &AtomicBool,
    state: &mut JobProgress,
    report: &OpReport,
    progress: &mut dyn FnMut(&JobProgress),
    name: &str,
) -> Result<(), OpError> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    if let Ok(dest_meta) = fs::symlink_metadata(dest)
        && dest_meta.is_dir()
    {
        return Err(OpError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr!("Destination is a folder: {}", dest.display()),
        )));
    }
    let meta = fs::metadata(src)?;
    let mut reader = File::open(src)?;
    // Write next to the destination first and replace it only when the copy
    // is complete, so a failure or cancel never loses the existing file.
    let file_name = dest
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let temp = dest.with_file_name(format!(
        ".{}.rscommander-{}.tmp",
        file_name,
        std::process::id()
    ));
    let result = (|| -> Result<(), OpError> {
        let mut writer = File::create(&temp)?;
        let mut buffer = vec![0u8; COPY_BUFFER_BYTES];
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(OpError::Cancelled(report.clone()));
            }
            let read = reader.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            writer.write_all(&buffer[..read])?;
            state.bytes_done += read as u64;
            emit(progress, state, name);
        }
        // Set the time before the permissions: a read-only file can no longer
        // be opened for writing.
        if let Ok(modified) = meta.modified() {
            let _ = writer.set_times(FileTimes::new().set_modified(modified));
        }
        drop(writer);
        let _ = fs::set_permissions(&temp, meta.permissions());
        if fs::rename(&temp, dest).is_err() {
            // Windows cannot replace a read-only file by rename.
            ops::remove_path(dest)?;
            fs::rename(&temp, dest)?;
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = ops::remove_path(&temp);
    }
    result
}

/// Execute the selected sync tasks. Returns an operation report; cancellation
/// stops before the next task and removes any partially copied file.
///
/// `use_trash` 為 `true` 時刪除動作改為移至資源回收筒／垃圾桶；移動失敗即回報錯誤，
/// 不會退回永久刪除。
pub fn execute_sync_controlled(
    left_root: &Path,
    right_root: &Path,
    tasks: &[SyncTask],
    use_trash: bool,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&JobProgress),
) -> Result<OpReport, OpError> {
    let has_delete = tasks.iter().any(|task| {
        matches!(
            task.action,
            SyncAction::DeleteLeft | SyncAction::DeleteRight
        )
    });
    if use_trash && has_delete {
        let bin = TrashBin::open()?;
        let mut recycle = |path: &Path| bin.recycle(&[path.to_path_buf()]);
        execute_sync_with(
            left_root,
            right_root,
            tasks,
            Some(&mut recycle),
            cancel,
            progress,
        )
    } else {
        execute_sync_with(left_root, right_root, tasks, None, cancel, progress)
    }
}

/// 將單一路徑移至資源回收筒的動作（測試以假實作取代，不碰真正的垃圾桶）。
type RecycleFn<'a> = dyn FnMut(&Path) -> io::Result<()> + 'a;

/// 刪除單側項目。空資料夾若在掃描後又有內容就回報錯誤，不連同新內容刪除。
fn delete_target(
    target: &Path,
    is_dir: bool,
    recycle: Option<&mut RecycleFn<'_>>,
) -> io::Result<()> {
    match recycle {
        Some(recycle) => {
            if is_dir && fs::read_dir(target)?.next().is_some() {
                return Err(io::Error::from(io::ErrorKind::DirectoryNotEmpty));
            }
            recycle(target)
        }
        None if is_dir => fs::remove_dir(target),
        None => ops::remove_path(target),
    }
}

fn execute_sync_with(
    left_root: &Path,
    right_root: &Path,
    tasks: &[SyncTask],
    mut recycle: Option<&mut RecycleFn<'_>>,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&JobProgress),
) -> Result<OpReport, OpError> {
    validate_sync_roots(left_root, right_root)?;
    let bytes_total: u64 = tasks
        .iter()
        .filter(|task| task.action != SyncAction::Skip)
        .map(|task| task.size)
        .sum();
    let mut state = JobProgress {
        phase: tr!("Synchronizing").to_string(),
        current: String::new(),
        items_done: 0,
        items_total: tasks.len() as u64,
        bytes_done: 0,
        bytes_total,
        work_ratio: None,
    };
    emit(progress, &state, tr!("Preparing..."));
    let mut report = OpReport::default();
    for task in tasks {
        check_cancel(cancel, &report)?;
        let rel_path = relative_to_path(&task.relative_path)?;
        match task.action {
            SyncAction::Skip => {
                report.skipped += 1;
                state.items_done += 1;
                emit(progress, &state, &task.relative_path);
            }
            SyncAction::CopyLeftToRight | SyncAction::CopyRightToLeft => {
                let (src_root, dst_root) = if task.action == SyncAction::CopyLeftToRight {
                    (left_root, right_root)
                } else {
                    (right_root, left_root)
                };
                let src = src_root.join(&rel_path);
                let dest = dst_root.join(&rel_path);
                let copied = if task.is_dir {
                    fs::create_dir_all(&dest).map_err(OpError::Io)
                } else {
                    copy_with_progress(
                        &src,
                        &dest,
                        cancel,
                        &mut state,
                        &report,
                        progress,
                        &task.relative_path,
                    )
                };
                copied.map_err(|err| match err {
                    OpError::Io(io_err) => OpError::Io(io::Error::new(
                        io_err.kind(),
                        format!("{}: {}", task.relative_path, io_err),
                    )),
                    other => other,
                })?;
                report.copied_files += 1;
                report.copied_bytes += task.size;
                state.items_done += 1;
                emit(progress, &state, &task.relative_path);
            }
            SyncAction::DeleteLeft | SyncAction::DeleteRight => {
                let root = if task.action == SyncAction::DeleteLeft {
                    left_root
                } else {
                    right_root
                };
                let target = root.join(&rel_path);
                if fs::symlink_metadata(&target).is_ok() {
                    delete_target(&target, task.is_dir, recycle.as_deref_mut()).map_err(|err| {
                        OpError::Io(io::Error::new(
                            err.kind(),
                            format!("{}: {}", task.relative_path, err),
                        ))
                    })?;
                }
                report.removed += 1;
                state.bytes_done += task.size;
                state.items_done += 1;
                emit(progress, &state, &task.relative_path);
            }
        }
    }
    emit(progress, &state, "");
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::OpenOptions;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rscommander_sync_{}_{}_{}",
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
    fn rejects_escaping_task_paths() {
        for bad in ["../x", "/etc/x", "a/../../x", "", "a//b", "C:/x", "a\\b"] {
            assert!(relative_to_path(bad).is_err(), "{bad}");
        }
        assert_eq!(
            relative_to_path("a/b.txt").unwrap(),
            Path::new("a").join("b.txt")
        );
    }

    #[test]
    fn failed_copy_keeps_existing_destination() {
        let root = temp_dir("keepdest");
        let left = root.join("left");
        let right = root.join("right");
        fs::create_dir_all(&left).unwrap();
        fs::create_dir_all(&right).unwrap();
        fs::write(right.join("a.txt"), "original").unwrap();
        let tasks = vec![SyncTask {
            relative_path: "a.txt".into(),
            action: SyncAction::CopyLeftToRight,
            size: 0,
            is_dir: false,
        }];
        let cancel = AtomicBool::new(false);
        assert!(
            execute_sync_controlled(&left, &right, &tasks, false, &cancel, &mut |_| {}).is_err()
        );
        assert_eq!(fs::read_to_string(right.join("a.txt")).unwrap(), "original");
        assert_eq!(fs::read_dir(&right).unwrap().count(), 1);
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn case_only_differences_pair_up() {
        let root = temp_dir("case");
        let left = root.join("left");
        let right = root.join("right");
        fs::create_dir_all(&left).unwrap();
        fs::create_dir_all(&right).unwrap();
        fs::write(left.join("README.md"), "left text").unwrap();
        fs::write(right.join("readme.md"), "right").unwrap();
        let cancel = AtomicBool::new(false);
        let plan = scan_sync(&left, &right, SyncOptions::default(), &cancel, &mut |_| {}).unwrap();
        assert_eq!(plan.items.len(), 1);
        assert_eq!(plan.items[0].status, SyncStatus::Different);
        assert_eq!(plan.items[0].relative_path, "README.md");
        let _ = fs::remove_dir_all(&root);
    }

    fn set_modified(path: &Path, time: SystemTime) {
        let file = OpenOptions::new().write(true).open(path).unwrap();
        file.set_times(FileTimes::new().set_modified(time)).unwrap();
    }

    #[test]
    fn scans_differences_and_content_mode() {
        let root = temp_dir("scan");
        let left = root.join("left");
        let right = root.join("right");
        fs::create_dir_all(left.join("sub")).unwrap();
        fs::create_dir_all(right.join("sub")).unwrap();
        fs::write(left.join("only_left.txt"), "L").unwrap();
        fs::write(right.join("only_right.txt"), "R").unwrap();
        fs::write(left.join("both.txt"), "left content").unwrap();
        fs::write(right.join("both.txt"), "right").unwrap();
        fs::write(left.join("same.txt"), "same").unwrap();
        fs::write(right.join("same.txt"), "same").unwrap();
        fs::write(left.join("sub").join("nested.txt"), "nested").unwrap();

        let cancel = AtomicBool::new(false);
        let mut updates = 0;
        let plan = {
            let mut sink = |_p: &SyncProgress| updates += 1;
            scan_sync(
                &left,
                &right,
                SyncOptions {
                    include_subdirs: true,
                    compare_content: false,
                },
                &cancel,
                &mut sink,
            )
            .unwrap()
        };
        assert!(!plan.cancelled);
        assert!(updates > 0);
        let mut sink = |_p: &SyncProgress| {};
        let by_name: BTreeMap<&str, &SyncItem> = plan
            .items
            .iter()
            .map(|item| (item.relative_path.as_str(), item))
            .collect();
        assert_eq!(by_name.len(), 4);
        assert_eq!(by_name["only_left.txt"].status, SyncStatus::LeftOnly);
        assert_eq!(by_name["only_right.txt"].status, SyncStatus::RightOnly);
        assert_eq!(by_name["both.txt"].status, SyncStatus::Different);
        assert_eq!(by_name["sub/nested.txt"].status, SyncStatus::LeftOnly);
        assert_eq!(plan.same_files, 1);
        assert_eq!(plan.scanned_files, 5);

        // Without subdirectories the nested file is ignored.
        let shallow = scan_sync(
            &left,
            &right,
            SyncOptions {
                include_subdirs: false,
                compare_content: false,
            },
            &cancel,
            &mut sink,
        )
        .unwrap();
        assert_eq!(shallow.items.len(), 3);

        // Content mode detects changed bytes with identical size and mtime.
        let fixed = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        fs::write(left.join("content.txt"), "aaaa").unwrap();
        fs::write(right.join("content.txt"), "bbbb").unwrap();
        set_modified(&left.join("content.txt"), fixed);
        set_modified(&right.join("content.txt"), fixed);
        let quick = scan_sync(
            &left,
            &right,
            SyncOptions {
                include_subdirs: false,
                compare_content: false,
            },
            &cancel,
            &mut sink,
        )
        .unwrap();
        assert!(quick.items.iter().all(|i| i.relative_path != "content.txt"));
        let deep = scan_sync(
            &left,
            &right,
            SyncOptions {
                include_subdirs: false,
                compare_content: true,
            },
            &cancel,
            &mut sink,
        )
        .unwrap();
        assert!(
            deep.items
                .iter()
                .any(|i| i.relative_path == "content.txt" && i.status == SyncStatus::Different)
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn executes_actions_and_preserves_mtime() {
        let root = temp_dir("exec");
        let left = root.join("left");
        let right = root.join("right");
        fs::create_dir_all(left.join("dir")).unwrap();
        fs::create_dir_all(right.join("dir")).unwrap();
        fs::write(left.join("copy_lr.txt"), "left to right").unwrap();
        fs::write(right.join("copy_rl.txt"), "right to left").unwrap();
        fs::write(left.join("delete_left.txt"), "gone").unwrap();
        fs::write(right.join("delete_right.txt"), "gone").unwrap();
        let fixed = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_123);
        set_modified(&left.join("copy_lr.txt"), fixed);

        let tasks = vec![
            SyncTask {
                relative_path: "dir/new.txt".to_string(),
                action: SyncAction::CopyLeftToRight,
                size: 0,
                is_dir: false,
            },
            SyncTask {
                relative_path: "copy_lr.txt".to_string(),
                action: SyncAction::CopyLeftToRight,
                size: 13,
                is_dir: false,
            },
            SyncTask {
                relative_path: "copy_rl.txt".to_string(),
                action: SyncAction::CopyRightToLeft,
                size: 13,
                is_dir: false,
            },
            SyncTask {
                relative_path: "delete_left.txt".to_string(),
                action: SyncAction::DeleteLeft,
                size: 4,
                is_dir: false,
            },
            SyncTask {
                relative_path: "delete_right.txt".to_string(),
                action: SyncAction::DeleteRight,
                size: 4,
                is_dir: false,
            },
            SyncTask {
                relative_path: "skipped.txt".to_string(),
                action: SyncAction::Skip,
                size: 0,
                is_dir: false,
            },
        ];
        // The first task intentionally refers to a missing source to confirm
        // execution errors are reported with the relative path.
        let cancel = AtomicBool::new(false);
        let mut sink = |_p: &JobProgress| {};
        let err =
            execute_sync_controlled(&left, &right, &tasks, false, &cancel, &mut sink).unwrap_err();
        assert!(err.to_string().contains("dir/new.txt"));

        // Remove the missing task and run the rest.
        let tasks = tasks.into_iter().skip(1).collect::<Vec<_>>();
        let mut updates = Vec::new();
        let report = {
            let mut sink = |p: &JobProgress| updates.push(p.clone());
            execute_sync_controlled(&left, &right, &tasks, false, &cancel, &mut sink).unwrap()
        };
        assert_eq!(report.copied_files, 2);
        assert_eq!(report.removed, 2);
        assert_eq!(report.skipped, 1);
        assert_eq!(
            fs::read_to_string(right.join("copy_lr.txt")).unwrap(),
            "left to right"
        );
        assert_eq!(
            fs::read_to_string(left.join("copy_rl.txt")).unwrap(),
            "right to left"
        );
        assert!(!left.join("delete_left.txt").exists());
        assert!(!right.join("delete_right.txt").exists());
        let copied_modified = fs::metadata(right.join("copy_lr.txt"))
            .unwrap()
            .modified()
            .unwrap();
        assert_eq!(
            copied_modified
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_secs(),
            1_700_000_123
        );
        assert!(updates.iter().any(|p| p.items_done == p.items_total));

        // Pre-cancelled: nothing happens.
        let cancel = AtomicBool::new(true);
        fs::write(left.join("cancel.txt"), "x").unwrap();
        let task = vec![
            SyncItem {
                relative_path: "cancel.txt".to_string(),
                left_path: Some(left.join("cancel.txt")),
                right_path: None,
                left_size: Some(1),
                right_size: None,
                left_modified: None,
                right_modified: None,
                status: SyncStatus::LeftOnly,
                is_dir: false,
            }
            .to_task(SyncAction::CopyLeftToRight),
        ];
        let mut sink = |_p: &JobProgress| {};
        let err =
            execute_sync_controlled(&left, &right, &task, false, &cancel, &mut sink).unwrap_err();
        assert!(err.is_cancelled());
        assert!(!right.join("cancel.txt").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn empty_folders_are_listed_created_and_deleted_only_while_empty() {
        let root = temp_dir("emptydirs");
        let left = root.join("left");
        let right = root.join("right");
        fs::create_dir_all(left.join("a/new")).unwrap();
        fs::create_dir_all(left.join("both")).unwrap();
        fs::create_dir_all(left.join("used")).unwrap();
        fs::create_dir_all(right.join("both")).unwrap();
        fs::create_dir_all(right.join("used")).unwrap();
        fs::create_dir_all(right.join("old")).unwrap();
        fs::write(right.join("used/file.txt"), "x").unwrap();
        let cancel = AtomicBool::new(false);
        let scan = |include_subdirs| {
            let options = SyncOptions {
                include_subdirs,
                compare_content: false,
            };
            scan_sync(&left, &right, options, &cancel, &mut |_| {}).unwrap()
        };
        let plan = scan(true);
        let listed: Vec<_> = plan
            .items
            .iter()
            .map(|i| (i.relative_path.as_str(), i.is_dir, i.status))
            .collect();
        assert_eq!(
            listed,
            [
                ("a/new", true, SyncStatus::LeftOnly),
                ("old", true, SyncStatus::RightOnly),
                ("used/file.txt", false, SyncStatus::RightOnly),
            ]
        );
        assert!(scan(false).items.is_empty());

        let tasks = [
            plan.items[0].to_task(SyncAction::CopyLeftToRight),
            plan.items[1].to_task(SyncAction::DeleteRight),
        ];
        // 掃描後資料夾又有新檔案：不可刪除，永久刪除與回收筒皆同。
        fs::write(right.join("old/late.txt"), "keep").unwrap();
        let mut recycle = |_: &Path| -> io::Result<()> { panic!("must not recycle") };
        assert!(
            execute_sync_with(
                &left,
                &right,
                &tasks,
                Some(&mut recycle),
                &cancel,
                &mut |_| {}
            )
            .is_err()
        );
        assert!(
            execute_sync_controlled(&left, &right, &tasks, false, &cancel, &mut |_| {}).is_err()
        );
        assert!(right.join("a/new").is_dir());
        assert!(right.join("old/late.txt").exists());

        fs::remove_file(right.join("old/late.txt")).unwrap();
        execute_sync_controlled(&left, &right, &tasks, false, &cancel, &mut |_| {}).unwrap();
        assert!(!right.join("old").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn recycling_never_falls_back_to_permanent_delete() {
        let root = temp_dir("trash");
        let left = root.join("left");
        let right = root.join("right");
        let trash = root.join("trash");
        for dir in [&left, &right, &trash] {
            fs::create_dir_all(dir).unwrap();
        }
        fs::write(left.join("a.txt"), "a").unwrap();
        let tasks = [SyncTask {
            relative_path: "a.txt".to_string(),
            action: SyncAction::DeleteLeft,
            size: 1,
            is_dir: false,
        }];
        let cancel = AtomicBool::new(false);
        let mut fail = |_: &Path| Err(io::Error::other("no trash"));
        assert!(
            execute_sync_with(&left, &right, &tasks, Some(&mut fail), &cancel, &mut |_| {})
                .is_err()
        );
        assert!(left.join("a.txt").exists());

        let mut recycle = |path: &Path| fs::rename(path, trash.join("a.txt"));
        let report = execute_sync_with(
            &left,
            &right,
            &tasks,
            Some(&mut recycle),
            &cancel,
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(report.removed, 1);
        assert!(!left.join("a.txt").exists());
        assert_eq!(fs::read_to_string(trash.join("a.txt")).unwrap(), "a");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn suggests_and_cycles_actions() {
        let mut item = SyncItem {
            relative_path: "a.txt".to_string(),
            left_path: None,
            right_path: None,
            left_size: None,
            right_size: None,
            left_modified: None,
            right_modified: None,
            status: SyncStatus::LeftOnly,
            is_dir: false,
        };
        assert_eq!(item.suggested_action(), SyncAction::CopyLeftToRight);
        assert_eq!(
            item.next_action(SyncAction::CopyLeftToRight),
            SyncAction::DeleteLeft
        );
        assert_eq!(item.next_action(SyncAction::DeleteLeft), SyncAction::Skip);
        item.status = SyncStatus::RightOnly;
        assert_eq!(item.suggested_action(), SyncAction::CopyRightToLeft);
        assert_eq!(
            item.next_action(SyncAction::CopyRightToLeft),
            SyncAction::DeleteRight
        );
        item.status = SyncStatus::Different;
        item.left_modified = Some(SystemTime::UNIX_EPOCH + Duration::from_secs(100));
        item.right_modified = Some(SystemTime::UNIX_EPOCH + Duration::from_secs(10));
        assert_eq!(item.suggested_action(), SyncAction::CopyLeftToRight);
        assert_eq!(
            item.next_action(SyncAction::CopyLeftToRight),
            SyncAction::CopyRightToLeft
        );
        item.left_modified = Some(SystemTime::UNIX_EPOCH + Duration::from_secs(100));
        item.right_modified = Some(SystemTime::UNIX_EPOCH + Duration::from_secs(100));
        assert_eq!(item.suggested_action(), SyncAction::Skip);
    }

    #[test]
    fn validates_roots() {
        let root = temp_dir("roots");
        let a = root.join("a");
        let b = root.join("b");
        let child = a.join("child");
        fs::create_dir_all(&child).unwrap();
        fs::create_dir_all(&b).unwrap();
        assert!(validate_sync_roots(&a, &b).is_ok());
        assert!(validate_sync_roots(&a, &a).is_err());
        assert!(validate_sync_roots(&a, &child).is_err());
        assert!(validate_sync_roots(&child, &a).is_err());
        let file = root.join("file.txt");
        fs::write(&file, "x").unwrap();
        assert!(validate_sync_roots(&file, &b).is_err());

        let cancel = AtomicBool::new(true);
        let mut sink = |_p: &SyncProgress| {};
        let plan = scan_sync(&a, &b, SyncOptions::default(), &cancel, &mut sink).unwrap();
        assert!(plan.cancelled);
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn scan_counts_skipped_links_and_unreadable_folders() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let root = temp_dir("skipped");
        let (left, right) = (root.join("left"), root.join("right"));
        fs::create_dir_all(left.join("sub")).unwrap();
        fs::create_dir_all(right.join("locked")).unwrap();
        symlink("missing", left.join("link")).unwrap();
        symlink("missing", left.join("sub/link")).unwrap();
        let locked = right.join("locked");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        // root 不受權限限制，仍讀得到資料夾。
        let unreadable = u64::from(fs::read_dir(&locked).is_err());
        let cancel = AtomicBool::new(false);
        let plan = scan_sync(&left, &right, SyncOptions::default(), &cancel, &mut |_| {}).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(plan.skipped_links, 2);
        assert_eq!(plan.unreadable_dirs, unreadable);
        let _ = fs::remove_dir_all(&root);
    }
}
