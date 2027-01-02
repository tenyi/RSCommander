//! 跨平台自我更新安裝邏輯（不依賴 GUI，方便完整單元測試）：
//!
//! - 偵測安裝型態（獨立可執行檔／資料夾、Unix 共用 `bin` 目錄、macOS `.app` bundle）
//! - 寫入權限與 macOS App Translocation 檢查
//! - `--updater` CLI 參數解析與組裝（只允許合法 SemVer tag，拒絕任意 URL）
//! - 跨行程純文字狀態檔（macOS / Linux 主程式即時顯示更新進度與完成提示）
//! - 安全解壓縮（`.zip`、`.tar.gz`/`.tgz`、macOS `.dmg`）與路徑穿越防護
//! - 原子替換與失敗回滾（Windows `.bak` 策略、Unix 同目錄暫存 + `rename`、macOS `.app` swap）
//! - 暫存更新器複本啟動與新版啟動後的安全清理

use std::ffi::OsString;
use std::fs::{self, File};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use flate2::read::GzDecoder;
use tar::{Archive as TarArchive, EntryType};
use zip::ZipArchive;

use crate::core::platform;

use super::is_valid_release_tag;

/// 暫存更新器目錄的檔名前綴（用於安全驗證清理目標）。
pub const UPDATER_TEMP_PREFIX: &str = "rscommander-updater-";

/// 暫存跨行程狀態檔的檔名前綴。
#[cfg(not(windows))]
const STATUS_FILE_PREFIX: &str = "rscommander-update-status-";

/// 獨立資料夾安裝時允許一併覆蓋的發行附屬檔案／資料夾名稱。
const COMPANION_FILES: &[&str] = &["LICENSE", "README.md", "README.en.md", "README.zh-CN.md"];
const COMPANION_DIRS: &[&str] = &["licenses"];

/// Windows 上替換原執行檔時的重試次數與間隔（防毒軟體或主程式收尾短暫鎖定）。
#[cfg(windows)]
const WINDOWS_REPLACE_RETRIES: usize = 12;
#[cfg(windows)]
const WINDOWS_REPLACE_DELAY: Duration = Duration::from_millis(250);

/// 目標安裝型態。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallTarget {
    /// 獨立執行檔（Windows portable 資料夾、Linux 獨立目錄或 `/usr/local/bin` 等）。
    Standalone {
        exe_path: PathBuf,
        /// 是否一併覆蓋同目錄中的 `LICENSE` / `licenses/` / `README*.md`。
        /// 安裝於共用 `bin` 目錄（如 `~/.local/bin`）時為 `false`。
        update_companion_docs: bool,
    },
    /// macOS `.app` Bundle（必須整包替換以保持 `Info.plist` 與簽章一致）。
    MacAppBundle {
        app_bundle: PathBuf,
        exe_path: PathBuf,
    },
}

impl InstallTarget {
    /// 回傳執行檔路徑。
    pub fn exe_path(&self) -> &Path {
        match self {
            Self::Standalone { exe_path, .. } | Self::MacAppBundle { exe_path, .. } => exe_path,
        }
    }

    /// 顯示給使用者的目標位置（`.app` 顯示 bundle 路徑，其餘顯示所在資料夾）。
    pub fn display_location(&self) -> PathBuf {
        match self {
            Self::MacAppBundle { app_bundle, .. } => app_bundle.clone(),
            Self::Standalone { exe_path, .. } => exe_path
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| exe_path.clone()),
        }
    }

    /// 需要寫入權限的父目錄。
    pub fn writable_probe_dir(&self) -> Option<&Path> {
        match self {
            Self::MacAppBundle { app_bundle, .. } => app_bundle.parent(),
            Self::Standalone { exe_path, .. } => exe_path.parent(),
        }
    }

    /// 是否位於 macOS Gatekeeper 的唯讀 App Translocation 路徑。
    pub fn is_app_translocated(&self) -> bool {
        let text = self.exe_path().to_string_lossy();
        text.contains("/AppTranslocation/") || text.contains("\\AppTranslocation\\")
    }
}

/// 偵測指定執行檔路徑所屬的安裝型態。
pub fn detect_install_target(exe_path: &Path) -> InstallTarget {
    let clean = strip_prefix_path(exe_path);
    if let Some(macos_dir) = clean.parent()
        && macos_dir
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("MacOS"))
        && let Some(contents_dir) = macos_dir.parent()
        && contents_dir
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("Contents"))
        && let Some(bundle_dir) = contents_dir.parent()
        && bundle_dir
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.to_ascii_lowercase().ends_with(".app"))
    {
        return InstallTarget::MacAppBundle {
            app_bundle: bundle_dir.to_path_buf(),
            exe_path: clean,
        };
    }

    let update_companion_docs = if let Some(parent) = clean.parent() {
        let is_bin_dir = parent
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("bin"));
        if is_bin_dir {
            // 若共用 bin 目錄原本沒有 LICENSE，不把說明文件撒進去。
            parent.join("LICENSE").is_file()
        } else {
            true
        }
    } else {
        false
    };

    InstallTarget::Standalone {
        exe_path: clean,
        update_companion_docs,
    }
}

/// 目標寫入權限檢查失敗的原因。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WriteCheckError {
    /// 位於 macOS Gatekeeper App Translocation 唯讀沙盒路徑。
    AppTranslocated,
    /// 目錄不可寫入（權限不足或唯讀檔案系統）。
    NotWritable(String),
}

/// 以實際建立並刪除暫存檔測試目標目錄是否可寫入。
pub fn check_target_writable(target: &InstallTarget) -> Result<(), WriteCheckError> {
    if target.is_app_translocated() {
        return Err(WriteCheckError::AppTranslocated);
    }
    let Some(dir) = target.writable_probe_dir() else {
        return Err(WriteCheckError::NotWritable(
            "Target has no parent directory".to_string(),
        ));
    };
    let probe = dir.join(format!(
        ".rscommander-write-probe-{}-{}",
        std::process::id(),
        unique_stamp()
    ));
    match File::create(&probe) {
        Ok(file) => {
            drop(file);
            let _ = fs::remove_file(&probe);
            Ok(())
        }
        Err(err) => Err(WriteCheckError::NotWritable(err.to_string())),
    }
}

