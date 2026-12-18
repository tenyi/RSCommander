//! Built-in ZIP archive support (browse, extract, pack) implemented with the
//! pure-Rust `zip` crate (stored + deflate). Encrypted archives and formats
//! other than ZIP are not handled here.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

use zip::read::ZipArchive;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use super::entry::{EntryKind, FILE_ATTRIBUTE_DIRECTORY, FileEntry};
use super::listing::{ListOptions, extension_of, sort_entries};
use super::ops::{ConflictPolicy, JobProgress, OpError, OpReport, ProgressFn, scan_paths};
use super::platform::{is_same_or_inside, local_datetime_to_system_time, same_path};
use super::wildcard::matches_mask;

const COPY_BUFFER_BYTES: usize = 64 * 1024;

fn zip_err(err: zip::result::ZipError) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, err.to_string())
}

/// True when `path` should be treated as a ZIP archive (`.zip` extension or
/// ZIP local-file magic). Only regular files are considered.
pub fn is_zip_file(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    if path
        .extension()
        .map(|ext| ext.to_string_lossy().eq_ignore_ascii_case("zip"))
        .unwrap_or(false)
    {
        return true;
    }
    let mut magic = [0u8; 4];
    File::open(path)
        .and_then(|mut f| f.read_exact(&mut magic))
        .map(|_| &magic == b"PK\x03\x04")
        .unwrap_or(false)
}

/// Normalise an internal directory prefix: "" or "sub/dir/" (forward slashes,
/// trailing slash).
pub fn normalize_inner_dir(inner: &str) -> String {
    let cleaned = inner.replace('\\', "/");
    let trimmed = cleaned.trim_matches('/');
    if trimmed.is_empty() {
        String::new()
    } else {
        format!("{trimmed}/")
    }
}

/// Convert a zip entry name into a safe relative path, rejecting absolute
/// paths, drive letters, `..` and ADS-like names (zip-slip protection).
pub fn safe_relative_path(name: &str) -> Option<PathBuf> {
    let normalized = name.replace('\\', "/");
    if normalized.starts_with('/') {
        return None;
    }
    let mut out = PathBuf::new();
    for part in normalized.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." || part.contains(':') {
            return None;
        }
        out.push(part);
    }
    if out.as_os_str().is_empty() {
        None
    } else {
        Some(out)
    }
}

fn normalized_archive_name(name: &str) -> String {
    let slash = name.replace('\\', "/");
    match safe_relative_path(&slash) {
        Some(path) => path
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/"),
        None => String::new(),
    }
}

fn entry_modified(zf: &zip::read::ZipFile<'_, File>) -> Option<SystemTime> {
    let dt = zf.last_modified()?;
    local_datetime_to_system_time(
        dt.year(),
        dt.month() as u16,
        dt.day() as u16,
        dt.hour() as u16,
        dt.minute() as u16,
        dt.second() as u16,
    )
}

fn virtual_path(zip_path: &Path, inner_full_no_slash: &str) -> PathBuf {
    let mut path = zip_path.to_path_buf();
    for part in inner_full_no_slash.split('/') {
        if !part.is_empty() {
            path.push(part);
        }
    }
    path
}

/// Compute the inner archive path (forward slashes, no trailing slash) for a
/// virtual `FileEntry.path` produced by `list_archive_directory`.
pub fn inner_path_from_entry(zip_path: &Path, entry_path: &Path) -> Option<String> {
    let rel = entry_path.strip_prefix(zip_path).ok()?;
    let parts: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    Some(parts.join("/"))
}

