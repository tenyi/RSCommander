//! 線上檢查更新、獨立更新器行程與 App 內下載驗證：
//!
//! 1. 透過 GitHub `/releases/latest` 的 302 轉址偵測最新版本（不消耗 REST API 配額，
//!    也不需要額外 JSON 依賴）。
//! 2. 使用者點擊「立即更新」時，啟動獨立的更新器視窗行程（`--updater`）：
//!    - Windows：複製自身至暫存目錄、啟動獨立更新器後關閉主程式，由更新器下載、
//!      驗證 SHA-256、解壓縮覆蓋原執行檔並重新啟動新版。
//!    - macOS / Linux：主程式維持開啟，由獨立更新器下載、驗證並原子替換（macOS `.app`
//!      整包置換，Linux／裸執行檔原子 `rename`），完成後於更新器視窗與主程式橫幅同步
//!      提示重新啟動。
//! 3. 當目標目錄無寫入權限（或作為退路）時，仍支援「僅下載」至下載資料夾並於面板定位。

pub mod install;
pub mod ui;

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use eframe::egui;
use sha2::{Digest, Sha256};

use self::install::{UpdaterStage, UpdaterStatus, read_status_file};

/// GitHub 最新發行頁面（同時作為版本檢查端點與瀏覽器開啟網址）。
pub const RELEASES_URL: &str = "https://github.com/tenyi/RSCommander/releases/latest";

/// GitHub 發行資產下載基底網址。
const RELEASES_DOWNLOAD_BASE: &str = "https://github.com/tenyi/RSCommander/releases/download";

/// 發行資產的 SHA-256 校驗清單檔名。
pub const SHA256SUMS_FILENAME: &str = "SHA256SUMS.txt";

/// 自動檢查更新的最小間隔（24 小時）。
pub const CHECK_INTERVAL_SECS: u64 = 86_400;

/// 啟動後延遲多久才發起自動檢查，避免與啟動時的目錄掃描競爭資源。
pub const STARTUP_DELAY: Duration = Duration::from_secs(4);

/// 版本檢查與清單讀取的單次逾時上限。
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

/// 下載檔案時的連線逾時上限。
const DOWNLOAD_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// 下載檔案時的單次讀取逾時上限。
const DOWNLOAD_RECV_TIMEOUT: Duration = Duration::from_secs(60);

/// 串流下載緩衝區大小（64 KiB）。
const DOWNLOAD_CHUNK_SIZE: usize = 64 * 1024;

/// 主程式輪詢外部更新器狀態檔的間隔。
const EXTERNAL_STATUS_POLL_INTERVAL: Duration = Duration::from_millis(250);

/// 精簡語意化版本（`major.minor.patch` + 是否為預發行版）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SemVer {
    major: u64,
    minor: u64,
    patch: u64,
    prerelease: bool,
}

impl SemVer {
    /// 解析 `v0.14.0`、`0.14.0-rc.1`、`0.14.0+build` 等格式。
    fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        let no_prefix = trimmed
            .strip_prefix('v')
            .or_else(|| trimmed.strip_prefix('V'))
            .unwrap_or(trimmed);
        let no_build = no_prefix.split('+').next().unwrap_or(no_prefix);
        let (core, prerelease) = match no_build.split_once('-') {
            Some((c, pre)) if !pre.is_empty() => (c, true),
            Some(_) => return Err(format!("invalid version: {raw}")),
            None => (no_build, false),
        };
        let mut parts = core.split('.');
        let major = parts
            .next()
            .and_then(|s| s.parse::<u64>().ok())
            .ok_or_else(|| format!("invalid version: {raw}"))?;
        let minor = parts
            .next()
            .and_then(|s| s.parse::<u64>().ok())
            .ok_or_else(|| format!("invalid version: {raw}"))?;
        let patch = parts
            .next()
            .and_then(|s| s.parse::<u64>().ok())
            .ok_or_else(|| format!("invalid version: {raw}"))?;
        if parts.next().is_some() {
            return Err(format!("invalid version: {raw}"));
        }
        Ok(Self {
            major,
            minor,
            patch,
            prerelease,
        })
    }

    fn core(self) -> (u64, u64, u64) {
        (self.major, self.minor, self.patch)
    }
}

/// 嚴格驗證版本標籤字串，避免 CLI 參數注入非法路徑或 URL 字元。
pub fn is_valid_release_tag(tag: &str) -> bool {
    let trimmed = tag.trim();
    if trimmed.is_empty() || trimmed.len() > 64 || trimmed != tag {
        return false;
    }
    if trimmed.contains("..")
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'+'))
    {
        return false;
    }
    SemVer::parse(trimmed).is_ok()
}