/// 獨立更新器行程的命令列參數。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdaterArgs {
    /// 欲安裝的版本標籤（嚴格通過 SemVer 驗證）。
    pub tag: String,
    /// 原本的 RSCommander 執行檔路徑。
    pub target_exe: PathBuf,
    /// 若設定，安裝前會先等待該 PID 結束（關閉主程式後安裝模式使用）。
    pub wait_pid: Option<u32>,
    /// 背景更新模式下的舊主程式 PID；點「啟動 RSCommander」時用來判斷舊主程式是否仍在執行。
    pub main_pid: Option<u32>,
    /// 安裝完成後是否自動啟動新版並關閉更新器（關閉主程式後安裝模式使用）。
    pub relaunch: bool,
    /// Windows 上暫存更新器所在資料夾，重啟新版時交由新版清理。
    pub cleanup_dir: Option<PathBuf>,
    /// 跨行程狀態回報檔路徑（macOS / Linux 背景更新模式使用）。
    pub status_file: Option<PathBuf>,
}

impl UpdaterArgs {
    /// 轉換為傳給子行程的命令列參數（不含 `--updater` 旗標本身或含旗標皆可控制）。
    pub fn to_cli_args(&self) -> Vec<String> {
        let mut out = vec![
            "--updater".to_string(),
            "--tag".to_string(),
            self.tag.clone(),
            "--target".to_string(),
            self.target_exe.to_string_lossy().into_owned(),
        ];
        if let Some(pid) = self.wait_pid {
            out.push("--wait-pid".to_string());
            out.push(pid.to_string());
        }
        if let Some(pid) = self.main_pid {
            out.push("--main-pid".to_string());
            out.push(pid.to_string());
        }
        if self.relaunch {
            out.push("--relaunch".to_string());
        }
        if let Some(dir) = &self.cleanup_dir {
            out.push("--cleanup-dir".to_string());
            out.push(dir.to_string_lossy().into_owned());
        }
        if let Some(file) = &self.status_file {
            out.push("--status-file".to_string());
            out.push(file.to_string_lossy().into_owned());
        }
        out
    }
}

/// 解析 `--updater` 之後的命令列參數。
pub fn parse_updater_args<I: IntoIterator<Item = OsString>>(
    args: I,
) -> Result<UpdaterArgs, String> {
    let mut iter = args.into_iter();
    let mut tag: Option<String> = None;
    let mut target_exe: Option<PathBuf> = None;
    let mut wait_pid: Option<u32> = None;
    let mut main_pid: Option<u32> = None;
    let mut relaunch = false;
    let mut cleanup_dir: Option<PathBuf> = None;
    let mut status_file: Option<PathBuf> = None;

    while let Some(arg) = iter.next() {
        let key = arg.to_string_lossy();
        match key.as_ref() {
            "--tag" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "missing value for --tag".to_string())?;
                let val = val.to_string_lossy().into_owned();
                if !is_valid_release_tag(&val) {
                    return Err(format!("invalid release tag: {val}"));
                }
                tag = Some(val);
            }
            "--target" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "missing value for --target".to_string())?;
                target_exe = Some(PathBuf::from(val));
            }
            "--wait-pid" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "missing value for --wait-pid".to_string())?;
                let pid = val
                    .to_string_lossy()
                    .parse::<u32>()
                    .map_err(|_| "invalid --wait-pid value".to_string())?;
                wait_pid = Some(pid);
            }
            "--main-pid" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "missing value for --main-pid".to_string())?;
                let pid = val
                    .to_string_lossy()
                    .parse::<u32>()
                    .map_err(|_| "invalid --main-pid value".to_string())?;
                main_pid = Some(pid);
            }
            "--relaunch" => {
                relaunch = true;
            }
            "--cleanup-dir" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "missing value for --cleanup-dir".to_string())?;
                cleanup_dir = Some(PathBuf::from(val));
            }
            "--status-file" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "missing value for --status-file".to_string())?;
                status_file = Some(PathBuf::from(val));
            }
            other => return Err(format!("unknown updater argument: {other}")),
        }
    }

    let tag = tag.ok_or_else(|| "missing required --tag".to_string())?;
    let target_exe = target_exe.ok_or_else(|| "missing required --target".to_string())?;
    Ok(UpdaterArgs {
        tag,
        target_exe,
        wait_pid,
        main_pid,
        relaunch,
        cleanup_dir,
        status_file,
    })
}

/// 跨行程同步的更新階段。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdaterStage {
    Waiting,
    Fetching,
    Downloading,
    Verifying,
    Installing,
    Done,
    /// 背景更新完成後，使用者在更新器視窗點擊「啟動 RSCommander」，請求舊主程式接手重啟並關閉自己。
    RestartRequested,
    Cancelled,
    Failed,
}