/// List the immediate children of `inner_dir` inside the archive.
///
/// The returned list starts with a synthetic `..` entry and is sorted with
/// default name sorting (callers usually re-sort with their own options).
pub fn list_archive_directory(zip_path: &Path, inner_dir: &str) -> io::Result<Vec<FileEntry>> {
    let inner = normalize_inner_dir(inner_dir);
    let file = File::open(zip_path)?;
    let mut archive = ZipArchive::new(file).map_err(zip_err)?;

    let mut dirs: BTreeMap<String, FileEntry> = BTreeMap::new();
    let mut files: BTreeMap<String, FileEntry> = BTreeMap::new();

    for idx in 0..archive.len() {
        let zf = match archive.by_index(idx) {
            Ok(zf) => zf,
            Err(_) => continue,
        };
        let raw_name = zf.name().to_string();
        let is_dir = zf.is_dir() || raw_name.ends_with('/') || raw_name.ends_with('\\');
        let full_name = normalized_archive_name(&raw_name);
        if full_name.is_empty() || !full_name.starts_with(&inner) {
            continue;
        }
        let remainder = &full_name[inner.len()..];
        if remainder.is_empty() {
            continue;
        }
        let mut parts = remainder.split('/');
        let first = match parts.next() {
            Some(first) if !first.is_empty() => first,
            _ => continue,
        };
        let has_more = parts.next().is_some();
        let key = first.to_lowercase();
        if has_more || is_dir {
            let full = format!("{inner}{first}");
            dirs.entry(key).or_insert_with(|| FileEntry {
                name: first.to_string(),
                path: virtual_path(zip_path, &full),
                kind: EntryKind::Directory,
                size: 0,
                modified: entry_modified(&zf),
                attributes: FILE_ATTRIBUTE_DIRECTORY,
                extension: String::new(),
            });
        } else {
            let full = format!("{inner}{first}");
            files.entry(key).or_insert_with(|| FileEntry {
                name: first.to_string(),
                path: virtual_path(zip_path, &full),
                kind: EntryKind::File,
                size: zf.size(),
                modified: entry_modified(&zf),
                attributes: 0,
                extension: extension_of(first),
            });
        }
    }

    let parent_path = if inner.is_empty() {
        zip_path.to_path_buf()
    } else {
        let trimmed = inner.trim_end_matches('/');
        match trimmed.rfind('/') {
            Some(pos) => virtual_path(zip_path, &trimmed[..pos]),
            None => zip_path.to_path_buf(),
        }
    };
    let mut entries = Vec::new();
    entries.push(FileEntry {
        name: "..".to_string(),
        path: parent_path,
        kind: EntryKind::Parent,
        size: 0,
        modified: None,
        attributes: FILE_ATTRIBUTE_DIRECTORY,
        extension: String::new(),
    });
    entries.extend(dirs.into_values());
    entries.extend(files.into_values());
    let options = ListOptions::default();
    sort_entries(&mut entries, &options);
    Ok(entries)
}

/// Re-apply filter and sorting to an archive listing (parent row stays first).
pub fn post_process_archive_entries(entries: &mut Vec<FileEntry>, options: &ListOptions) {
    entries.retain(|entry| {
        if entry.is_parent() || entry.is_dir() {
            return true;
        }
        if entry.is_hidden() && !options.show_hidden {
            return false;
        }
        matches_mask(&options.filter, &entry.name)
    });
    sort_entries(entries, options);
}

#[derive(Clone, Debug)]
pub struct ArchiveEntryData {
    pub bytes: Vec<u8>,
    pub size: u64,
    pub truncated: bool,
}

/// Read one entry (by normalized inner name without trailing slash). Reads at
/// most `max_bytes` (plus one byte to detect truncation) when a limit is given.
pub fn read_archive_entry(
    zip_path: &Path,
    name: &str,
    max_bytes: Option<u64>,
) -> io::Result<ArchiveEntryData> {
    let target = normalized_archive_name(name);
    let file = File::open(zip_path)?;
    let mut archive = ZipArchive::new(file).map_err(zip_err)?;
    for idx in 0..archive.len() {
        let mut zf = archive.by_index(idx).map_err(zip_err)?;
        if normalized_archive_name(zf.name()) != target {
            continue;
        }
        let size = zf.size();
        let limit = max_bytes.unwrap_or(u64::MAX - 1);
        let mut bytes = Vec::new();
        // Read one byte past the limit: the header size may be forged, so
        // truncation is judged by the data actually present.
        let mut remaining = limit.saturating_add(1);
        let mut buffer = vec![0u8; COPY_BUFFER_BYTES];
        while remaining > 0 {
            let want = remaining.min(buffer.len() as u64) as usize;
            let read = zf.read(&mut buffer[..want])?;
            if read == 0 {
                break;
            }
            bytes.extend_from_slice(&buffer[..read]);
            remaining -= read as u64;
        }
        let truncated = bytes.len() as u64 > limit;
        if truncated {
            bytes.truncate(limit as usize);
        }
        return Ok(ArchiveEntryData {
            bytes,
            size,
            truncated,
        });
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        tr!("Entry not found in archive: {}", name),
    ))
}