/// 取得目前的 Unix 時間戳（秒）。
pub fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// 判斷距離上次成功檢查是否已超過一天（含未曾檢查與系統時間倒退）。
pub fn is_check_due(last_check: u64, now_secs: u64) -> bool {
    last_check == 0 || now_secs < last_check || now_secs - last_check >= CHECK_INTERVAL_SECS
}

/// 由 GitHub 轉址的 `Location` 標頭萃取出標籤名稱（例如 `v0.15.1`）。
///
/// 若儲存庫尚無任何正式發行版，GitHub 會轉址至 `/releases`（不含 `/releases/tag/`），
/// 此時回傳 `None`。
pub fn parse_tag_from_location(location: &str) -> Option<String> {
    let marker = "/releases/tag/";
    let idx = location.find(marker)?;
    let rest = &location[idx + marker.len()..];
    let tag = rest
        .split(['?', '#'])
        .next()
        .unwrap_or(rest)
        .trim_end_matches('/');
    if tag.is_empty() {
        None
    } else {
        Some(tag.to_string())
    }
}

/// 比較遠端標籤與目前版本：若遠端為較新的穩定版，回傳 `Ok(Some(tag))`；否則 `Ok(None)`。
pub fn check_newer(remote_tag: &str, current_version: &str) -> Result<Option<String>, String> {
    let remote = SemVer::parse(remote_tag)?;
    let local = SemVer::parse(current_version)?;
    if remote.prerelease {
        return Ok(None);
    }
    let is_newer =
        remote.core() > local.core() || (remote.core() == local.core() && local.prerelease);
    Ok(is_newer.then(|| remote_tag.trim().to_string()))
}

/// 組合指定標籤與檔名的 GitHub Release 下載網址。
pub fn release_download_url(tag: &str, filename: &str) -> String {
    format!("{RELEASES_DOWNLOAD_BASE}/{tag}/{filename}")
}

/// 取得預設下載資料夾（優先使用家目錄下的 `Downloads`，不存在則退回系統暫存目錄）。
pub fn default_download_dir() -> PathBuf {
    if let Some(home) = std::env::home_dir() {
        let downloads = home.join("Downloads");
        if downloads.is_dir() {
            return downloads;
        }
    }
    std::env::temp_dir()
}

/// 從 `SHA256SUMS.txt` 解析出的單一發行資產。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseAsset {
    pub filename: String,
    pub sha256: String,
}

/// 解析標準 `sha256sum` 格式清單（`<64-hex>  <filename>` 或 `<64-hex> *<filename>`）。
///
/// 自動略過空白列、註解列，並拒絕包含路徑分隔字元或 `..` 的檔名以防止路徑穿越。
pub fn parse_sha256sums(text: &str) -> Vec<ReleaseAsset> {
    let mut out = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some(split_at) = trimmed.find(char::is_whitespace) else {
            continue;
        };
        let hash = &trimmed[..split_at];
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let rest = trimmed[split_at..].trim_start();
        let filename = rest.strip_prefix('*').unwrap_or(rest).trim();
        if filename.is_empty()
            || filename.contains('/')
            || filename.contains('\\')
            || filename.contains("..")
        {
            continue;
        }
        out.push(ReleaseAsset {
            filename: filename.to_string(),
            sha256: hash.to_ascii_lowercase(),
        });
    }
    out
}

fn matches_os(lower: &str, os: &str) -> bool {
    match os {
        "windows" => {
            lower.contains("windows")
                || lower.contains("win64")
                || lower.contains("win32")
                || lower.contains("-win-")
                || lower.contains("_win_")
        }
        "macos" => lower.contains("macos") || lower.contains("darwin") || lower.contains("osx"),
        "linux" => lower.contains("linux"),
        _ => lower.contains(os),
    }
}

fn matches_arch(lower: &str, arch: &str) -> bool {
    match arch {
        "x86_64" => {
            lower.contains("x86_64")
                || lower.contains("amd64")
                || lower.contains("x64")
                || lower.contains("win64")
        }
        "aarch64" => lower.contains("aarch64") || lower.contains("arm64"),
        "x86" => {
            lower.contains("i686")
                || lower.contains("win32")
                || (lower.contains("x86") && !lower.contains("x86_64"))
        }
        _ => lower.contains(arch),
    }
}