impl UpdaterStage {
    fn as_str(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Fetching => "fetching",
            Self::Downloading => "downloading",
            Self::Verifying => "verifying",
            Self::Installing => "installing",
            Self::Done => "done",
            Self::RestartRequested => "restart_requested",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
        }
    }

    fn from_str(s: &str) -> Option<Self> {
        match s.trim() {
            "waiting" => Some(Self::Waiting),
            "fetching" => Some(Self::Fetching),
            "downloading" => Some(Self::Downloading),
            "verifying" => Some(Self::Verifying),
            "installing" => Some(Self::Installing),
            "done" => Some(Self::Done),
            "restart_requested" => Some(Self::RestartRequested),
            "cancelled" => Some(Self::Cancelled),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

/// 跨行程傳遞的更新器進度快照。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdaterStatus {
    pub stage: UpdaterStage,
    pub downloaded: u64,
    pub total: Option<u64>,
    pub message: String,
}

impl UpdaterStatus {
    pub fn new(stage: UpdaterStage) -> Self {
        Self {
            stage,
            downloaded: 0,
            total: None,
            message: String::new(),
        }
    }

    pub fn with_message(stage: UpdaterStage, message: impl Into<String>) -> Self {
        Self {
            stage,
            downloaded: 0,
            total: None,
            message: message.into(),
        }
    }

    pub fn fraction(&self) -> Option<f32> {
        let total = self.total.filter(|&t| t > 0)?;
        Some((self.downloaded as f64 / total as f64).clamp(0.0, 1.0) as f32)
    }
}

/// 以暫存檔加 `rename` 原子寫入狀態檔，避免主程式讀到不完整內容。
pub fn write_status_file(path: &Path, status: &UpdaterStatus) {
    let mut text = format!(
        "stage={}\ndownloaded={}\n",
        status.stage.as_str(),
        status.downloaded
    );
    if let Some(total) = status.total {
        text.push_str(&format!("total={total}\n"));
    }
    if !status.message.is_empty() {
        let single_line = status.message.replace(['\r', '\n'], " ");
        text.push_str(&format!("message={single_line}\n"));
    }
    let tmp = path.with_extension("tmp");
    if fs::write(&tmp, text.as_bytes()).is_ok() {
        #[cfg(windows)]
        let _ = fs::remove_file(path);
        if fs::rename(&tmp, path).is_err() {
            let _ = fs::write(path, text.as_bytes());
            let _ = fs::remove_file(&tmp);
        }
    }
}

/// 讀取並解析跨行程狀態檔。
pub fn read_status_file(path: &Path) -> Option<UpdaterStatus> {
    let content = fs::read_to_string(path).ok()?;
    let mut stage = None;
    let mut downloaded = 0u64;
    let mut total = None;
    let mut message = String::new();
    for line in content.lines() {
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        match k.trim() {
            "stage" => stage = UpdaterStage::from_str(v),
            "downloaded" => downloaded = v.trim().parse::<u64>().unwrap_or(0),
            "total" => total = v.trim().parse::<u64>().ok(),
            "message" => message = v.trim().to_string(),
            _ => {}
        }
    }
    Some(UpdaterStatus {
        stage: stage?,
        downloaded,
        total,
        message,
    })
}

/// 啟動獨立更新器後的結果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LaunchResult {
    /// Windows：獨立更新器已從暫存複本啟動，主程式應立即存檔並關閉自己。
    ShouldExitSelf,
    /// macOS / Linux：獨立更新器已啟動，主程式無需關閉並追蹤狀態檔。
    RunningInBackground { status_file: PathBuf },
}

/// 啟動獨立更新器行程。
///
/// - Windows：複製目前執行檔至 `%TEMP%\rscommander-updater-*`，啟動後回傳 `ShouldExitSelf`。
/// - macOS / Linux（預設 `update_in_background == false`）：與 Windows 相同，等待舊主程式結束、安裝後自動重啟新版，回傳 `ShouldExitSelf`。
/// - macOS / Linux（`update_in_background == true`）：背景安裝並維持舊主程式開啟，透過暫存狀態檔同步進度與重啟訊號。
pub fn launch_updater(
    tag: &str,
    target: &InstallTarget,
    #[cfg_attr(not(windows), allow(unused_variables))] elevate: bool,
    #[cfg_attr(windows, allow(unused_variables))] update_in_background: bool,
) -> Result<LaunchResult, String> {
    if !is_valid_release_tag(tag) {
        return Err(format!("Invalid release tag: {tag}"));
    }
    let current_exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let current_exe = strip_prefix_path(&current_exe);

    #[cfg(windows)]
    {
        let temp_dir = std::env::temp_dir().join(format!(
            "{UPDATER_TEMP_PREFIX}{}-{}",
            std::process::id(),
            unique_stamp()
        ));
        fs::create_dir_all(&temp_dir).map_err(|e| e.to_string())?;
        let updater_exe = temp_dir.join("rscommander-updater.exe");
        fs::copy(&current_exe, &updater_exe).map_err(|e| {
            let _ = fs::remove_dir_all(&temp_dir);
            e.to_string()
        })?;

        let updater_args = UpdaterArgs {
            tag: tag.to_string(),
            target_exe: target.exe_path().to_path_buf(),
            wait_pid: Some(std::process::id()),
            main_pid: None,
            relaunch: true,
            cleanup_dir: Some(temp_dir.clone()),
            status_file: None,
        };
        let cli_args = updater_args.to_cli_args();

        let spawn_result = if elevate {
            platform::shell_execute_elevated(&updater_exe, &cli_args, &temp_dir)
        } else {
            let mut cmd = Command::new(&updater_exe);
            cmd.args(&cli_args).current_dir(&temp_dir);
            platform::spawn_detached(&mut cmd)
        };
        if let Err(err) = spawn_result {
            let _ = fs::remove_dir_all(&temp_dir);
            return Err(err.to_string());
        }
        Ok(LaunchResult::ShouldExitSelf)
    }

    #[cfg(not(windows))]
    {
        if !update_in_background {
            let updater_args = UpdaterArgs {
                tag: tag.to_string(),
                target_exe: target.exe_path().to_path_buf(),
                wait_pid: Some(std::process::id()),
                main_pid: None,
                relaunch: true,
                cleanup_dir: None,
                status_file: None,
            };
            let mut cmd = Command::new(&current_exe);
            cmd.args(updater_args.to_cli_args());
            platform::spawn_detached(&mut cmd).map_err(|e| e.to_string())?;
            return Ok(LaunchResult::ShouldExitSelf);
        }

        let status_file = std::env::temp_dir().join(format!(
            "{STATUS_FILE_PREFIX}{}-{}.txt",
            std::process::id(),
            unique_stamp()
        ));
        write_status_file(&status_file, &UpdaterStatus::new(UpdaterStage::Fetching));

        let updater_args = UpdaterArgs {
            tag: tag.to_string(),
            target_exe: target.exe_path().to_path_buf(),
            wait_pid: None,
            main_pid: Some(std::process::id()),
            relaunch: false,
            cleanup_dir: None,
            status_file: Some(status_file.clone()),
        };
        let mut cmd = Command::new(&current_exe);
        cmd.args(updater_args.to_cli_args());
        if let Err(err) = platform::spawn_detached(&mut cmd) {
            let _ = fs::remove_file(&status_file);
            return Err(err.to_string());
        }
        Ok(LaunchResult::RunningInBackground { status_file })
    }
}