fn selection_matches(selections: &[String], entry_inner: &str, is_dir: bool) -> bool {
    let name_key = if is_dir {
        format!("{entry_inner}/")
    } else {
        entry_inner.to_string()
    };
    selections.iter().any(|sel| {
        let sel = sel.replace('\\', "/");
        if sel.ends_with('/') {
            name_key == sel || name_key.starts_with(sel.as_str())
        } else {
            name_key == sel
        }
    })
}

#[derive(Clone, Debug)]
pub struct ArchiveMatch {
    pub inner: String,
    pub is_dir: bool,
    pub size: u64,
}

/// Expand a selection list (full inner names, directories with trailing `/`)
/// against the archive's actual entries.
pub fn expand_archive_selection(
    zip_path: &Path,
    selections: &[String],
) -> io::Result<Vec<ArchiveMatch>> {
    let file = File::open(zip_path)?;
    let mut archive = ZipArchive::new(file).map_err(zip_err)?;
    let mut matches = Vec::new();
    let mut seen: BTreeMap<String, ()> = BTreeMap::new();
    for idx in 0..archive.len() {
        let zf = match archive.by_index(idx) {
            Ok(zf) => zf,
            Err(_) => continue,
        };
        let inner = normalized_archive_name(zf.name());
        if inner.is_empty() {
            continue;
        }
        let is_dir = zf.is_dir() || zf.name().ends_with('/') || zf.name().ends_with('\\');
        if !selection_matches(selections, &inner, is_dir) {
            continue;
        }
        if seen.insert(inner.clone(), ()).is_some() {
            continue;
        }
        matches.push(ArchiveMatch {
            inner,
            is_dir,
            size: if is_dir { 0 } else { zf.size() },
        });
    }
    Ok(matches)
}

/// Destination paths that already exist and would be overwritten when
/// extracting the selected entries into `dest_dir`.
pub fn collect_archive_conflicts(
    zip_path: &Path,
    selections: &[String],
    dest_dir: &Path,
) -> io::Result<Vec<PathBuf>> {
    let matches = expand_archive_selection(zip_path, selections)?;
    let mut conflicts = Vec::new();
    let mut seen = BTreeMap::new();
    for item in matches {
        let Some(rel) = safe_relative_path(&item.inner) else {
            continue;
        };
        let dest = dest_dir.join(&rel);
        let Ok(meta) = fs::symlink_metadata(&dest) else {
            continue;
        };
        let counts = if item.is_dir { !meta.is_dir() } else { true };
        if counts {
            let key = dest.to_string_lossy().to_lowercase();
            if seen.insert(key, ()).is_none() {
                conflicts.push(dest);
            }
        }
    }
    Ok(conflicts)
}

/// Totals for the selected archive entries (used for info / dialog).
pub fn archive_selection_stats(zip_path: &Path, selections: &[String]) -> io::Result<(u64, u64)> {
    let matches = expand_archive_selection(zip_path, selections)?;
    let mut entries = 0u64;
    let mut bytes = 0u64;
    for item in matches {
        entries += 1;
        bytes = bytes.saturating_add(item.size);
    }
    Ok((entries, bytes))
}

fn emit(progress: &mut dyn FnMut(&JobProgress), state: &JobProgress, current: &str) {
    let mut snap = state.clone();
    snap.current = current.to_string();
    progress(&snap);
}