fn package_rank(lower: &str, os: &str) -> u8 {
    // 排除雜湊檔、簽章檔或純文字附檔。
    for ignored in [".sha256", ".txt", ".sig", ".asc", ".md"] {
        if lower.ends_with(ignored) {
            return 0;
        }
    }
    match os {
        "windows" => {
            if lower.ends_with(".zip") {
                3
            } else if lower.ends_with(".7z") {
                2
            } else if lower.ends_with(".exe") || lower.ends_with(".msi") {
                1
            } else {
                0
            }
        }
        "macos" => {
            if lower.ends_with(".dmg") {
                3
            } else if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
                2
            } else if lower.ends_with(".zip") {
                1
            } else {
                0
            }
        }
        "linux" => {
            if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
                3
            } else if lower.ends_with(".tar.zst") || lower.ends_with(".appimage") {
                2
            } else if lower.ends_with(".zip") {
                1
            } else {
                0
            }
        }
        _ => {
            if lower.ends_with(".tar.gz") || lower.ends_with(".zip") {
                1
            } else {
                0
            }
        }
    }
}

/// 依指定的作業系統與架構從資產清單選出最適合的安裝／封存套件。
pub fn select_asset_for_platform<'a>(
    assets: &'a [ReleaseAsset],
    os: &str,
    arch: &str,
) -> Option<&'a ReleaseAsset> {
    assets
        .iter()
        .filter_map(|asset| {
            let lower = asset.filename.to_ascii_lowercase();
            let rank = package_rank(&lower, os);
            if rank == 0 || !matches_os(&lower, os) || !matches_arch(&lower, arch) {
                return None;
            }
            Some((rank, asset))
        })
        .max_by_key(|(rank, _)| *rank)
        .map(|(_, asset)| asset)
}

/// 向 GitHub `/releases/latest` 查詢是否有較新的穩定版本。
pub fn fetch_latest_version() -> Result<Option<String>, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(REQUEST_TIMEOUT))
        .max_redirects(0)
        .http_status_as_error(false)
        .build()
        .into();
    let response = agent
        .get(RELEASES_URL)
        .header(
            "User-Agent",
            concat!("RSCommander/", env!("CARGO_PKG_VERSION")),
        )
        .call()
        .map_err(|e| e.to_string())?;
    let status = response.status().as_u16();
    match status {
        301 | 302 | 303 | 307 | 308 => {
            let Some(location) = response
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
            else {
                return Ok(None);
            };
            let Some(tag) = parse_tag_from_location(location) else {
                return Ok(None);
            };
            check_newer(&tag, env!("CARGO_PKG_VERSION"))
        }
        404 => Ok(None),
        _ => Err(format!("HTTP {status}")),
    }
}

/// 下載指定版本的 `SHA256SUMS.txt` 並選出目前作業系統與架構對應的發行資產。
pub fn fetch_release_asset(tag: &str) -> Result<ReleaseAsset, String> {
    if !is_valid_release_tag(tag) {
        return Err(format!("Invalid release tag: {tag}"));
    }
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(REQUEST_TIMEOUT))
        .build()
        .into();
    let sums_url = release_download_url(tag, SHA256SUMS_FILENAME);
    let body = agent
        .get(&sums_url)
        .header(
            "User-Agent",
            concat!("RSCommander/", env!("CARGO_PKG_VERSION")),
        )
        .call()
        .and_then(|mut resp| resp.body_mut().read_to_string())
        .map_err(|err| format!("Cannot fetch {SHA256SUMS_FILENAME}: {err}"))?;

    let assets = parse_sha256sums(&body);
    select_asset_for_platform(&assets, std::env::consts::OS, std::env::consts::ARCH)
        .cloned()
        .ok_or_else(|| {
            format!(
                "No matching package for {}/{} in {SHA256SUMS_FILENAME}",
                std::env::consts::OS,
                std::env::consts::ARCH
            )
        })
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// 串流下載指定網址的檔案至 `dest_dir/filename`（先寫 `.part`），同步計算並驗證 SHA-256。
pub fn download_and_verify_url(
    url: &str,
    expected_sha256: &str,
    dest_dir: &Path,
    filename: &str,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(u64, Option<u64>),
) -> DownloadEvent {
    if cancel.load(Ordering::Relaxed) {
        return DownloadEvent::Cancelled;
    }
    if let Err(err) = fs::create_dir_all(dest_dir) {
        return DownloadEvent::Failed(err.to_string());
    }
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(DOWNLOAD_CONNECT_TIMEOUT))
        .timeout_recv_body(Some(DOWNLOAD_RECV_TIMEOUT))
        .build()
        .into();
    let mut response = match agent
        .get(url)
        .header(
            "User-Agent",
            concat!("RSCommander/", env!("CARGO_PKG_VERSION")),
        )
        .call()
    {
        Ok(resp) => resp,
        Err(err) => return DownloadEvent::Failed(err.to_string()),
    };
    let total = response
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok());

    let part_path = dest_dir.join(format!("{filename}.part"));
    let dest_path = dest_dir.join(filename);
    let mut file = match File::create(&part_path) {
        Ok(f) => f,
        Err(err) => return DownloadEvent::Failed(err.to_string()),
    };

    let mut reader = response.body_mut().as_reader();
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; DOWNLOAD_CHUNK_SIZE];
    let mut downloaded: u64 = 0;
    on_progress(0, total);

    loop {
        if cancel.load(Ordering::Relaxed) {
            drop(file);
            let _ = fs::remove_file(&part_path);
            return DownloadEvent::Cancelled;
        }
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if let Err(err) = file.write_all(&buf[..n]) {
                    drop(file);
                    let _ = fs::remove_file(&part_path);
                    return DownloadEvent::Failed(err.to_string());
                }
                hasher.update(&buf[..n]);
                downloaded += n as u64;
                on_progress(downloaded, total);
            }
            Err(err) => {
                drop(file);
                let _ = fs::remove_file(&part_path);
                return DownloadEvent::Failed(err.to_string());
            }
        }
    }
    if let Err(err) = file.flush() {
        drop(file);
        let _ = fs::remove_file(&part_path);
        return DownloadEvent::Failed(err.to_string());
    }
    drop(file);

    let actual_hex = sha256_hex(&hasher.finalize());
    if !actual_hex.eq_ignore_ascii_case(expected_sha256.trim()) {
        let _ = fs::remove_file(&part_path);
        return DownloadEvent::Failed(format!(
            "SHA-256 mismatch (expected {}, got {actual_hex})",
            expected_sha256.trim()
        ));
    }

    // Windows 上目標檔案若已存在，rename 會失敗，先移除舊檔再覆寫。
    if dest_path.exists() {
        let _ = fs::remove_file(&dest_path);
    }
    if let Err(err) = fs::rename(&part_path, &dest_path) {
        let _ = fs::remove_file(&part_path);
        return DownloadEvent::Failed(err.to_string());
    }

    DownloadEvent::Done {
        path: dest_path,
        filename: filename.to_string(),
    }
}