/// 啟動新版 RSCommander（macOS `.app` 以 `open -n` 啟動，其餘直接啟動執行檔）。
pub fn relaunch_app(target: &InstallTarget, cleanup_dir: Option<&Path>) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    if let InstallTarget::MacAppBundle { app_bundle, .. } = target {
        let mut cmd = Command::new("open");
        cmd.arg("-n").arg(app_bundle);
        if let Some(dir) = cleanup_dir {
            cmd.arg("--args").arg("--cleanup-updater").arg(dir);
        }
        return platform::spawn_detached(&mut cmd).map_err(|e| e.to_string());
    }

    let mut cmd = Command::new(target.exe_path());
    if let Some(dir) = cleanup_dir {
        cmd.arg("--cleanup-updater").arg(dir);
    }
    platform::spawn_detached(&mut cmd).map_err(|e| e.to_string())
}

/// 檢查路徑是否位於系統暫存目錄下且為本程式建立的 updater 暫存資料夾。
pub fn is_safe_updater_cleanup_dir(dir: &Path) -> bool {
    let temp_root = strip_prefix_path(&std::env::temp_dir());
    let candidate = strip_prefix_path(dir);
    let Some(name) = candidate.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if !name.starts_with(UPDATER_TEMP_PREFIX) || name.contains("..") {
        return false;
    }
    let Some(parent) = candidate.parent() else {
        return false;
    };
    // 拒絕相對路徑或額外 `..` 元件。
    if candidate
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return false;
    }
    paths_equal_normalized(parent, &temp_root)
}

/// 在背景安全清除舊的暫存 updater 目錄與殘留 `.bak` 備份檔。
pub fn spawn_post_update_cleanup(cleanup_dir: Option<PathBuf>) {
    let current_exe = std::env::current_exe().ok().map(|p| strip_prefix_path(&p));
    std::thread::spawn(move || {
        if let Some(dir) = cleanup_dir
            && is_safe_updater_cleanup_dir(&dir)
        {
            for _ in 0..20 {
                if !dir.exists() {
                    break;
                }
                if fs::remove_dir_all(&dir).is_ok() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(250));
            }
        }
        if let Some(exe) = current_exe {
            cleanup_stale_bak_files(&exe);
        }
    });
}

/// 清除同目錄中先前更新因檔案暫時鎖定而延遲刪除的 `.old.<pid>.bak` 備份檔。
pub fn cleanup_stale_bak_files(exe_path: &Path) {
    let Some(parent) = exe_path.parent() else {
        return;
    };
    let Some(stem) = exe_path.file_name().and_then(|n| n.to_str()) else {
        return;
    };
    let prefix = format!("{stem}.old.");
    let Ok(entries) = fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.starts_with(&prefix) && name_str.ends_with(".bak") {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// 驗證封存檔內單一相對路徑不包含絕對路徑、磁碟前綴或 `..` 穿越。
fn sanitize_archive_rel_path(raw: &Path) -> Result<PathBuf, String> {
    let mut clean = PathBuf::new();
    for comp in raw.components() {
        match comp {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!(
                    "Unsafe path in update archive: {}",
                    raw.to_string_lossy()
                ));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err("Empty path in update archive".to_string());
    }
    Ok(clean)
}

/// 安全解壓縮更新封存檔至 `staging_dir`（支援 `.zip`、`.tar.gz`/`.tgz`、macOS `.dmg`）。
pub fn extract_archive_safely(archive_path: &Path, staging_dir: &Path) -> Result<(), String> {
    let lower = archive_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    fs::create_dir_all(staging_dir).map_err(|e| e.to_string())?;

    if lower.ends_with(".zip") {
        extract_zip_safely(archive_path, staging_dir)
    } else if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        extract_tar_gz_safely(archive_path, staging_dir)
    } else if lower.ends_with(".dmg") {
        extract_dmg_safely(archive_path, staging_dir)
    } else {
        Err(format!("Unsupported update archive format: {lower}"))
    }
}

fn extract_zip_safely(archive_path: &Path, staging_dir: &Path) -> Result<(), String> {
    let file = File::open(archive_path).map_err(|e| e.to_string())?;
    let mut archive = ZipArchive::new(file).map_err(|e| e.to_string())?;
    for idx in 0..archive.len() {
        let mut entry = archive.by_index(idx).map_err(|e| e.to_string())?;
        let raw_name = entry.name().map_err(|e| e.to_string())?.into_owned();
        if raw_name.ends_with('/') && raw_name.trim_matches('/').is_empty() {
            continue;
        }
        let rel = sanitize_archive_rel_path(Path::new(&raw_name))?;
        let dest = staging_dir.join(&rel);
        if entry.is_dir() {
            fs::create_dir_all(&dest).map_err(|e| e.to_string())?;
        } else {
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let mut out = File::create(&dest).map_err(|e| e.to_string())?;
            io::copy(&mut entry, &mut out).map_err(|e| e.to_string())?;
            #[cfg(unix)]
            if let Some(mode) = entry.unix_mode() {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&dest, fs::Permissions::from_mode(mode & 0o777));
            }
        }
    }
    Ok(())
}