/// Extract selected archive entries to `dest_dir` with progress and
/// cancellation. Unsafe entry names (zip-slip) are skipped.
pub fn extract_archive_selection_controlled(
    zip_path: &Path,
    selections: &[String],
    dest_dir: &Path,
    policy: ConflictPolicy,
    cancel: &AtomicBool,
    progress: ProgressFn,
) -> Result<OpReport, OpError> {
    let dest_meta = fs::metadata(dest_dir).map_err(|_| {
        io::Error::new(
            io::ErrorKind::NotFound,
            tr!("Target folder not found: {}", dest_dir.display()),
        )
    })?;
    if !dest_meta.is_dir() {
        return Err(OpError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr!("The target is not a folder."),
        )));
    }
    let matches = expand_archive_selection(zip_path, selections).map_err(OpError::Io)?;
    let mut total_entries = 0u64;
    let mut total_bytes = 0u64;
    for item in &matches {
        total_entries += 1;
        total_bytes = total_bytes.saturating_add(item.size);
    }
    let mut state = JobProgress {
        phase: tr!("Extracting").to_string(),
        current: String::new(),
        items_done: 0,
        items_total: total_entries,
        bytes_done: 0,
        bytes_total: total_bytes,
    };
    emit(progress, &state, tr!("Preparing..."));

    let file = File::open(zip_path).map_err(OpError::Io)?;
    let mut archive = ZipArchive::new(file).map_err(|e| OpError::Io(zip_err(e)))?;
    let mut report = OpReport::default();
    // Collection of selected entry metadata keyed by normalized name so we
    // can iterate by index and stream each selected file.
    let selected_names: std::collections::HashSet<String> =
        matches.iter().map(|m| m.inner.clone()).collect();
    // Resolve the target once so links inside it can be detected below.
    let dest_dir = &fs::canonicalize(dest_dir).map_err(OpError::Io)?;

    for idx in 0..archive.len() {
        if cancel.load(Ordering::Relaxed) {
            return Err(OpError::Cancelled(report));
        }
        let (inner, is_dir, size) = {
            let Ok(zf) = archive.by_index(idx) else {
                continue;
            };
            let inner = normalized_archive_name(zf.name());
            if inner.is_empty() {
                continue;
            }
            let is_dir = zf.is_dir() || zf.name().ends_with('/') || zf.name().ends_with('\\');
            let included = selected_names.contains(&inner);
            if !included {
                continue;
            }
            (inner, is_dir, zf.size())
        };
        let Some(rel) = safe_relative_path(&inner) else {
            continue;
        };
        let dest = dest_dir.join(&rel);
        let display_name = rel.to_string_lossy().into_owned();
        ensure_no_symlink_ancestor(dest_dir, &rel).map_err(OpError::Io)?;

        if is_dir {
            if let Ok(meta) = fs::symlink_metadata(&dest)
                && !meta.is_dir()
            {
                if policy.should_overwrite(&dest) {
                    super::ops::remove_path(&dest).map_err(OpError::Io)?;
                } else {
                    report.skipped += 1;
                    state.items_done += 1;
                    emit(progress, &state, &display_name);
                    continue;
                }
            }
            fs::create_dir_all(&dest).map_err(OpError::Io)?;
            state.items_done += 1;
            emit(progress, &state, &display_name);
            continue;
        }

        if fs::symlink_metadata(&dest).is_ok() {
            if policy.should_overwrite(&dest) {
                super::ops::remove_path(&dest).map_err(OpError::Io)?;
            } else {
                report.skipped += 1;
                state.items_done += 1;
                state.bytes_done += size;
                emit(progress, &state, &display_name);
                continue;
            }
        }
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(OpError::Io)?;
        }
        let mut zf = archive.by_index(idx).map_err(|e| OpError::Io(zip_err(e)))?;
        #[cfg(unix)]
        let mode = zf.unix_mode();
        let mut out = File::create(&dest).map_err(OpError::Io)?;
        let mut buffer = vec![0u8; COPY_BUFFER_BYTES];
        let mut written = 0u64;
        let result = loop {
            if cancel.load(Ordering::Relaxed) {
                break Err(OpError::Cancelled(report.clone()));
            }
            let read = match zf.read(&mut buffer) {
                Ok(read) => read,
                Err(err) => break Err(OpError::Io(err)),
            };
            if read == 0 {
                break Ok(());
            }
            written = written.saturating_add(read as u64);
            // Zip-bomb guard: never write more than the entry declares.
            if written > size {
                break Err(OpError::Io(io::Error::new(
                    io::ErrorKind::InvalidData,
                    tr!("Archive entry is larger than declared: {}", display_name),
                )));
            }
            if let Err(err) = out.write_all(&buffer[..read]) {
                break Err(OpError::Io(err));
            }
            state.bytes_done += read as u64;
            emit(progress, &state, &display_name);
        };
        drop(out);
        if let Err(err) = result {
            let _ = fs::remove_file(&dest);
            return Err(err);
        }
        #[cfg(unix)]
        if let Some(mode) = mode {
            use std::os::unix::fs::PermissionsExt;
            // Keep the execute bits; never create world-writable files.
            let _ = fs::set_permissions(&dest, fs::Permissions::from_mode(mode & 0o755));
        }
        report.copied_files += 1;
        report.copied_bytes += size;
        state.items_done += 1;
        emit(progress, &state, &display_name);
    }
    emit(progress, &state, "");
    Ok(report)
}