fn fetch_sha256sums_and_download(
    tag: &str,
    dest_dir: &Path,
    cancel: &AtomicBool,
    tx: &Sender<DownloadEvent>,
    ctx: &egui::Context,
) {
    let asset = match fetch_release_asset(tag) {
        Ok(asset) => asset,
        Err(err) => {
            let _ = tx.send(DownloadEvent::Failed(err));
            ctx.request_repaint();
            return;
        }
    };

    let asset_url = release_download_url(tag, &asset.filename);
    let outcome = download_and_verify_url(
        &asset_url,
        &asset.sha256,
        dest_dir,
        &asset.filename,
        cancel,
        |downloaded, total| {
            let _ = tx.send(DownloadEvent::Progress { downloaded, total });
            ctx.request_repaint();
        },
    );
    let _ = tx.send(outcome);
    ctx.request_repaint();
}

/// 背景更新檢查完成後的結果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdatePoll {
    /// 已是最新版本（或遠端尚無正式發行版）。
    UpToDate { manual: bool },
    /// 偵測到較新的版本標籤。
    Available { tag: String, manual: bool },
    /// 檢查失敗。
    Failed { error: String, manual: bool },
}

/// 背景下載更新的事件。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DownloadEvent {
    /// 下載進度回報。
    Progress { downloaded: u64, total: Option<u64> },
    /// 下載並通過 SHA-256 驗證。
    Done { path: PathBuf, filename: String },
    /// 使用者取消下載。
    Cancelled,
    /// 下載或雜湊驗證失敗。
    Failed(String),
}

/// 進行中的更新下載狀態。
pub struct ActiveDownload {
    pub tag: String,
    pub downloaded: u64,
    pub total: Option<u64>,
    rx: Receiver<DownloadEvent>,
    cancel: Arc<AtomicBool>,
}

impl ActiveDownload {
    /// 要求背景執行緒中止下載。
    pub fn request_cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// 進度比例（0.0..=1.0）；伺服器未回報 `Content-Length` 時為 `None`。
    pub fn fraction(&self) -> Option<f32> {
        let total = self.total.filter(|&t| t > 0)?;
        Some((self.downloaded as f64 / total as f64).clamp(0.0, 1.0) as f32)
    }
}

/// 主程式追蹤中的外部獨立更新器狀態（macOS / Linux 不關閉主程式時使用）。
pub struct ExternalUpdaterHandle {
    pub tag: String,
    pub status_file: PathBuf,
    last_poll: Instant,
    pub status: UpdaterStatus,
}