fn extract_tar_gz_safely(archive_path: &Path, staging_dir: &Path) -> Result<(), String> {
    let file = File::open(archive_path).map_err(|e| e.to_string())?;
    let decoder = GzDecoder::new(file);
    let mut archive = TarArchive::new(decoder);
    let entries = archive.entries().map_err(|e| e.to_string())?;
    for entry_res in entries {
        let mut entry = entry_res.map_err(|e| e.to_string())?;
        let entry_type = entry.header().entry_type();
        let raw_path = entry.path().map_err(|e| e.to_string())?.into_owned();
        if raw_path == Path::new(".") || raw_path.as_os_str().is_empty() {
            continue;
        }
        let rel = sanitize_archive_rel_path(&raw_path)?;
        let dest = staging_dir.join(&rel);
        match entry_type {
            EntryType::Directory => {
                fs::create_dir_all(&dest).map_err(|e| e.to_string())?;
            }
            EntryType::Regular | EntryType::Continuous => {
                if let Some(parent) = dest.parent() {
                    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                let mut out = File::create(&dest).map_err(|e| e.to_string())?;
                io::copy(&mut entry, &mut out).map_err(|e| e.to_string())?;
                #[cfg(unix)]
                if let Ok(mode) = entry.header().mode() {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = fs::set_permissions(&dest, fs::Permissions::from_mode(mode & 0o777));
                }
            }
            EntryType::Symlink => {
                let link_target = entry
                    .link_name()
                    .map_err(|e| e.to_string())?
                    .ok_or_else(|| "Symlink missing target in archive".to_string())?
                    .into_owned();
                if !is_safe_relative_symlink(&rel, &link_target) {
                    return Err(format!(
                        "Unsafe symlink in update archive: {} -> {}",
                        rel.to_string_lossy(),
                        link_target.to_string_lossy()
                    ));
                }
                #[cfg(unix)]
                {
                    if let Some(parent) = dest.parent() {
                        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                    }
                    let _ = fs::remove_file(&dest);
                    std::os::unix::fs::symlink(&link_target, &dest).map_err(|e| e.to_string())?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// 確認相對 symlink 解析後不會跳出封存根目錄。
fn is_safe_relative_symlink(entry_rel: &Path, link_target: &Path) -> bool {
    if link_target.is_absolute() {
        return false;
    }
    let mut depth: isize = entry_rel
        .parent()
        .map(|p| p.components().count() as isize)
        .unwrap_or(0);
    for comp in link_target.components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(_) => depth += 1,
            Component::ParentDir => {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
            }
            Component::RootDir | Component::Prefix(_) => return false,
        }
    }
    true
}

#[cfg(target_os = "macos")]
fn extract_dmg_safely(archive_path: &Path, staging_dir: &Path) -> Result<(), String> {
    struct DmgMountGuard(PathBuf);
    impl Drop for DmgMountGuard {
        fn drop(&mut self) {
            let _ = Command::new("hdiutil")
                .args(["detach", "-force"])
                .arg(&self.0)
                .status();
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    let mount_point = staging_dir.join(format!(".dmg_mount_{}", unique_stamp()));
    fs::create_dir_all(&mount_point).map_err(|e| e.to_string())?;
    let output = Command::new("hdiutil")
        .args(["attach", "-nobrowse", "-readonly", "-mountpoint"])
        .arg(&mount_point)
        .arg(archive_path)
        .output()
        .map_err(|e| format!("Failed to invoke hdiutil: {e}"))?;
    if !output.status.success() {
        let _ = fs::remove_dir_all(&mount_point);
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("Failed to mount DMG: {}", stderr.trim()));
    }
    let _guard = DmgMountGuard(mount_point.clone());

    let app_src = find_app_bundle_in_dir(&mount_point)
        .ok_or_else(|| "No .app bundle found inside DMG".to_string())?;
    let app_name = app_src
        .file_name()
        .ok_or_else(|| "Invalid .app bundle name".to_string())?;
    let app_dst = staging_dir.join(app_name);
    let ditto_out = Command::new("ditto")
        .arg(&app_src)
        .arg(&app_dst)
        .output()
        .map_err(|e| format!("Failed to copy .app with ditto: {e}"))?;
    if !ditto_out.status.success() {
        let stderr = String::from_utf8_lossy(&ditto_out.stderr);
        return Err(format!(
            "Failed to extract .app from DMG: {}",
            stderr.trim()
        ));
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn extract_dmg_safely(_archive_path: &Path, _staging_dir: &Path) -> Result<(), String> {
    Err("DMG extraction is only supported on macOS".to_string())
}

/// 將解壓後的暫存內容原子安裝至目標位置（失敗時自動回滾）。
pub fn install_from_staging(staging_dir: &Path, target: &InstallTarget) -> Result<(), String> {
    match target {
        InstallTarget::MacAppBundle { app_bundle, .. } => {
            install_mac_app_bundle(staging_dir, app_bundle)
        }
        InstallTarget::Standalone {
            exe_path,
            update_companion_docs,
        } => install_standalone(staging_dir, exe_path, *update_companion_docs),
    }
}

/// 在解壓目錄（含單一頂層子目錄）中尋找 `.app` bundle。
fn find_app_bundle_in_dir(root: &Path) -> Option<PathBuf> {
    let entries: Vec<PathBuf> = fs::read_dir(root)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .collect();
    // 優先匹配 RSCommander.app
    if let Some(exact) = entries.iter().find(|p| {
        p.is_dir()
            && p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case("RSCommander.app"))
    }) {
        return Some(exact.clone());
    }
    // 其次任何 *.app
    if let Some(any_app) = entries.iter().find(|p| {
        p.is_dir()
            && p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.to_ascii_lowercase().ends_with(".app"))
    }) {
        return Some(any_app.clone());
    }
    // 若外層包了一層單一資料夾，往內找一層。
    let visible_dirs: Vec<&PathBuf> = entries
        .iter()
        .filter(|p| {
            p.is_dir()
                && !p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with('.'))
        })
        .collect();
    if visible_dirs.len() == 1 {
        return find_app_bundle_in_dir(visible_dirs[0]);
    }
    None
}

/// 整包原子置換 macOS `.app` bundle，失敗時自動還原舊版。
fn install_mac_app_bundle(staging_dir: &Path, target_bundle: &Path) -> Result<(), String> {
    let new_bundle = find_app_bundle_in_dir(staging_dir)
        .ok_or_else(|| "Update archive does not contain RSCommander.app".to_string())?;
    let expected_bin = new_bundle
        .join("Contents")
        .join("MacOS")
        .join("rscommander");
    let expected_plist = new_bundle.join("Contents").join("Info.plist");
    if !expected_bin.is_file() || !expected_plist.is_file() {
        return Err(
            "Extracted .app bundle is missing Contents/MacOS/rscommander or Info.plist".to_string(),
        );
    }

    let parent = target_bundle
        .parent()
        .ok_or_else(|| "Target .app bundle has no parent directory".to_string())?;
    let stamp = unique_stamp();
    let pid = std::process::id();
    let staged_sibling = parent.join(format!(".RSCommander.app.new.{pid}.{stamp}"));
    let backup_sibling = parent.join(format!(".RSCommander.app.old.{pid}.{stamp}"));

    // 若與目標同磁碟區則直接 rename，跨磁碟區則遞迴複製（macOS 用 ditto 保留權限與 symlink）。
    if fs::rename(&new_bundle, &staged_sibling).is_err() {
        copy_dir_recursive(&new_bundle, &staged_sibling).map_err(|e| {
            let _ = fs::remove_dir_all(&staged_sibling);
            format!("Failed to stage new .app bundle: {e}")
        })?;
    }

    let had_existing = target_bundle.exists();
    if had_existing && let Err(err) = fs::rename(target_bundle, &backup_sibling) {
        let _ = fs::remove_dir_all(&staged_sibling);
        return Err(format!("Failed to back up existing .app bundle: {err}"));
    }

    if let Err(err) = fs::rename(&staged_sibling, target_bundle) {
        let _ = fs::remove_dir_all(&staged_sibling);
        if had_existing {
            let _ = fs::rename(&backup_sibling, target_bundle);
        }
        return Err(format!("Failed to replace .app bundle: {err}"));
    }

    if had_existing {
        let _ = fs::remove_dir_all(&backup_sibling);
    }
    Ok(())
}

/// 在解壓目錄（含單一外層資料夾）中找出發行內容根目錄與新執行檔。
fn find_standalone_payload(
    staging_dir: &Path,
    target_exe: &Path,
) -> Result<(PathBuf, PathBuf), String> {
    let target_name = target_exe
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("rscommander");
    let expected_names: Vec<&str> = if target_name.to_ascii_lowercase().ends_with(".exe") {
        vec![target_name, "rscommander.exe", "RSCommander.exe"]
    } else {
        vec![target_name, "rscommander", "RSCommander"]
    };

    if let Some(found) = find_exe_in_dir(staging_dir, &expected_names) {
        return Ok((staging_dir.to_path_buf(), found));
    }

    // 若壓縮檔有一層頂層資料夾，往內找一層。
    let visible_dirs: Vec<PathBuf> = fs::read_dir(staging_dir)
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_dir()
                && !p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with('.'))
        })
        .collect();
    if visible_dirs.len() == 1
        && let Some(found) = find_exe_in_dir(&visible_dirs[0], &expected_names)
    {
        return Ok((visible_dirs[0].clone(), found));
    }

    Err(format!(
        "Update archive does not contain executable ({target_name})"
    ))
}

fn find_exe_in_dir(dir: &Path, candidates: &[&str]) -> Option<PathBuf> {
    let entries: Vec<PathBuf> = fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .collect();
    for want in candidates {
        if let Some(path) = entries.iter().find(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case(want))
        }) {
            return Some(path.clone());
        }
    }
    None
}