/// Refuse to extract through a symlink that already exists below `base`
/// (it could point outside the target folder).
fn ensure_no_symlink_ancestor(base: &Path, rel: &Path) -> io::Result<()> {
    let mut current = base.to_path_buf();
    for part in rel.parent().into_iter().flat_map(|p| p.components()) {
        current.push(part);
        match fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    tr!("Refusing to extract through a link: {}", current.display()),
                ));
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    Ok(())
}

/// Synchronous convenience wrapper for extraction.
pub fn extract_archive_selection(
    zip_path: &Path,
    selections: &[String],
    dest_dir: &Path,
    policy: ConflictPolicy,
) -> io::Result<OpReport> {
    let cancel = AtomicBool::new(false);
    let mut noop: Box<dyn FnMut(&JobProgress)> = Box::new(|_| {});
    extract_archive_selection_controlled(
        zip_path, selections, dest_dir, policy, &cancel, &mut *noop,
    )
    .map_err(OpError::into_io)
}

#[derive(Clone, Debug)]
struct PackItem {
    path: PathBuf,
    zip_name: String,
    is_dir: bool,
    is_symlink: bool,
    size: u64,
}

fn collect_pack_items(path: &Path, zip_name: &str, out: &mut Vec<PackItem>) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        // Store links as links (do not recurse through them).
        out.push(PackItem {
            path: path.to_path_buf(),
            zip_name: zip_name.to_string(),
            is_dir: false,
            is_symlink: true,
            size: meta.len(),
        });
        return Ok(());
    }
    if meta.is_dir() {
        let dir_name = format!("{zip_name}/");
        out.push(PackItem {
            path: path.to_path_buf(),
            zip_name: dir_name,
            is_dir: true,
            is_symlink: false,
            size: 0,
        });
        let mut children: Vec<fs::DirEntry> = Vec::new();
        for item in fs::read_dir(path)? {
            children.push(item?);
        }
        children.sort_by_key(|entry| entry.file_name().to_string_lossy().to_lowercase());
        for child in children {
            let name = child.file_name().to_string_lossy().into_owned();
            if name.is_empty() {
                continue;
            }
            let child_zip = format!("{zip_name}/{name}");
            collect_pack_items(&child.path(), &child_zip, out)?;
        }
    } else {
        out.push(PackItem {
            path: path.to_path_buf(),
            zip_name: zip_name.to_string(),
            is_dir: false,
            is_symlink: false,
            size: meta.len(),
        });
    }
    Ok(())
}