/// 外部更新器結束後的結果事件。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExternalUpdaterOutcome {
    Installed {
        tag: String,
    },
    /// 使用者在背景更新器視窗點擊「啟動 RSCommander」，要求舊主程式存檔、啟動新版並關閉自己。
    RestartRequested,
    Cancelled,
    Failed(String),
}

/// 應用程式的線上更新檢查、下載與外部更新器追蹤狀態。
pub struct UpdateState {
    pending: Option<Receiver<Result<Option<String>, String>>>,
    manual: bool,
    /// 目前要顯示在橫幅上的新版本標籤。
    pub available: Option<String>,
    /// 進行中的 App 內更新下載（僅下載退路）。
    pub download: Option<ActiveDownload>,
    /// 正在執行中的外部獨立更新器（macOS / Linux 背景更新模式）。
    pub external_updater: Option<ExternalUpdaterHandle>,
    /// 外部更新器已安裝完成、等待主程式重新啟動的版本標籤（macOS / Linux 背景更新模式）。
    pub installed_pending_restart: Option<String>,
    /// 背景更新完成後保留的狀態檔，用於接收更新器視窗送出的重啟請求。
    restart_signal_file: Option<PathBuf>,
    restart_signal_last_poll: Instant,
    /// 應用程式啟動時間，用於延遲首次自動檢查。
    started_at: Instant,
    /// 本次工作階段是否已嘗試過自動檢查（避免離線時每幀重試）。
    auto_attempted: bool,
}

impl Default for UpdateState {
    fn default() -> Self {
        Self::new()
    }
}

impl UpdateState {
    pub fn new() -> Self {
        Self {
            pending: None,
            manual: false,
            available: None,
            download: None,
            external_updater: None,
            installed_pending_restart: None,
            restart_signal_file: None,
            restart_signal_last_poll: Instant::now(),
            started_at: Instant::now(),
            auto_attempted: false,
        }
    }