fn install_standalone(
    staging_dir: &Path,
    target_exe: &Path,
    update_companion_docs: bool,
) -> Result<(), String> {
    let (payload_root, new_exe_src) = find_standalone_payload(staging_dir, target_exe)?;
    let dest_dir = target_exe
        .parent()
        .ok_or_else(|| "Target executable has no parent directory".to_string())?;
    let exe_name = target_exe
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| "Invalid target executable name".to_string())?;

    let stamp = unique_stamp();
    let pid = std::process::id();
    let temp_new = dest_dir.join(format!(".{exe_name}.new.{pid}.{stamp}"));
    fs::copy(&new_exe_src, &temp_new)
        .map_err(|e| format!("Failed to stage new executable: {e}"))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let existing_mode = fs::metadata(target_exe)
            .map(|m| m.permissions().mode() & 0o777)
            .unwrap_or(0o755);
        let _ = fs::set_permissions(&temp_new, fs::Permissions::from_mode(existing_mode | 0o755));
        if let Err(err) = fs::rename(&temp_new, target_exe) {
            let _ = fs::remove_file(&temp_new);
            return Err(format!("Failed to replace executable: {err}"));
        }
    }

    #[cfg(windows)]
    {
        let backup_path = dest_dir.join(format!("{exe_name}.old.{pid}.bak"));
        let had_existing = target_exe.exists();
        if had_existing {
            let mut renamed = false;
            let mut last_err = None;
            for _ in 0..WINDOWS_REPLACE_RETRIES {
                if backup_path.exists() {
                    let _ = fs::remove_file(&backup_path);
                }
                match fs::rename(target_exe, &backup_path) {
                    Ok(()) => {
                        renamed = true;
                        break;
                    }
                    Err(err) => {
                        last_err = Some(err);
                        std::thread::sleep(WINDOWS_REPLACE_DELAY);
                    }
                }
            }
            if !renamed {
                let _ = fs::remove_file(&temp_new);
                let detail = last_err
                    .map(|e| e.to_string())
                    .unwrap_or_else(|| "file is locked".to_string());
                return Err(format!(
                    "Cannot replace running executable ({detail}). Close all RSCommander windows and retry."
                ));
            }
        }

        if let Err(err) = fs::rename(&temp_new, target_exe) {
            let _ = fs::remove_file(&temp_new);
            if had_existing {
                let _ = fs::rename(&backup_path, target_exe);
            }
            return Err(format!("Failed to install new executable: {err}"));
        }

        if had_existing {
            // 若仍有編輯器子行程鎖住舊檔，移除會暫時失敗，交由新版啟動時順手清理。
            let _ = fs::remove_file(&backup_path);
        }
    }

    if update_companion_docs {
        update_companion_files(&payload_root, dest_dir);
    }
    Ok(())
}