/// Create a ZIP archive at `zip_path` from `sources` (files and/or folders).
/// Existing target files are overwritten. `compress` chooses Deflate vs Store.
pub fn create_zip_controlled(
    zip_path: &Path,
    sources: &[PathBuf],
    compress: bool,
    cancel: &AtomicBool,
    progress: ProgressFn,
) -> Result<OpReport, OpError> {
    if sources.is_empty() {
        return Err(OpError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr!("No files or folders selected to pack."),
        )));
    }
    let Some(parent) = zip_path.parent() else {
        return Err(OpError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr!("The archive path has no parent folder."),
        )));
    };
    if !parent.is_dir() {
        return Err(OpError::Io(io::Error::new(
            io::ErrorKind::NotFound,
            tr!("Target folder not found: {}", parent.display()),
        )));
    }
    for source in sources {
        if !source.exists() {
            return Err(OpError::Io(io::Error::new(
                io::ErrorKind::NotFound,
                tr!("Source not found: {}", source.display()),
            )));
        }
        if same_path(source, zip_path) {
            return Err(OpError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                tr!("The archive cannot be one of the packed files."),
            )));
        }
        if source.is_dir() && is_same_or_inside(source, zip_path) {
            return Err(OpError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                tr!("Cannot create an archive inside a folder being packed."),
            )));
        }
    }

    let totals = scan_paths(sources);
    let mut state = JobProgress {
        phase: tr!("Compressing").to_string(),
        current: String::new(),
        items_done: 0,
        items_total: totals.entries,
        bytes_done: 0,
        bytes_total: totals.bytes,
    };
    emit(progress, &state, tr!("Preparing..."));

    let mut items: Vec<PackItem> = Vec::new();
    for source in sources {
        let Some(name) = source.file_name() else {
            continue;
        };
        let name = name.to_string_lossy().into_owned();
        collect_pack_items(source, &name, &mut items).map_err(OpError::Io)?;
    }

    // Write to a temporary sibling and replace the target only on success:
    // a failure or cancel never destroys an existing archive of that name.
    let file_name = zip_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let temp_path = zip_path.with_file_name(format!(
        ".{}.rscommander-{}.tmp",
        file_name,
        std::process::id()
    ));
    let mut report = OpReport::default();
    let result = write_zip_items(
        &temp_path,
        &items,
        compress,
        cancel,
        progress,
        &mut state,
        &mut report,
    )
    .and_then(|()| fs::rename(&temp_path, zip_path).map_err(OpError::Io));
    if let Err(err) = result {
        let _ = fs::remove_file(&temp_path);
        return Err(match err {
            OpError::Cancelled(_) => OpError::Cancelled(report),
            other => other,
        });
    }
    emit(progress, &state, "");
    Ok(report)
}

fn write_zip_items(
    zip_path: &Path,
    items: &[PackItem],
    compress: bool,
    cancel: &AtomicBool,
    progress: ProgressFn,
    state: &mut JobProgress,
    report: &mut OpReport,
) -> Result<(), OpError> {
    let out_file = File::create(zip_path).map_err(OpError::Io)?;
    let mut writer = ZipWriter::new(out_file);

    let make_options = |is_dir: bool| {
        let method = if is_dir || !compress {
            CompressionMethod::Stored
        } else {
            CompressionMethod::Deflated
        };
        SimpleFileOptions::default()
            .compression_method(method)
            .unix_permissions(if is_dir { 0o755 } else { 0o644 })
    };

    for item in items {
        if cancel.load(Ordering::Relaxed) {
            return Err(OpError::Cancelled(report.clone()));
        }
        let display = item.zip_name.trim_end_matches('/').to_string();
        if item.is_dir {
            writer
                .add_directory(item.zip_name.as_str(), make_options(true))
                .map_err(|e| OpError::Io(zip_err(e)))?;
            state.items_done += 1;
            emit(progress, state, &display);
            continue;
        }
        if item.is_symlink {
            // Store the link itself instead of following it.
            let target = fs::read_link(&item.path).map_err(OpError::Io)?;
            writer
                .add_symlink(
                    item.zip_name.as_str(),
                    target.to_string_lossy().as_ref(),
                    make_options(false),
                )
                .map_err(|e| OpError::Io(zip_err(e)))?;
            report.copied_files += 1;
            state.items_done += 1;
            state.bytes_done += item.size;
            emit(progress, state, &display);
            continue;
        }
        let options = make_options(false).large_file(item.size >= 0xFFFF_FFFF);
        writer
            .start_file(item.zip_name.as_str(), options)
            .map_err(|e| OpError::Io(zip_err(e)))?;
        let mut src = File::open(&item.path).map_err(OpError::Io)?;
        let mut buffer = vec![0u8; COPY_BUFFER_BYTES];
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(OpError::Cancelled(report.clone()));
            }
            let read = src.read(&mut buffer).map_err(OpError::Io)?;
            if read == 0 {
                break;
            }
            writer.write_all(&buffer[..read]).map_err(OpError::Io)?;
            state.bytes_done += read as u64;
            emit(progress, state, &display);
        }
        report.copied_files += 1;
        report.copied_bytes += item.size;
        state.items_done += 1;
        emit(progress, state, &display);
    }
    writer.finish().map_err(|e| OpError::Io(zip_err(e)))?;
    Ok(())
}