    /// 是否正在進行背景檢查。
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }

    /// 是否正在下載更新檔。
    pub fn downloading(&self) -> bool {
        self.download.is_some()
    }

    /// 是否有外部獨立更新器正在執行。
    pub fn updating_externally(&self) -> bool {
        self.external_updater.is_some()
    }

    /// 是否應該於本幀觸發自動檢查（測試環境永不連網）。
    pub fn should_auto_check(&self, enabled: bool, last_check: u64) -> bool {
        !cfg!(test)
            && enabled
            && !self.auto_attempted
            && !self.busy()
            && !self.downloading()
            && !self.updating_externally()
            && self.installed_pending_restart.is_none()
            && self.started_at.elapsed() >= STARTUP_DELAY
            && is_check_due(last_check, now_unix_secs())
    }

    /// 以指定的背景通道啟動檢查（供測試注入假回應）。
    pub fn start_with_receiver(
        &mut self,
        manual: bool,
        rx: Receiver<Result<Option<String>, String>>,
    ) {
        if !manual {
            self.auto_attempted = true;
        }
        self.pending = Some(rx);
        self.manual = manual;
    }

    /// 在背景執行緒發起實際網路檢查，完成後喚醒 UI 重繪。
    pub fn start_network(&mut self, ctx: &egui::Context, manual: bool) {
        if self.busy() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.start_with_receiver(manual, rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(fetch_latest_version());
            ctx.request_repaint();
        });
    }

    /// 以指定通道啟動下載（供測試注入假下載事件）。
    pub fn start_download_with_receiver(
        &mut self,
        tag: String,
        rx: Receiver<DownloadEvent>,
        cancel: Arc<AtomicBool>,
    ) {
        self.download = Some(ActiveDownload {
            tag,
            downloaded: 0,
            total: None,
            rx,
            cancel,
        });
    }

    /// 在背景執行緒下載對應平台的發行封存檔並進行 SHA-256 驗證。
    pub fn start_download(&mut self, ctx: &egui::Context, tag: String) {
        if self.downloading() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let dest_dir = default_download_dir();
        self.start_download_with_receiver(tag.clone(), rx, Arc::clone(&cancel));
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            fetch_sha256sums_and_download(&tag, &dest_dir, &cancel, &tx, &ctx);
        });
    }

    /// 開始追蹤一個獨立執行中的更新器狀態檔。
    pub fn start_external_updater(&mut self, tag: String, status_file: PathBuf) {
        self.clear_restart_signal_file();
        self.external_updater = Some(ExternalUpdaterHandle {
            tag,
            status_file,
            last_poll: Instant::now() - EXTERNAL_STATUS_POLL_INTERVAL,
            status: UpdaterStatus::new(UpdaterStage::Fetching),
        });
    }

    /// 清除背景更新完成後保留的跨行程重啟訊號檔。
    pub fn clear_restart_signal_file(&mut self) {
        if let Some(path) = self.restart_signal_file.take() {
            let _ = fs::remove_file(path);
        }
    }

    /// 輪詢背景檢查是否完成。
    pub fn poll(&mut self) -> Option<UpdatePoll> {
        let rx = self.pending.as_ref()?;
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err("Update worker stopped".to_string()),
        };
        let manual = self.manual;
        self.pending = None;
        Some(match result {
            Ok(Some(tag)) => UpdatePoll::Available { tag, manual },
            Ok(None) => UpdatePoll::UpToDate { manual },
            Err(error) => UpdatePoll::Failed { error, manual },
        })
    }

    /// 輪詢背景下載進度；若下載已結束（完成／取消／失敗）則回傳終止事件。
    pub fn poll_download(&mut self) -> Option<DownloadEvent> {
        let mut terminal = None;
        if let Some(dl) = self.download.as_mut() {
            loop {
                match dl.rx.try_recv() {
                    Ok(DownloadEvent::Progress { downloaded, total }) => {
                        dl.downloaded = downloaded;
                        dl.total = total;
                    }
                    Ok(event) => {
                        terminal = Some(event);
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        terminal =
                            Some(DownloadEvent::Failed("Download worker stopped".to_string()));
                        break;
                    }
                }
            }
        }
        if terminal.is_some() {
            self.download = None;
        }
        terminal
    }

    /// 輪詢外部更新器狀態檔；進入終止狀態或收到重啟請求時回傳結果。
    pub fn poll_external_updater(&mut self, ctx: &egui::Context) -> Option<ExternalUpdaterOutcome> {
        if let Some(handle) = self.external_updater.as_mut() {
            if !cfg!(test) && handle.last_poll.elapsed() < EXTERNAL_STATUS_POLL_INTERVAL {
                ctx.request_repaint_after(EXTERNAL_STATUS_POLL_INTERVAL);
                return None;
            }
            handle.last_poll = Instant::now();
            if let Some(status) = read_status_file(&handle.status_file) {
                handle.status = status;
            }
            let terminal = match handle.status.stage {
                UpdaterStage::Done => Some(ExternalUpdaterOutcome::Installed {
                    tag: handle.tag.clone(),
                }),
                UpdaterStage::RestartRequested => Some(ExternalUpdaterOutcome::RestartRequested),
                UpdaterStage::Cancelled => Some(ExternalUpdaterOutcome::Cancelled),
                UpdaterStage::Failed => Some(ExternalUpdaterOutcome::Failed(
                    if handle.status.message.is_empty() {
                        "Update failed".to_string()
                    } else {
                        handle.status.message.clone()
                    },
                )),
                _ => {
                    ctx.request_repaint_after(EXTERNAL_STATUS_POLL_INTERVAL);
                    None
                }
            };
            if let Some(outcome) = terminal {
                let status_file = handle.status_file.clone();
                let tag = handle.tag.clone();
                self.external_updater = None;
                match outcome {
                    ExternalUpdaterOutcome::Installed { .. } => {
                        self.available = None;
                        self.installed_pending_restart = Some(tag);
                        // 保留狀態檔以持續監聽更新器視窗的「啟動 RSCommander」重啟請求。
                        self.restart_signal_file = Some(status_file);
                        self.restart_signal_last_poll = Instant::now();
                        ctx.request_repaint_after(EXTERNAL_STATUS_POLL_INTERVAL);
                    }
                    ExternalUpdaterOutcome::RestartRequested => {
                        self.available = None;
                        self.installed_pending_restart = Some(tag);
                        let _ = fs::remove_file(status_file);
                    }
                    ExternalUpdaterOutcome::Cancelled | ExternalUpdaterOutcome::Failed(_) => {
                        let _ = fs::remove_file(status_file);
                    }
                }
                return Some(outcome);
            }
            return None;
        }

        // 背景更新完成後，持續監聽更新器視窗是否請求由舊主程式接手重啟。
        let signal_path = self.restart_signal_file.as_ref()?;
        if !cfg!(test) && self.restart_signal_last_poll.elapsed() < EXTERNAL_STATUS_POLL_INTERVAL {
            ctx.request_repaint_after(EXTERNAL_STATUS_POLL_INTERVAL);
            return None;
        }
        self.restart_signal_last_poll = Instant::now();
        let Some(status) = read_status_file(signal_path) else {
            self.restart_signal_file = None;
            return None;
        };
        if status.stage == UpdaterStage::RestartRequested {
            self.clear_restart_signal_file();
            return Some(ExternalUpdaterOutcome::RestartRequested);
        }
        ctx.request_repaint_after(EXTERNAL_STATUS_POLL_INTERVAL);
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn release_tag_validation_rejects_unsafe_inputs() {
        assert!(is_valid_release_tag("v0.17.4"));
        assert!(is_valid_release_tag("0.18.0"));
        assert!(is_valid_release_tag("v1.2.3-rc.1"));
        for bad in [
            "",
            " v0.17.4",
            "v0.17.4/evil",
            "../v0.17.4",
            "v0.17.4?x=1",
            "https://evil.example/v1.0.0",
            "not-a-tag",
        ] {
            assert!(!is_valid_release_tag(bad), "should reject {bad:?}");
        }
    }

    #[test]
    fn parse_location_extracts_tag() {
        assert_eq!(
            parse_tag_from_location("https://github.com/tenyi/RSCommander/releases/tag/v0.15.0"),
            Some("v0.15.0".to_string())
        );
        assert_eq!(
            parse_tag_from_location("/tenyi/RSCommander/releases/tag/v1.2.3?foo=bar#top"),
            Some("v1.2.3".to_string())
        );
        assert_eq!(
            parse_tag_from_location("https://github.com/tenyi/RSCommander/releases/tag/v0.15.0/"),
            Some("v0.15.0".to_string())
        );
        assert_eq!(
            parse_tag_from_location("https://github.com/tenyi/RSCommander/releases"),
            None
        );
        assert_eq!(
            parse_tag_from_location("https://github.com/tenyi/RSCommander/releases/tag/"),
            None
        );
    }

    #[test]
    fn semver_comparison_and_prerelease_filtering() {
        assert_eq!(
            check_newer("v0.15.0", "0.14.0").unwrap(),
            Some("v0.15.0".to_string())
        );
        assert_eq!(
            check_newer("0.14.1", "0.14.0").unwrap(),
            Some("0.14.1".to_string())
        );
        assert_eq!(
            check_newer("v0.14.0", "0.14.0-rc.1").unwrap(),
            Some("v0.14.0".to_string())
        );
        for tag in ["v0.14.0", "v0.13.9", "v0.15.0-beta.1", "v1.0.0-rc.1"] {
            assert_eq!(check_newer(tag, "0.14.0").unwrap(), None, "tag={tag}");
        }
        assert!(check_newer("not-a-version", "0.14.0").is_err());
        assert!(check_newer("v0.14.0.1", "0.14.0").is_err());
    }

    #[test]
    fn daily_throttle_and_clock_rollback() {
        assert!(is_check_due(0, 100));
        assert!(!is_check_due(100, 100 + CHECK_INTERVAL_SECS - 1));
        assert!(is_check_due(100, 100 + CHECK_INTERVAL_SECS));
        assert!(is_check_due(100, 50));
    }

    #[test]
    fn state_poll_reports_outcomes_and_clears_busy() {
        let mut state = UpdateState::new();
        assert!(!state.busy());

        let (tx, rx) = mpsc::channel();
        state.start_with_receiver(true, rx);
        assert!(state.busy());
        assert_eq!(state.poll(), None);

        tx.send(Ok(Some("v0.15.0".to_string()))).unwrap();
        assert_eq!(
            state.poll(),
            Some(UpdatePoll::Available {
                tag: "v0.15.0".to_string(),
                manual: true,
            })
        );
        assert!(!state.busy());
    }

    #[test]
    fn parse_sha256sums_handles_standard_and_rejects_traversal() {
        let h1 = "a".repeat(64);
        let h2 = "B".repeat(64);
        let h3 = "c".repeat(64);
        let text = format!(
            "# comment\n\
             {h1}  rscommander-0.15.1-windows-x86_64.zip\n\
             {h2} *rscommander-0.15.1-linux-x86_64.tar.gz\n\
             {h3}  ../evil.zip\n\
             not-a-hash  broken.zip\n"
        );
        let assets = parse_sha256sums(&text);
        assert_eq!(assets.len(), 2);
        assert_eq!(assets[0].filename, "rscommander-0.15.1-windows-x86_64.zip");
        assert_eq!(assets[0].sha256, h1);
        assert_eq!(assets[1].filename, "rscommander-0.15.1-linux-x86_64.tar.gz");
        assert_eq!(assets[1].sha256, "b".repeat(64));
    }

    #[test]
    fn select_asset_picks_matching_platform_and_preferred_format() {
        let h = "0".repeat(64);
        let assets = vec![
            ReleaseAsset {
                filename: "rscommander-0.15.1-windows-x86_64.zip".into(),
                sha256: h.clone(),
            },
            ReleaseAsset {
                filename: "rscommander-0.15.1-windows-aarch64.zip".into(),
                sha256: h.clone(),
            },
            ReleaseAsset {
                filename: "rscommander-0.15.1-linux-x86_64.tar.gz".into(),
                sha256: h.clone(),
            },
            ReleaseAsset {
                filename: "rscommander-0.15.1-linux-x86_64.AppImage".into(),
                sha256: h.clone(),
            },
            ReleaseAsset {
                filename: "rscommander-0.15.1-macos-arm64.dmg".into(),
                sha256: h.clone(),
            },
            ReleaseAsset {
                filename: "rscommander-0.15.1-macos-arm64.zip".into(),
                sha256: h,
            },
        ];

        assert_eq!(
            select_asset_for_platform(&assets, "windows", "x86_64")
                .unwrap()
                .filename,
            "rscommander-0.15.1-windows-x86_64.zip"
        );
        assert_eq!(
            select_asset_for_platform(&assets, "windows", "aarch64")
                .unwrap()
                .filename,
            "rscommander-0.15.1-windows-aarch64.zip"
        );
        assert_eq!(
            select_asset_for_platform(&assets, "linux", "x86_64")
                .unwrap()
                .filename,
            "rscommander-0.15.1-linux-x86_64.tar.gz"
        );
        assert_eq!(
            select_asset_for_platform(&assets, "macos", "aarch64")
                .unwrap()
                .filename,
            "rscommander-0.15.1-macos-arm64.dmg"
        );
        assert!(select_asset_for_platform(&assets, "freebsd", "x86_64").is_none());
    }

    fn spawn_one_shot_http_server(payload: Vec<u8>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut req_buf = [0u8; 1024];
                let _ = stream.read(&mut req_buf);
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload.len()
                );
                let _ = stream.write_all(header.as_bytes());
                let _ = stream.write_all(&payload);
                let _ = stream.flush();
            }
        });
        format!("http://{addr}/pkg.zip")
    }

    #[test]
    fn download_and_verify_url_succeeds_and_rejects_mismatch() {
        let dir = std::env::temp_dir().join(format!(
            "rscommander_updates_dl_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let payload = b"RSCommander update archive bytes".to_vec();
        let expected_hash = sha256_hex(&Sha256::digest(&payload));

        // 1. 雜湊相符：寫入最終檔案並清除 .part。
        let url_ok = spawn_one_shot_http_server(payload.clone());
        let cancel = AtomicBool::new(false);
        let mut progress_seen = Vec::new();
        let outcome = download_and_verify_url(
            &url_ok,
            &expected_hash,
            &dir,
            "rscommander-0.15.1-windows-x86_64.zip",
            &cancel,
            |d, t| progress_seen.push((d, t)),
        );
        let dest = dir.join("rscommander-0.15.1-windows-x86_64.zip");
        assert_eq!(
            outcome,
            DownloadEvent::Done {
                path: dest.clone(),
                filename: "rscommander-0.15.1-windows-x86_64.zip".to_string(),
            }
        );
        assert_eq!(fs::read(&dest).unwrap(), payload);
        assert!(
            !dir.join("rscommander-0.15.1-windows-x86_64.zip.part")
                .exists()
        );
        assert_eq!(
            progress_seen.last().copied(),
            Some((payload.len() as u64, Some(payload.len() as u64)))
        );

        // 2. 雜湊不符：回報錯誤且移除 .part 檔，不覆寫既有檔。
        let url_bad = spawn_one_shot_http_server(payload);
        let wrong_hash = "0".repeat(64);
        let bad_outcome =
            download_and_verify_url(&url_bad, &wrong_hash, &dir, "bad.zip", &cancel, |_, _| {});
        match bad_outcome {
            DownloadEvent::Failed(msg) => assert!(msg.contains("SHA-256 mismatch"), "{msg}"),
            other => panic!("expected mismatch failure, got {other:?}"),
        }
        assert!(!dir.join("bad.zip").exists());
        assert!(!dir.join("bad.zip.part").exists());

        // 3. 預先取消：立刻回傳 Cancelled。
        cancel.store(true, Ordering::Relaxed);
        let cancelled = download_and_verify_url(
            "http://127.0.0.1:1/never",
            &expected_hash,
            &dir,
            "cancelled.zip",
            &cancel,
            |_, _| {},
        );
        assert_eq!(cancelled, DownloadEvent::Cancelled);

        let _ = fs::remove_dir_all(&dir);
    }
}