/// 僅更新套件附帶的已知授權與說明檔，絕不刪除使用者設定檔或其他檔案。
fn update_companion_files(payload_root: &Path, dest_dir: &Path) {
    for name in COMPANION_FILES {
        let src = payload_root.join(name);
        if src.is_file() {
            let dst = dest_dir.join(name);
            let _ = fs::copy(&src, &dst);
        }
    }
    for dir_name in COMPANION_DIRS {
        let src = payload_root.join(dir_name);
        if src.is_dir() {
            let dst = dest_dir.join(dir_name);
            let _ = copy_dir_recursive(&src, &dst);
        }
    }
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        let status = Command::new("ditto").arg(src).arg(dst).status()?;
        if status.success() {
            return Ok(());
        }
    }

    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            copy_dir_recursive(&src_path, &dst_path)?;
        } else if file_type.is_symlink() {
            #[cfg(unix)]
            {
                let link_target = fs::read_link(&src_path)?;
                let _ = fs::remove_file(&dst_path);
                std::os::unix::fs::symlink(link_target, &dst_path)?;
            }
            #[cfg(not(unix))]
            {
                fs::copy(&src_path, &dst_path)?;
            }
        } else {
            fs::copy(&src_path, &dst_path)?;
        }
    }
    Ok(())
}

fn strip_prefix_path(path: &Path) -> PathBuf {
    PathBuf::from(platform::strip_extended_prefix(&path.to_string_lossy()))
}

fn paths_equal_normalized(a: &Path, b: &Path) -> bool {
    let a = platform::strip_extended_prefix(&a.to_string_lossy());
    let b = platform::strip_extended_prefix(&b.to_string_lossy());
    #[cfg(windows)]
    {
        a.trim_end_matches(['\\', '/'])
            .eq_ignore_ascii_case(b.trim_end_matches(['\\', '/']))
    }
    #[cfg(not(windows))]
    {
        a.trim_end_matches('/') == b.trim_end_matches('/')
    }
}