/// Synchronous convenience wrapper for packing.
pub fn create_zip(zip_path: &Path, sources: &[PathBuf], compress: bool) -> io::Result<OpReport> {
    let cancel = AtomicBool::new(false);
    let mut noop: Box<dyn FnMut(&JobProgress)> = Box::new(|_| {});
    create_zip_controlled(zip_path, sources, compress, &cancel, &mut *noop)
        .map_err(OpError::into_io)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rscommander_archive_{}_{}_{}",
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
    fn cancelled_pack_keeps_existing_archive() {
        let root = temp_dir("keepzip");
        let src = root.join("a.txt");
        fs::write(&src, "a").unwrap();
        let zip_path = root.join("out.zip");
        fs::write(&zip_path, "old archive").unwrap();
        let cancel = AtomicBool::new(true);
        let mut noop = |_: &JobProgress| {};
        assert!(create_zip_controlled(&zip_path, &[src], true, &cancel, &mut noop).is_err());
        assert_eq!(fs::read_to_string(&zip_path).unwrap(), "old archive");
        assert_eq!(fs::read_dir(&root).unwrap().count(), 2);
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn extraction_refuses_existing_links_in_target() {
        let root = temp_dir("ziplink");
        let staging = root.join("staging");
        fs::create_dir_all(staging.join("sub")).unwrap();
        fs::write(staging.join("sub").join("f.txt"), "payload").unwrap();
        let zip_path = root.join("x.zip");
        create_zip(&zip_path, &[staging.join("sub")], true).unwrap();
        let target = root.join("target");
        let outside = root.join("outside");
        fs::create_dir_all(&target).unwrap();
        fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, target.join("sub")).unwrap();
        let result = extract_archive_selection(
            &zip_path,
            &["sub/f.txt".to_string()],
            &target,
            ConflictPolicy::Overwrite,
        );
        assert!(result.is_err());
        assert!(!outside.join("f.txt").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn packs_and_lists_zip_contents() {
        let root = temp_dir("pack");
        let src = root.join("folder");
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::write(src.join("a.txt"), b"hello").unwrap();
        fs::write(src.join("sub").join("b.bin"), vec![5u8; 4096]).unwrap();
        let zip_path = root.join("out.zip");

        // Empty dir entries and files are both recorded.
        let report = create_zip(&zip_path, std::slice::from_ref(&src), true).unwrap();
        assert_eq!(report.copied_files, 2);
        assert!(is_zip_file(&zip_path));

        let root_listing = list_archive_directory(&zip_path, "").unwrap();
        let names: Vec<&str> = root_listing.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["..", "folder"]);
        assert!(root_listing[1].is_dir());

        let folder_listing = list_archive_directory(&zip_path, "folder/").unwrap();
        let names: Vec<&str> = folder_listing.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["..", "sub", "a.txt"]);
        assert_eq!(folder_listing[2].size, 5);
        assert!(folder_listing[2].modified.is_some());

        let data = read_archive_entry(&zip_path, "folder/a.txt", None).unwrap();
        assert_eq!(data.bytes, b"hello");
        assert_eq!(data.size, 5);
        assert!(!data.truncated);

        // Read with a tiny limit reports truncation.
        let data = read_archive_entry(&zip_path, "folder/sub/b.bin", Some(100)).unwrap();
        assert_eq!(data.bytes.len(), 100);
        assert!(data.truncated);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn stored_and_deflated_round_trip() {
        let root = temp_dir("stored");
        let src = root.join("data.txt");
        let content = "repeat repeat repeat repeat\n".repeat(200);
        fs::write(&src, &content).unwrap();
        for (name, compress) in [("stored.zip", false), ("deflate.zip", true)] {
            let zip_path = root.join(name);
            create_zip(&zip_path, std::slice::from_ref(&src), compress).unwrap();
            let out = root.join(format!("out_{name}"));
            fs::create_dir_all(&out).unwrap();
            let report = extract_archive_selection(
                &zip_path,
                &["data.txt".to_string()],
                &out,
                ConflictPolicy::Overwrite,
            )
            .unwrap();
            assert_eq!(report.copied_files, 1);
            assert_eq!(fs::read_to_string(out.join("data.txt")).unwrap(), content);
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn extracts_directory_selection_and_handles_conflicts() {
        let root = temp_dir("extract");
        let src = root.join("dir");
        fs::create_dir_all(src.join("nested")).unwrap();
        fs::write(src.join("one.txt"), b"one").unwrap();
        fs::write(src.join("nested").join("two.txt"), b"two").unwrap();
        let zip_path = root.join("a.zip");
        create_zip(&zip_path, std::slice::from_ref(&src), false).unwrap();

        let dest = root.join("dest");
        fs::create_dir_all(&dest).unwrap();
        fs::create_dir_all(dest.join("dir")).unwrap();
        fs::write(dest.join("dir").join("one.txt"), b"old").unwrap();

        let conflicts = collect_archive_conflicts(&zip_path, &["dir/".to_string()], &dest).unwrap();
        assert_eq!(conflicts.len(), 1);
        assert!(conflicts[0].ends_with("one.txt"));

        let report = extract_archive_selection(
            &zip_path,
            &["dir/".to_string()],
            &dest,
            ConflictPolicy::Skip,
        )
        .unwrap();
        assert_eq!(report.skipped, 1);
        assert_eq!(
            fs::read_to_string(dest.join("dir").join("one.txt")).unwrap(),
            "old"
        );
        assert_eq!(
            fs::read_to_string(dest.join("dir").join("nested").join("two.txt")).unwrap(),
            "two"
        );

        // Overwrite existing file.
        let report = extract_archive_selection(
            &zip_path,
            &["dir/one.txt".to_string()],
            &dest,
            ConflictPolicy::Overwrite,
        )
        .unwrap();
        assert_eq!(report.copied_files, 1);
        assert_eq!(
            fs::read_to_string(dest.join("dir").join("one.txt")).unwrap(),
            "one"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cancel_removes_partial_archive_and_progress_is_reported() {
        let root = temp_dir("cancel");
        let src = root.join("big.bin");
        fs::write(&src, vec![9u8; 200_000]).unwrap();
        let zip_path = root.join("big.zip");
        let cancel = AtomicBool::new(true);
        let mut sink = |_p: &JobProgress| {};
        let err = create_zip_controlled(
            &zip_path,
            std::slice::from_ref(&src),
            true,
            &cancel,
            &mut sink,
        )
        .unwrap_err();
        assert!(err.is_cancelled());
        assert!(!zip_path.exists());

        let cancel = AtomicBool::new(false);
        let mut updates: Vec<JobProgress> = Vec::new();
        let mut sink = |p: &JobProgress| updates.push(p.clone());
        create_zip_controlled(
            &zip_path,
            std::slice::from_ref(&src),
            true,
            &cancel,
            &mut sink,
        )
        .unwrap();
        assert!(updates.iter().any(|p| p.bytes_total == 200_000));
        assert!(updates.last().unwrap().items_done >= 1);

        // Cancel during extraction leaves no partial destination file.
        let dest = root.join("dest");
        fs::create_dir_all(&dest).unwrap();
        let cancel = AtomicBool::new(true);
        let mut sink = |_p: &JobProgress| {};
        let err = extract_archive_selection_controlled(
            &zip_path,
            &["big.bin".to_string()],
            &dest,
            ConflictPolicy::Overwrite,
            &cancel,
            &mut sink,
        )
        .unwrap_err();
        assert!(err.is_cancelled());
        assert!(!dest.join("big.bin").exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_unsafe_entry_names_and_packing_inside_source() {
        assert!(safe_relative_path("../evil.txt").is_none());
        assert!(safe_relative_path("/absolute.txt").is_none());
        assert!(safe_relative_path("C:/drive.txt").is_none());
        assert!(safe_relative_path("sub/file.txt").is_some());

        let root = temp_dir("unsafe");
        let src = root.join("folder");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("a.txt"), b"a").unwrap();
        let inside = src.join("out.zip");
        assert!(create_zip(&inside, std::slice::from_ref(&src), true).is_err());
        let _ = fs::remove_dir_all(&root);
    }
}