fn unique_stamp() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    fn test_temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rscommander_install_test_{name}_{}_{}",
            std::process::id(),
            unique_stamp()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn detect_install_target_identifies_mac_bundle_bin_and_standalone() {
        let mac = Path::new("/Applications/RSCommander.app/Contents/MacOS/rscommander");
        assert_eq!(
            detect_install_target(mac),
            InstallTarget::MacAppBundle {
                app_bundle: PathBuf::from("/Applications/RSCommander.app"),
                exe_path: PathBuf::from(mac),
            }
        );

        let bin = Path::new("/usr/local/bin/rscommander");
        assert_eq!(
            detect_install_target(bin),
            InstallTarget::Standalone {
                exe_path: PathBuf::from(bin),
                update_companion_docs: false,
            }
        );

        let portable = Path::new("D:\\Apps\\RSCommander\\RSCommander.exe");
        assert_eq!(
            detect_install_target(portable),
            InstallTarget::Standalone {
                exe_path: PathBuf::from(portable),
                update_companion_docs: true,
            }
        );
    }

    #[test]
    fn app_translocation_detected_and_rejected_by_write_check() {
        let target = InstallTarget::MacAppBundle {
            app_bundle: PathBuf::from(
                "/private/var/folders/xx/AppTranslocation/1234/d/RSCommander.app",
            ),
            exe_path: PathBuf::from(
                "/private/var/folders/xx/AppTranslocation/1234/d/RSCommander.app/Contents/MacOS/rscommander",
            ),
        };
        assert!(target.is_app_translocated());
        assert_eq!(
            check_target_writable(&target),
            Err(WriteCheckError::AppTranslocated)
        );
    }

    #[test]
    fn updater_args_roundtrip_and_reject_bad_tag() {
        let args = UpdaterArgs {
            tag: "v0.18.0".to_string(),
            target_exe: PathBuf::from("C:\\Tools\\RSCommander.exe"),
            wait_pid: Some(4242),
            main_pid: Some(8484),
            relaunch: true,
            cleanup_dir: Some(PathBuf::from("C:\\Temp\\rscommander-updater-1")),
            status_file: None,
        };
        let cli = args.to_cli_args();
        assert_eq!(cli[0], "--updater");
        let parsed = parse_updater_args(cli.into_iter().skip(1).map(OsString::from)).unwrap();
        assert_eq!(parsed, args);

        let bad = parse_updater_args(
            ["--tag", "https://evil.test/v1.0.0", "--target", "/tmp/a"]
                .into_iter()
                .map(OsString::from),
        );
        assert!(bad.is_err());
    }

    #[test]
    fn status_file_roundtrip_preserves_fields() {
        let dir = test_temp_dir("status");
        let path = dir.join("status.txt");
        let status = UpdaterStatus {
            stage: UpdaterStage::Downloading,
            downloaded: 4096,
            total: Some(8192),
            message: "rscommander.zip".to_string(),
        };
        write_status_file(&path, &status);
        let read_back = read_status_file(&path).unwrap();
        assert_eq!(read_back, status);
        assert_eq!(read_back.fraction(), Some(0.5));

        let restart_req = UpdaterStatus::new(UpdaterStage::RestartRequested);
        write_status_file(&path, &restart_req);
        assert_eq!(read_status_file(&path).unwrap(), restart_req);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cleanup_dir_safety_check_allows_only_temp_prefixed_dirs() {
        let ok = std::env::temp_dir().join("rscommander-updater-12345");
        assert!(is_safe_updater_cleanup_dir(&ok));

        let wrong_prefix = std::env::temp_dir().join("not-rscommander-12345");
        assert!(!is_safe_updater_cleanup_dir(&wrong_prefix));

        let traversal = std::env::temp_dir()
            .join("rscommander-updater-12345")
            .join("..");
        assert!(!is_safe_updater_cleanup_dir(&traversal));

        let outside = PathBuf::from("C:\\Windows\\System32\\rscommander-updater-1");
        assert!(!is_safe_updater_cleanup_dir(&outside));
    }

    #[test]
    fn extract_zip_and_install_standalone_preserves_user_config_and_name() {
        let root = test_temp_dir("zip_install");
        let install_dir = root.join("app");
        let staging_dir = root.join("staging");
        fs::create_dir_all(&install_dir).unwrap();

        // 模擬使用者原本的安裝目錄（檔名為大寫 RSCommander.exe 且有自己的 ini 設定）。
        let target_exe = install_dir.join("RSCommander.exe");
        fs::write(&target_exe, b"old-binary").unwrap();
        let user_ini = install_dir.join("rscommander.ini");
        fs::write(&user_ini, b"language = zh_tw\n").unwrap();

        // 建立模擬的 release zip。
        let zip_path = root.join("rscommander-v0.18.0-windows-x86_64.zip");
        {
            let file = File::create(&zip_path).unwrap();
            let mut zw = zip::ZipWriter::new(file);
            let opts = SimpleFileOptions::default();
            zw.start_file("rscommander.exe", opts).unwrap();
            zw.write_all(b"new-binary-v0.18.0").unwrap();
            zw.start_file("LICENSE", opts).unwrap();
            zw.write_all(b"MIT License").unwrap();
            zw.start_file("licenses/unrar-rs.txt", opts).unwrap();
            zw.write_all(b"unrar license").unwrap();
            zw.finish().unwrap();
        }

        extract_archive_safely(&zip_path, &staging_dir).unwrap();
        let target = InstallTarget::Standalone {
            exe_path: target_exe.clone(),
            update_companion_docs: true,
        };
        install_from_staging(&staging_dir, &target).unwrap();

        assert_eq!(fs::read(&target_exe).unwrap(), b"new-binary-v0.18.0");
        assert_eq!(fs::read(&user_ini).unwrap(), b"language = zh_tw\n");
        assert_eq!(
            fs::read_to_string(install_dir.join("LICENSE")).unwrap(),
            "MIT License"
        );
        assert_eq!(
            fs::read_to_string(install_dir.join("licenses").join("unrar-rs.txt")).unwrap(),
            "unrar license"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn extract_zip_rejects_path_traversal() {
        let root = test_temp_dir("zip_slip");
        let zip_path = root.join("evil.zip");
        {
            let file = File::create(&zip_path).unwrap();
            let mut zw = zip::ZipWriter::new(file);
            let opts = SimpleFileOptions::default();
            zw.start_file("../escape.txt", opts).unwrap();
            zw.write_all(b"nope").unwrap();
            zw.finish().unwrap();
        }
        let staging = root.join("staging");
        let err = extract_archive_safely(&zip_path, &staging).unwrap_err();
        assert!(err.contains("Unsafe path"), "{err}");
        assert!(!root.join("escape.txt").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn extract_tar_gz_and_install_mac_app_bundle_swaps_atomically() {
        let root = test_temp_dir("tar_mac_bundle");
        let apps_dir = root.join("Applications");
        let old_bundle = apps_dir.join("RSCommander.app");
        fs::create_dir_all(old_bundle.join("Contents/MacOS")).unwrap();
        fs::write(old_bundle.join("Contents/MacOS/rscommander"), b"old-mac").unwrap();
        fs::write(old_bundle.join("Contents/Info.plist"), b"0.17.4").unwrap();

        let tar_gz_path = root.join("rscommander-v0.18.0-macos-arm64.tar.gz");
        {
            let file = File::create(&tar_gz_path).unwrap();
            let gz = GzEncoder::new(file, Compression::default());
            let mut builder = tar::Builder::new(gz);

            let mut bin_hdr = tar::Header::new_gnu();
            let bin_bytes = b"new-mac-v0.18.0";
            bin_hdr.set_size(bin_bytes.len() as u64);
            bin_hdr.set_mode(0o755);
            bin_hdr.set_cksum();
            builder
                .append_data(
                    &mut bin_hdr,
                    "RSCommander.app/Contents/MacOS/rscommander",
                    &bin_bytes[..],
                )
                .unwrap();

            let mut plist_hdr = tar::Header::new_gnu();
            let plist_bytes = b"0.18.0";
            plist_hdr.set_size(plist_bytes.len() as u64);
            plist_hdr.set_mode(0o644);
            plist_hdr.set_cksum();
            builder
                .append_data(
                    &mut plist_hdr,
                    "RSCommander.app/Contents/Info.plist",
                    &plist_bytes[..],
                )
                .unwrap();

            builder.finish().unwrap();
        }

        let staging = root.join("staging");
        extract_archive_safely(&tar_gz_path, &staging).unwrap();
        let target = detect_install_target(&old_bundle.join("Contents/MacOS/rscommander"));
        assert!(matches!(target, InstallTarget::MacAppBundle { .. }));

        install_from_staging(&staging, &target).unwrap();
        assert_eq!(
            fs::read(old_bundle.join("Contents/MacOS/rscommander")).unwrap(),
            b"new-mac-v0.18.0"
        );
        assert_eq!(
            fs::read(old_bundle.join("Contents/Info.plist")).unwrap(),
            b"0.18.0"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn relative_symlink_safety_validation() {
        assert!(is_safe_relative_symlink(
            Path::new("RSCommander.app/Contents/Frameworks/Foo/Current"),
            Path::new("Versions/A")
        ));
        assert!(is_safe_relative_symlink(
            Path::new("a/b/link"),
            Path::new("../file")
        ));
        assert!(!is_safe_relative_symlink(
            Path::new("a/link"),
            Path::new("../../etc/passwd")
        ));
        assert!(!is_safe_relative_symlink(
            Path::new("a/link"),
            Path::new("/etc/passwd")
        ));
    }
}
