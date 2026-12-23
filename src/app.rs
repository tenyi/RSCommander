//! egui front end for RSCommander: a dual-pane orthodox file manager.
//!
//! The UI follows Total Commander's basic interaction model: two panels,
//! Tab switches panels, Insert/Space selects, F3-F8 are view/edit/copy/move/
//! mkdir/delete, and the command line sits above the function-key bar.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Align2, Color32, FontId, Key, Layout, RichText, Stroke, TextStyle, Vec2,
};
use egui_extras::{Column, TableBuilder};

use crate::context_menu::{
    BackgroundMenuContext, ContextMenuAction, EntryMenuContext, PathMenuContext, TabMenuContext,
    render_background_menu, render_entry_menu, render_path_menu, render_tab_menu,
};
use crate::core::archive::{
    ArchiveFormat, ExternalArchiveTools, PackFormat, PackOptions, PasswordStatus,
    archive_selection_stats, check_archive_password, collect_archive_conflicts,
    detect_archive_format, inner_path_from_entry, is_archive_file, list_archive_directory,
    read_archive_entry, set_external_archive_tools,
};
use crate::core::checksum::{
    ChecksumAlgo, ChecksumCreateReport, ChecksumError, ChecksumOutput, ChecksumVerifyReport,
    VerifyStatus, create_checksums_controlled, default_checksum_path, is_checksum_file,
    replace_checksum_ext, validate_checksum_output, verify_checksum_file_controlled,
};
use crate::core::compare::{
    CompareKind, CompareResult, CompareSource, DiffRow, FileListComparison, RowKind,
    compare_file_lists, compare_file_lists_recursive, compare_sources, pick_compare_pair,
};
use crate::core::config::{
    AppIconStyle, ArchiveOpenAction, ColumnKind, Config, DefaultConflictPolicy, HotlistItem,
    IconTheme, MAX_FONT_SIZE, MIN_FONT_SIZE, TabConfig, ThemeMode, ToolbarButton, ViewMode,
};
use crate::core::entry::{EntryKind, FileEntry};
use crate::core::fonts::{self, FontEntry};
use crate::core::format::{
    display_path, format_attributes, format_datetime, format_datetime_with, format_size,
    format_size_short, format_size_with,
};
use crate::core::listing::{SortColumn, SortOrder};
use crate::core::ops::{self, ConflictPolicy, JobProgress, OpError, OpReport};
use crate::core::platform::{self, DriveInfo, is_same_or_inside, path_key, same_path};
use crate::core::remote::{
    self, RemoteConnectionSpec, RemoteCredentials, RemoteItem, RemoteProfile, RemoteProtocol,
    RemoteSession, format_remote_url, join_remote_path, normalize_remote_path, parent_remote_path,
    validate_remote_segment,
};
use crate::core::rename::{CaseMode, RenameRules, build_rename_plan, execute_rename_plan};
use crate::core::search::{
    AgeUnit, AttrFilter, AttrState, SearchMatch, SearchProgress, SearchQuery, SearchResult,
    SizeUnit, parse_date_range, search_files,
};
use crate::core::split::{
    CombinePlan, CombineReport, CombineVerification, SPLIT_PRESETS, SizeUnit as SplitSizeUnit,
    SplitError, SplitMode, SplitReport, combine_files_controlled, compute_part_plan,
    inspect_combine_target, is_combinable_file, split_file_controlled,
};
use crate::core::sync::{
    SyncAction, SyncItem, SyncOptions, SyncPlan, SyncProgress, SyncStatus, SyncTask,
    execute_sync_controlled, scan_sync, validate_sync_roots,
};
use crate::core::wincmd;
use crate::i18n::{self, Language};
use crate::icons::{self, Icon, IconSet, icon_for_extension};
use crate::keymap::{Command, Keymap, Shortcut};
use crate::lister::{
    ListerRenderConfig, ListerSource, ListerWindow, MAX_IMAGE_BYTES, MAX_LISTER_WINDOWS,
    ViewerRenderOpts, is_image_extension, load_image_texture, quick_view_identity,
    read_image_file_bytes,
};
use crate::menu::{AppAction, MenuEntry};
use crate::menubar;
use crate::panel::{ArchiveLocation, Panel, RemoteLocation, Tab, fallback_dir};
use crate::settings_ui::{
    AppPrefs, DisplaySettings, SettingsDialog, SettingsOutcome, SettingsSave, SettingsTab,
    ThemeSettings, color_to_hex, render_settings_dialog as render_settings_ui,
};
use crate::skin::{self, Tone};
use crate::transfer_queue::{
    FinishedStatus, PauseGate, QueuedTransfer, RunningTransfer, TransferFailure, TransferJobKind,
    TransferQueue, TransferSpec, TransferWorkerEvent, spawn_transfer_worker,
};
use crate::viewer::{ViewerContent, content_from_bytes, load_viewer_with_limit};

const LEFT: usize = 0;
const RIGHT: usize = 1;

/// 使用者自選字型在 `FontDefinitions::font_data` 裡的 key。
const USER_FONT_DATA_KEY: &str = "rsc-user-font-data";

/// 慢點兩下就地編輯檔名的等待時間（確認非雙擊開啟後才進入編輯）。
const SLOW_CLICK_RENAME_DELAY: Duration = Duration::from_millis(400);

/// 計算進入就地編輯檔名時的預設選取字元數（以 Unicode 字元計，供 `egui::text::CCursor` 使用）。
/// 檔案僅預選主檔名（不含最後一個 `.ext` 副檔名）；資料夾、無副檔名檔案、或 `.gitignore` 類隱藏檔則全選。
fn inline_rename_select_len(name: &str, is_dir: bool) -> usize {
    let total_chars = name.chars().count();
    if is_dir {
        return total_chars;
    }
    if let Some(dot_idx) = name.rfind('.')
        && dot_idx > 0
        && dot_idx + 1 < name.len()
    {
        return name[..dot_idx].chars().count();
    }
    total_chars
}

/// 等待雙擊判定視窗結束後進入就地編輯檔名的預約狀態。
#[derive(Clone, Debug)]
struct PendingInlineRename {
    panel: usize,
    tab_idx: usize,
    path: PathBuf,
    name: String,
    is_dir: bool,
    trigger_at: Instant,
}

/// 進行中的就地編輯檔名狀態。
#[derive(Clone, Debug)]
struct InlineRenameState {
    panel: usize,
    tab_idx: usize,
    path: PathBuf,
    original_name: String,
    buffer: String,
    is_dir: bool,
    /// 剛啟動時自動請求輸入焦點並預選文字範圍。
    needs_init_focus: bool,
    /// 連續未繪製編輯列的幀數（捲出可視範圍時用來自動結束編輯）。
    undrawn_frames: u8,
}

/// 就地編輯輸入框於繪製階段產生的互動事件。
enum InlineRenameEvent {
    Commit { keep_open_on_error: bool },
    Cancel,
}

/// 作用中面板以強調色外框標示；非作用中用透明外框，維持相同版面尺寸。
fn panel_border(active: bool, visuals: &egui::Visuals) -> egui::Stroke {
    let color = if active {
        visuals.selection.bg_fill
    } else {
        Color32::TRANSPARENT
    };
    egui::Stroke::new(2.0, color)
}

fn panel_bg(active: bool, base: Color32) -> Color32 {
    if active {
        base
    } else {
        // 非作用中面板用同一個底色略暗，維持作用中面板的視覺層級。
        base.gamma_multiply(0.92)
    }
}

/// 依目前外觀選色：(淺色, 深色)。
fn by_theme(light: Color32, dark: Color32) -> Color32 {
    if skin::is_dark() { dark } else { light }
}
fn text_black() -> Color32 {
    by_theme(
        Color32::from_rgb(20, 20, 20),
        Color32::from_rgb(228, 230, 233),
    )
}
fn text_gray() -> Color32 {
    by_theme(
        Color32::from_rgb(90, 90, 90),
        Color32::from_rgb(160, 164, 170),
    )
}
fn selected_red() -> Color32 {
    by_theme(
        Color32::from_rgb(176, 0, 0),
        Color32::from_rgb(255, 110, 100),
    )
}
fn error_red() -> Color32 {
    by_theme(
        Color32::from_rgb(190, 30, 30),
        Color32::from_rgb(255, 120, 110),
    )
}
fn accent_blue() -> Color32 {
    by_theme(
        Color32::from_rgb(0, 90, 180),
        Color32::from_rgb(100, 170, 255),
    )
}

/// Startup locations parsed from the command line.
#[derive(Clone, Debug, Default)]
pub struct StartupPaths {
    pub left: Option<PathBuf>,
    pub right: Option<PathBuf>,
}

impl StartupPaths {
    pub fn from_args<I: IntoIterator<Item = String>>(args: I) -> StartupPaths {
        let mut startup = StartupPaths::default();
        let mut positional: Vec<PathBuf> = Vec::new();
        for arg in args {
            let upper = arg.to_uppercase();
            if let Some(rest) = arg
                .strip_prefix("/L=")
                .or_else(|| arg.strip_prefix("-L="))
                .or_else(|| arg.strip_prefix("/l="))
            {
                if !rest.is_empty() {
                    startup.left = Some(PathBuf::from(rest));
                }
            } else if let Some(rest) = arg
                .strip_prefix("/R=")
                .or_else(|| arg.strip_prefix("-R="))
                .or_else(|| arg.strip_prefix("/r="))
            {
                if !rest.is_empty() {
                    startup.right = Some(PathBuf::from(rest));
                }
            } else if arg.starts_with('/') && arg.len() <= 3 && upper != "/" {
                // Ignore unknown switch-like arguments such as /N or /T.
                continue;
            } else if !arg.is_empty() {
                positional.push(PathBuf::from(arg));
            }
        }
        if startup.left.is_none() {
            startup.left = positional.first().cloned();
        }
        if startup.right.is_none() {
            startup.right = positional.get(1).cloned();
        }
        startup
    }
}

#[derive(Clone, Debug)]
struct FileClipboard {
    paths: Vec<PathBuf>,
    cut: bool,
    /// True when the paths were also written to the Windows clipboard.
    system: bool,
}

struct QuickViewState {
    source_panel: usize,
    target_panel: usize,
    identity: String,
    preview: QuickPreview,
}

enum QuickPreview {
    Empty(String),
    Folder(String),
    Content(ViewerContent),
    Markdown(crate::mdview::MarkdownView),
    Image {
        texture: egui::TextureHandle,
        width: u32,
        height: u32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum JobKind {
    Copy,
    Move,
    Delete,
    Recycle,
    Extract,
    Compress,
    Download,
    Upload,
    Sync,
    CompareLists,
    CreateChecksum,
    VerifyChecksum,
    Split,
    Combine,
}

impl JobKind {
    fn title(self) -> &'static str {
        match self {
            JobKind::Copy => tr!("Copy"),
            JobKind::Move => tr!("Move"),
            JobKind::Delete => tr!("Delete"),
            JobKind::Recycle => tr!("Recycle Bin"),
            JobKind::Extract => tr!("Extract"),
            JobKind::Compress => tr!("Create ZIP"),
            JobKind::Download => tr!("Download"),
            JobKind::Upload => tr!("Upload"),
            JobKind::Sync => tr!("Synchronize"),
            JobKind::CompareLists => tr!("Compare Lists"),
            JobKind::CreateChecksum => tr!("Create Checksum"),
            JobKind::VerifyChecksum => tr!("Verify Checksums"),
            JobKind::Split => tr!("Split File"),
            JobKind::Combine => tr!("Combine Files"),
        }
    }
}

/// 非阻塞遠端工作結果（連線、列目錄、建立資料夾、改名、讀取檔案預覽）。
enum RemoteTaskEvent {
    Connected {
        panel: usize,
        session: RemoteSession,
        remote_dir: String,
        entries: Vec<FileEntry>,
    },
    ConnectFailed(String),
    /// SFTP 主機金鑰尚未受信任，需使用者確認指紋。
    UnknownHostKey(Box<PendingHostKey>),
    Listed {
        panel: usize,
        location: RemoteLocation,
        entries: Vec<FileEntry>,
        push_history: bool,
        history_step: Option<bool>,
        status_override: Option<String>,
        select_name: Option<String>,
    },
    OpFailed {
        title: String,
        message: String,
    },
    PreviewLoaded {
        display_name: String,
        remote_url: String,
        bytes: Vec<u8>,
        total_size: u64,
    },
}

/// 等待使用者確認的主機金鑰，以及確認後要重試的連線。
struct PendingHostKey {
    key: remote::UnknownHostKey,
    spec: RemoteConnectionSpec,
}

/// 進行中的單一非同步遠端控制工作（連線／瀏覽／改名／檢視）。
struct PendingRemoteTask {
    receiver: Receiver<RemoteTaskEvent>,
}

/// 遞迴比對清單的結果；附上比較時的左右資料夾，供套用前確認面板未切換。
struct ListsCompared {
    left_root: PathBuf,
    right_root: PathBuf,
    comparison: FileListComparison,
}

enum JobEvent {
    ListsCompared(Box<ListsCompared>),
    Progress(JobProgress),
    Finished(Result<OpReport, JobFailure>),
    ChecksumCreated(Result<ChecksumCreateReport, ChecksumError>),
    ChecksumVerified(Result<ChecksumVerifyReport, ChecksumError>),
    SplitDone(Result<SplitReport, SplitError>),
    CombineDone(Result<CombineReport, SplitError>),
}

enum JobFailure {
    Cancelled(OpReport),
    Message(String),
}

/// 前景背景執行緒的事件來源。
enum JobChannel {
    /// 可無縫轉交給 Background Transfer Manager 的傳輸作業。
    Transfer {
        item: Box<QueuedTransfer>,
        receiver: Receiver<TransferWorkerEvent>,
    },
    /// 其他檔案作業（刪除、回收筒、同步、校驗、分割合併）。
    Other(Receiver<JobEvent>),
}

struct BackgroundJob {
    kind: JobKind,
    channel: JobChannel,
    cancel: Arc<AtomicBool>,
    pause_gate: Arc<PauseGate>,
    progress: JobProgress,
    clear_cut_on_success: bool,
    started: Instant,
    paused_accum: Duration,
    paused_since: Option<Instant>,
}

impl BackgroundJob {
    /// 扣除暫停區間後的有效執行秒數。
    fn elapsed_secs(&self) -> u64 {
        let extra = self.paused_since.map(|s| s.elapsed()).unwrap_or_default();
        self.started
            .elapsed()
            .saturating_sub(self.paused_accum + extra)
            .as_secs()
    }

    fn is_paused(&self) -> bool {
        self.pause_gate.is_paused()
    }

    fn toggle_pause(&mut self) {
        let next = !self.is_paused();
        self.pause_gate.set_paused(next);
        match (next, self.paused_since) {
            (true, None) => self.paused_since = Some(Instant::now()),
            (false, Some(since)) => {
                self.paused_accum += since.elapsed();
                self.paused_since = None;
            }
            _ => {}
        }
    }

    fn cancel_and_wake(&self) {
        self.cancel.store(true, Ordering::Release);
        self.pause_gate.notify_cancel();
    }

    fn can_send_to_background(&self) -> bool {
        matches!(self.channel, JobChannel::Transfer { .. })
    }

    fn into_running_transfer(self) -> Option<RunningTransfer> {
        let JobChannel::Transfer { item, receiver } = self.channel else {
            return None;
        };
        Some(RunningTransfer::with_pause_state(
            *item,
            receiver,
            self.cancel,
            self.pause_gate,
            self.progress,
            self.started,
            self.paused_accum,
            self.paused_since,
        ))
    }

    fn wait_until(&self, deadline: Instant) {
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            let disconnected = match &self.channel {
                JobChannel::Transfer { receiver, .. } => matches!(
                    receiver.recv_timeout(left),
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
                ),
                JobChannel::Other(receiver) => matches!(
                    receiver.recv_timeout(left),
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
                ),
            };
            if disconnected {
                break;
            }
        }
    }
}

const THUMBNAIL_CACHE_MAX: usize = 128;
const THUMBNAIL_MAX_SIDE: u32 = 96;
const THUMBNAIL_PENDING_LIMIT: usize = 32;

/// 縮圖快取鍵值：路徑＋修改時間＋檔案大小（避免檔案更新後顯示過時縮圖）。
type ThumbKey = (PathBuf, Option<std::time::SystemTime>, u64);

enum ThumbState {
    Loading,
    Ready(egui::TextureHandle),
    Failed,
}

struct ThumbSlot {
    state: ThumbState,
    last_used: u64,
}

/// 縮圖檢視模式用的輕量級非同步圖片縮圖快取（單一懶啟動背景解碼執行緒，主執行緒零阻塞）。
struct ThumbnailCache {
    slots: std::collections::HashMap<ThumbKey, ThumbSlot>,
    clock: u64,
    pending: usize,
    req_tx: Option<mpsc::Sender<(ThumbKey, egui::Context)>>,
    res_rx: Option<mpsc::Receiver<(ThumbKey, Option<egui::ColorImage>)>>,
}

impl ThumbnailCache {
    fn new() -> Self {
        Self {
            slots: std::collections::HashMap::new(),
            clock: 0,
            pending: 0,
            req_tx: None,
            res_rx: None,
        }
    }

    /// 懶啟動單一背景縮圖解碼執行緒。
    fn ensure_worker(&mut self) {
        if self.req_tx.is_some() {
            return;
        }
        let (req_tx, req_rx) = mpsc::channel::<(ThumbKey, egui::Context)>();
        let (res_tx, res_rx) = mpsc::channel::<(ThumbKey, Option<egui::ColorImage>)>();
        thread::spawn(move || {
            while let Ok((key, ctx)) = req_rx.recv() {
                let decoded = decode_thumbnail_image(&key.0);
                let _ = res_tx.send((key, decoded));
                ctx.request_repaint();
            }
        });
        self.req_tx = Some(req_tx);
        self.res_rx = Some(res_rx);
    }

    /// 主執行緒每幀接收已解碼縮圖並上傳至 GPU（每幀限量上傳避免掉幀）。
    fn poll(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.res_rx else { return };
        let mut uploaded = 0usize;
        while uploaded < 8 {
            match rx.try_recv() {
                Ok((key, img_opt)) => {
                    self.pending = self.pending.saturating_sub(1);
                    self.clock = self.clock.wrapping_add(1);
                    let state = match img_opt {
                        Some(color_img) => {
                            let name = format!("thumb_{}", self.clock);
                            let tex =
                                ctx.load_texture(name, color_img, egui::TextureOptions::LINEAR);
                            ThumbState::Ready(tex)
                        }
                        None => ThumbState::Failed,
                    };
                    self.slots.insert(
                        key,
                        ThumbSlot {
                            state,
                            last_used: self.clock,
                        },
                    );
                    uploaded += 1;
                }
                Err(_) => break,
            }
        }
        if self.slots.len() > THUMBNAIL_CACHE_MAX {
            self.evict_oldest();
        }
    }

    fn evict_oldest(&mut self) {
        let mut keys_by_age: Vec<(ThumbKey, u64)> = self
            .slots
            .iter()
            .filter(|(_, s)| !matches!(s.state, ThumbState::Loading))
            .map(|(k, s)| (k.clone(), s.last_used))
            .collect();
        keys_by_age.sort_by_key(|(_, age)| *age);
        let remove_count = self.slots.len().saturating_sub(THUMBNAIL_CACHE_MAX);
        for (k, _) in keys_by_age.into_iter().take(remove_count) {
            self.slots.remove(&k);
        }
    }

    /// 取得已快取縮圖；若尚未載入則排入背景解碼並回傳 `None`（由介面暫時顯示圖示）。
    fn get_or_request(
        &mut self,
        ctx: &egui::Context,
        entry: &FileEntry,
    ) -> Option<&egui::TextureHandle> {
        let key: ThumbKey = (entry.path.clone(), entry.modified, entry.size);
        self.clock = self.clock.wrapping_add(1);
        let now = self.clock;
        if let Some(slot) = self.slots.get_mut(&key) {
            slot.last_used = now;
        } else if self.pending < THUMBNAIL_PENDING_LIMIT {
            self.ensure_worker();
            if let Some(tx) = &self.req_tx
                && tx.send((key.clone(), ctx.clone())).is_ok()
            {
                self.pending += 1;
                self.slots.insert(
                    key.clone(),
                    ThumbSlot {
                        state: ThumbState::Loading,
                        last_used: now,
                    },
                );
            }
        }
        match self.slots.get(&key).map(|s| &s.state) {
            Some(ThumbState::Ready(tex)) => Some(tex),
            _ => None,
        }
    }
}

/// 在背景執行緒安全讀取並等比縮放圖片為 96×96 以內的 `ColorImage`。
fn decode_thumbnail_image(path: &Path) -> Option<egui::ColorImage> {
    let (bytes, _) = read_image_file_bytes(path).ok()?;
    let dyn_img = image::load_from_memory(&bytes).ok()?;
    let thumb = dyn_img.thumbnail(THUMBNAIL_MAX_SIDE, THUMBNAIL_MAX_SIDE);
    let rgba = thumb.to_rgba8();
    let (w, h) = rgba.dimensions();
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [w as usize, h as usize],
        rgba.as_raw(),
    ))
}

pub struct App {
    panels: [Panel; 2],
    active: usize,
    cmdline: String,
    cmd_history: Vec<String>,
    show_hidden: bool,
    dirs_first: bool,
    modal: Option<Modal>,
    status: String,
    status_is_error: bool,
    config_path: PathBuf,
    /// 未顯式指定設定檔時，寫入失敗可改存到使用者設定目錄。
    config_fallback: bool,
    /// 背景中的「計算佔用空間」結果（檔案數、位元組）。
    space_calc: Option<mpsc::Receiver<Result<(u64, u64), String>>>,
    /// 啟動時設定檔存在但無法讀取：關閉時不自動覆寫它。
    config_load_failed: bool,
    drives: Vec<DriveInfo>,
    /// 3D 擬物化圖示貼圖（檔案列表、磁碟機按鈕）。
    icons: IconSet,
    quick_search: String,
    quick_search_at: Option<Instant>,
    last_window_size: Vec2,
    /// 上一幀的（可用總寬度, 目前左面板比例, 設定中的分割比例）；視窗寬度改變時用來維持左右比例。
    split_layout: Option<(f32, f32, f32)>,
    job: Option<BackgroundJob>,
    /// 背景作業佇列管理器（非阻斷式 FIFO 佇列，支援暫停、調序與取消）。
    transfer_queue: TransferQueue,
    /// 背景工作進行中時收到關閉視窗請求，顯示防呆確認對話框。
    confirm_close_job: bool,
    /// 使用者已確認在背景工作進行中仍要中止並關閉視窗。
    allow_close_with_job: bool,
    clipboard: Option<FileClipboard>,
    quick_view: Option<QuickViewState>,
    /// 獨立 Lister／Quick View 視窗清單（原生環境為獨立作業系統視窗）。
    lister_windows: Vec<ListerWindow>,
    /// 獨立 Lister 視窗遞增 ID，確保每個 ViewportId 唯一。
    next_lister_id: u64,
    /// 使用者選擇的字型家族名稱；空字串代表使用內建字型。
    font_family: String,
    /// 字型大小（點）。
    font_size: f32,
    /// 是否使用所選家族的粗體字重。
    font_bold: bool,
    /// 是否使用所選家族的斜體字型。
    font_italic: bool,
    /// 使用者可設定的配色（淺色外觀）。
    theme: ThemeSettings,
    /// 使用者可設定的配色（深色外觀）。
    dark_theme: ThemeSettings,
    /// 外觀：跟隨系統 / 淺色 / 深色。
    theme_mode: ThemeMode,
    /// 工具列與資料夾圖示風格。
    icon_theme: IconTheme,
    /// 應用程式視窗／Dock 圖示樣式。
    app_icon: AppIconStyle,
    /// 介面語言。
    language: Language,
    /// 其餘分頁的所有行為與介面偏好設定。
    prefs: AppPrefs,
    /// 已安裝字型清單快取（開啟設定畫面時掃描一次即可）。
    font_list: Option<Vec<FontEntry>>,
    /// 快速鍵對照表。
    keymap: Keymap,
    /// 目錄熱清單（常用資料夾書籤，持久化至 `rscommander.ini`）。
    hotlist: Vec<HotlistItem>,
    /// 遠端連線設定清單（FTP / FTPS / SFTP，不含密碼，持久化至 `rscommander.ini`）。
    remote_profiles: Vec<RemoteProfile>,
    /// 活躍中的遠端工作階段表（以 `session_id` 索引）。
    remote_sessions: HashMap<u64, RemoteSession>,
    /// 遠端工作階段遞增識別碼。
    next_remote_session_id: u64,
    /// 進行中的非同步遠端控制工作（連線、切換目錄、建資料夾、改名、讀取預覽）。
    /// 支援同時多個工作（例如左右兩側皆為遠端面板同時刷新）。
    remote_tasks: Vec<PendingRemoteTask>,
    /// 最近一幀的 egui Context（供背景遠端執行緒完成後主動觸發重繪）。
    repaint_ctx: Option<egui::Context>,
    /// 左／右面板各自的檢視模式（Full / Brief / Thumbnails）。
    panel_view_modes: [ViewMode; 2],
    /// 縮圖檢視模式用的非同步圖片縮圖快取。
    thumbnails: ThumbnailCache,
    /// 右鍵路徑列「編輯路徑」後，於下一幀將游標聚焦至指定面板的路徑輸入框。
    focus_path_input: Option<usize>,
    /// 跳過確認對話框時（例如關閉刪除／複製確認），暫存待下一幀執行的動作。
    pending_outcome: Option<Outcome>,
    /// 等待雙擊視窗結束後觸發就地編輯檔名的預約。
    pending_inline_rename: Option<PendingInlineRename>,
    /// 目前進行中的就地編輯檔名狀態。
    inline_rename: Option<InlineRenameState>,
    /// 系統匣圖示（macOS 選單列圖示 / Linux 狀態列圖示）。
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[allow(dead_code)]
    tray: Option<crate::tray::Tray>,
    /// 原生選單項目 ID → 應用程式動作（macOS 選單列與系統匣選單共用）。
    #[allow(dead_code)]
    native_menu_actions: HashMap<String, MenuEntry>,
    /// muda 選單事件（macOS 選單列 / 系統匣）。設了 event handler 後
    /// `MenuEvent::receiver()` 收不到事件，所以由 handler 轉送到這裡。
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    native_menu_rx: Option<Receiver<muda::MenuEvent>>,
    /// macOS 原生選單列（維護檢視模式的打勾狀態）。
    #[cfg(target_os = "macos")]
    native_menu: Option<crate::menu_macos::NativeMenu>,
    /// Linux D-Bus 全域選單送回的選單事件。
    #[cfg(target_os = "linux")]
    dbus_menu_rx: Option<Receiver<MenuEntry>>,
    /// Linux D-Bus 全域選單服務；取得 X11 視窗 ID 後用它向桌面環境註冊。
    #[cfg(target_os = "linux")]
    dbus_menu: Option<crate::menu_dbus::DbusMenuHandle>,
}

impl App {
    pub fn new(ctx: &egui::Context, startup: StartupPaths) -> App {
        Self::new_with_config(ctx, startup, None)
    }

    pub(crate) fn new_with_config(
        ctx: &egui::Context,
        startup: StartupPaths,
        config_path_override: Option<PathBuf>,
    ) -> App {
        configure_style(ctx);
        crate::mdview::warm_up_in_background();
        // 有顯式指定 config_path_override（例如測試隔離設定檔）時，不可 fallback 讀使用者真實的 user_path()。
        let config_fallback = config_path_override.is_none();
        // 測試使用隔離設定檔時不建立原生選單、系統匣圖示與 D-Bus 服務。
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let isolated_config = config_path_override.is_some();
        let (config_path, loaded) = match config_path_override {
            Some(path) => {
                let loaded = Config::try_load(&path);
                (path, loaded)
            }
            None => {
                let path = Config::default_path();
                let loaded = Config::try_load_first(&path);
                (path, loaded)
            }
        };
        // 設定檔存在但讀不出來（權限、非 UTF-8）時，不在關閉時用預設值覆寫它。
        let config_load_failed = loaded.is_err();
        let cfg = loaded.unwrap_or_default();
        // 語言要最先套用：後面建立的狀態列訊息等字串都會翻譯。
        i18n::set_language(cfg.language);
        let show_hidden = cfg.show_hidden;
        let dirs_first = cfg.dirs_first;
        let prefs = AppPrefs::from_config(&cfg);
        let font_family = cfg.font_family.clone();
        let font_size = cfg.font_size;
        let font_bold = cfg.font_bold;
        let font_italic = cfg.font_italic;
        let theme = ThemeSettings::from_hex(
            &cfg.panel_bg,
            &cfg.text_color,
            &cfg.selection_color,
            &cfg.marked_color,
            ThemeSettings::default(),
        );
        let dark_theme = ThemeSettings::from_hex(
            &cfg.dark_panel_bg,
            &cfg.dark_text_color,
            &cfg.dark_selection_color,
            &cfg.dark_marked_color,
            ThemeSettings::dark_default(),
        );
        // 套用設定檔中的字型（字型名稱 + 大小 + 粗體）與配色。
        // 只有指定字型時才掃描系統字型，並保留結果給設定畫面沿用。
        let font_list = (!font_family.trim().is_empty()).then(fonts::installed_fonts);
        let font_error = apply_font_settings(
            ctx,
            font_list.as_deref().unwrap_or_default(),
            &font_family,
            font_size,
            font_bold,
            font_italic,
        )
        .err();
        apply_appearance(ctx, cfg.theme, &theme, &dark_theme);
        apply_app_icon(ctx, cfg.app_icon);

        let make_tabs = |tabs_cfg: &[TabConfig],
                         override_path: &Option<PathBuf>,
                         default_path: &str|
         -> Vec<Tab> {
            let mut tabs = if let Some(path) = override_path {
                vec![Tab::new(
                    path,
                    SortColumn::Name,
                    SortOrder::Ascending,
                    String::new(),
                    show_hidden,
                    dirs_first,
                )]
            } else if !prefs.restore_tabs_on_startup {
                let start = if !default_path.trim().is_empty() {
                    PathBuf::from(default_path.trim())
                } else {
                    fallback_dir()
                };
                vec![Tab::new(
                    &start,
                    SortColumn::Name,
                    SortOrder::Ascending,
                    String::new(),
                    show_hidden,
                    dirs_first,
                )]
            } else {
                let mut tabs: Vec<Tab> = tabs_cfg
                    .iter()
                    .map(|c| Tab::from_config(c, show_hidden, dirs_first))
                    .collect();
                if tabs.is_empty() {
                    tabs.push(Tab::new(
                        &fallback_dir(),
                        SortColumn::Name,
                        SortOrder::Ascending,
                        String::new(),
                        show_hidden,
                        dirs_first,
                    ));
                }
                tabs
            };
            // 套用全域排序偏好（資料夾永遠依名稱排序／自然排序）。
            for tab in &mut tabs {
                tab.dirs_sort_by_name = prefs.dirs_sort_by_name;
                tab.natural_sort = prefs.natural_sort;
                if prefs.dirs_sort_by_name || prefs.natural_sort {
                    let _ = tab.reload(show_hidden, dirs_first);
                }
            }
            tabs
        };

        // 套用外部封存工具路徑（供 RAR 壓縮／解壓使用）。
        set_external_archive_tools(ExternalArchiveTools {
            rar_path: prefs.rar_path.clone(),
            unrar_path: prefs.unrar_path.clone(),
        });

        let left_tabs = make_tabs(&cfg.left_tabs, &startup.left, &prefs.default_left_path);
        let right_tabs = make_tabs(&cfg.right_tabs, &startup.right, &prefs.default_right_path);
        let left_active = if startup.left.is_some() || !prefs.restore_tabs_on_startup {
            0
        } else {
            cfg.left_active.min(left_tabs.len() - 1)
        };
        let right_active = if startup.right.is_some() || !prefs.restore_tabs_on_startup {
            0
        } else {
            cfg.right_active.min(right_tabs.len() - 1)
        };

        // 原生選單與系統匣圖示只在真實執行時建立（測試用隔離設定檔時不建立）。
        #[cfg_attr(not(any(target_os = "macos", target_os = "linux")), allow(unused_mut))]
        let mut native_menu_actions: HashMap<String, MenuEntry> = HashMap::new();
        #[cfg(target_os = "macos")]
        let native_menu = if isolated_config {
            None
        } else {
            crate::menu_macos::install(env!("CARGO_PKG_VERSION")).map(|(menu, actions)| {
                native_menu_actions.extend(actions);
                menu
            })
        };
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let tray = if isolated_config || !prefs.show_tray_icon {
            None
        } else {
            crate::tray::install(cfg.app_icon).map(|(tray, actions)| {
                native_menu_actions.extend(actions);
                tray
            })
        };
        #[cfg(target_os = "linux")]
        let (dbus_menu_rx, dbus_menu) = if isolated_config {
            (None, None)
        } else {
            let (tx, rx) = mpsc::channel::<MenuEntry>();
            let repaint = ctx.clone();
            let handle = crate::menu_dbus::start(crate::menu_dbus::EventSink::new(
                tx,
                Some(std::sync::Arc::new(move || repaint.request_repaint())),
            ));
            (Some(rx), Some(handle))
        };
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let native_menu_rx = if isolated_config {
            None
        } else {
            // 設了 handler 後 muda 不再把事件送進 MenuEvent::receiver()，
            // 因此由 handler 轉送到自己的 channel，並要求重繪避免點擊延遲到下一次輸入。
            let (tx, rx) = mpsc::channel::<muda::MenuEvent>();
            let repaint = ctx.clone();
            muda::MenuEvent::set_event_handler(Some(move |event| {
                let _ = tx.send(event);
                repaint.request_repaint();
            }));
            Some(rx)
        };

        let mut app = App {
            panels: [
                Panel {
                    tabs: left_tabs,
                    active: left_active,
                },
                Panel {
                    tabs: right_tabs,
                    active: right_active,
                },
            ],
            active: LEFT,
            cmdline: String::new(),
            cmd_history: cfg.command_history.clone(),
            show_hidden,
            dirs_first,
            modal: None,
            status: tr!("RSCommander 0.13 - F1 Help | Tab switch panel | Insert/Space select")
                .to_string(),
            status_is_error: font_error.is_some(),
            config_path,
            config_fallback,
            space_calc: None,
            config_load_failed,
            drives: platform::drives(),
            icons: IconSet::new_with_theme(ctx, cfg.icon_theme),
            quick_search: String::new(),
            quick_search_at: None,
            last_window_size: Vec2::new(cfg.window_width, cfg.window_height),
            split_layout: None,
            job: None,
            transfer_queue: TransferQueue::new(),
            confirm_close_job: false,
            allow_close_with_job: false,
            clipboard: None,
            quick_view: None,
            lister_windows: Vec::new(),
            next_lister_id: 1,
            font_family,
            font_size,
            font_bold,
            font_italic,
            theme,
            dark_theme,
            theme_mode: cfg.theme,
            icon_theme: cfg.icon_theme,
            app_icon: cfg.app_icon,
            language: cfg.language,
            prefs,
            font_list,
            keymap: Keymap::with_overrides(
                cfg.keymap_preset,
                cfg.shortcuts
                    .iter()
                    .map(|(id, keys)| (id.as_str(), keys.as_str())),
            ),
            hotlist: cfg.hotlist.clone(),
            remote_profiles: cfg.remote_profiles.clone(),
            remote_sessions: HashMap::new(),
            next_remote_session_id: 1,
            remote_tasks: Vec::new(),
            repaint_ctx: None,
            panel_view_modes: [cfg.left_view_mode, cfg.right_view_mode],
            thumbnails: ThumbnailCache::new(),
            focus_path_input: None,
            pending_outcome: None,
            pending_inline_rename: None,
            inline_rename: None,
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            tray,
            native_menu_actions,
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            native_menu_rx,
            #[cfg(target_os = "macos")]
            native_menu,
            #[cfg(target_os = "linux")]
            dbus_menu_rx,
            #[cfg(target_os = "linux")]
            dbus_menu,
        };
        // 字型套用失敗（例如字型已被移除）時在狀態列說明，並沿用內建字型。
        if let Some(err) = font_error {
            app.status = format!("{} | {}", app.status, err);
        }
        app
    }

    fn build_config(&self) -> Config {
        let left = &self.panels[LEFT];
        let right = &self.panels[RIGHT];
        Config {
            show_hidden: self.show_hidden,
            dirs_first: self.dirs_first,
            dirs_sort_by_name: self.prefs.dirs_sort_by_name,
            natural_sort: self.prefs.natural_sort,
            left_tabs: left.tabs.iter().map(Tab::to_config).collect(),
            right_tabs: right.tabs.iter().map(Tab::to_config).collect(),
            left_active: left.active,
            right_active: right.active,
            command_history: self.cmd_history.clone(),
            command_history_limit: self.prefs.command_history_limit,
            window_width: self.last_window_size.x,
            window_height: self.last_window_size.y,
            restore_tabs_on_startup: self.prefs.restore_tabs_on_startup,
            default_left_path: self.prefs.default_left_path.clone(),
            default_right_path: self.prefs.default_right_path.clone(),
            save_on_exit: self.prefs.save_on_exit,
            show_toolbar: self.prefs.show_toolbar,
            show_menubar: self.prefs.show_menubar,
            show_tray_icon: self.prefs.show_tray_icon,
            show_drive_bar: self.prefs.show_drive_bar,
            show_command_line: self.prefs.show_command_line,
            show_function_bar: self.prefs.show_function_bar,
            hide_single_tab: self.prefs.hide_single_tab,
            size_format: self.prefs.size_format,
            date_format: self.prefs.date_format,
            show_col_ext: self.prefs.show_col_ext,
            show_col_size: self.prefs.show_col_size,
            show_col_date: self.prefs.show_col_date,
            show_col_attr: self.prefs.show_col_attr,
            column_order: self.prefs.column_order.clone(),
            col_width_ext: self.prefs.col_width_ext,
            col_width_size: self.prefs.col_width_size,
            col_width_date: self.prefs.col_width_date,
            col_width_attr: self.prefs.col_width_attr,
            left_view_mode: self.panel_view_modes[LEFT],
            right_view_mode: self.panel_view_modes[RIGHT],
            panel_split_ratio: self.prefs.panel_split_ratio,
            hidden_toolbar_buttons: self.prefs.hidden_toolbar_buttons.clone(),
            row_density: self.prefs.row_density,
            font_family: self.font_family.clone(),
            font_size: self.font_size,
            font_bold: self.font_bold,
            font_italic: self.font_italic,
            panel_bg: color_to_hex(self.theme.panel_bg),
            text_color: color_to_hex(self.theme.text),
            selection_color: color_to_hex(self.theme.selection),
            marked_color: color_to_hex(self.theme.marked),
            dark_panel_bg: color_to_hex(self.dark_theme.panel_bg),
            dark_text_color: color_to_hex(self.dark_theme.text),
            dark_selection_color: color_to_hex(self.dark_theme.selection),
            dark_marked_color: color_to_hex(self.dark_theme.marked),
            striped_rows: self.prefs.striped_rows,
            show_file_icons: self.prefs.show_file_icons,
            theme: self.theme_mode,
            icon_theme: self.icon_theme,
            app_icon: self.app_icon,
            language: self.language,
            delete_to_trash: self.prefs.delete_to_trash,
            confirm_delete: self.prefs.confirm_delete,
            default_conflict_policy: self.prefs.default_conflict_policy,
            confirm_transfer: self.prefs.confirm_transfer,
            single_click_open: self.prefs.single_click_open,
            slow_click_rename: self.prefs.slow_click_rename,
            right_click_select: self.prefs.right_click_select,
            external_editor: self.prefs.external_editor.clone(),
            external_terminal: self.prefs.external_terminal.clone(),
            viewer_word_wrap: self.prefs.viewer_word_wrap,
            viewer_font_size: self.prefs.viewer_font_size,
            viewer_tab_width: self.prefs.viewer_tab_width,
            quick_view_markdown: self.prefs.quick_view_markdown,
            viewer_max_mb: self.prefs.viewer_max_mb,
            default_pack_format: self.prefs.default_pack_format,
            zip_compress_default: self.prefs.zip_compress_default,
            archive_open_action: self.prefs.archive_open_action,
            extract_to_subfolder: self.prefs.extract_to_subfolder,
            rar_path: self.prefs.rar_path.clone(),
            unrar_path: self.prefs.unrar_path.clone(),
            keymap_preset: self.keymap.preset(),
            shortcuts: self.keymap.overrides(),
            hotlist: self.hotlist.clone(),
            remote_profiles: self.remote_profiles.clone(),
        }
    }

    /// 取得目前生效的面板檢視模式（設定對話框開啟中優先預覽編輯中的值）。
    fn effective_view_mode(&self, panel: usize) -> ViewMode {
        match &self.modal {
            Some(Modal::Settings(dialog)) => {
                if panel == LEFT {
                    dialog.settings.prefs.left_view_mode
                } else {
                    dialog.settings.prefs.right_view_mode
                }
            }
            _ => self.panel_view_modes[panel],
        }
    }

    /// 取得目前生效的偏好設定：設定對話框開啟中優先使用編輯中的值以提供即時預覽。
    fn effective_prefs(&self) -> &AppPrefs {
        match &self.modal {
            Some(Modal::Settings(dialog)) => &dialog.settings.prefs,
            _ => &self.prefs,
        }
    }

    /// 取得目前外觀下的標記選取檔文字色（支援設定畫面即時預覽）。
    fn effective_marked_color(&self) -> Color32 {
        let (light, dark) = match &self.modal {
            Some(Modal::Settings(dialog)) => (&dialog.settings.theme, &dialog.settings.dark_theme),
            _ => (&self.theme, &self.dark_theme),
        };
        if skin::is_dark() {
            dark.marked
        } else {
            light.marked
        }
    }

    /// 將全域排序偏好同步到所有分頁。
    fn sync_tab_sort_prefs(&mut self) {
        let dirs_sort_by_name = self.prefs.dirs_sort_by_name;
        let natural_sort = self.prefs.natural_sort;
        for panel in &mut self.panels {
            for tab in &mut panel.tabs {
                tab.dirs_sort_by_name = dirs_sort_by_name;
                tab.natural_sort = natural_sort;
            }
        }
    }

    /// 立刻把目前的設定寫回設定檔（設定畫面確定後呼叫）。
    fn save_config(&mut self) -> std::io::Result<PathBuf> {
        let cfg = self.build_config();
        if self.config_fallback {
            cfg.save(&self.config_path)
        } else {
            cfg.save_exact(&self.config_path)?;
            Ok(self.config_path.clone())
        }
    }

    pub fn active_path(&self) -> PathBuf {
        self.panels[self.active].active_tab().path.clone()
    }

    fn set_status(&mut self, text: impl Into<String>) {
        self.status = text.into();
        self.status_is_error = false;
    }

    fn set_error(&mut self, text: impl Into<String>) {
        self.status = text.into();
        self.status_is_error = true;
    }

    fn show_message(&mut self, title: impl Into<String>, text: impl Into<String>) {
        self.modal = Some(Modal::Message(MessageDialog {
            title: title.into(),
            text: text.into(),
        }));
    }

    fn fail(&mut self, title: impl Into<String>, err: impl std::fmt::Display) {
        self.show_message(title, err.to_string());
    }

    // ------------------------------------------------------------------
    // Navigation / panel operations
    // ------------------------------------------------------------------

    fn navigate_panel(&mut self, panel: usize, path: &Path) {
        let show_hidden = self.show_hidden;
        let dirs_first = self.dirs_first;
        let result = self.panels[panel]
            .active_tab_mut()
            .navigate(path, show_hidden, dirs_first);
        match result {
            Ok(()) => self.set_status(tr!(
                "Folder: {}",
                display_path(&self.panels[panel].active_tab().path)
            )),
            Err(err) => {
                if panel == self.active {
                    self.panels[panel].active_tab_mut().path_input =
                        self.panels[panel].active_tab().display_path();
                }
                self.set_error(tr!("Cannot open folder: {}", err));
            }
        }
    }

    fn go_up_panel(&mut self, panel: usize) {
        if let Some(remote) = self.panels[panel].active_tab().remote_location().cloned() {
            if let Some(parent) = parent_remote_path(&remote.remote_dir) {
                self.spawn_remote_list_dir(panel, remote, parent, true, None, None, None);
            } else {
                self.set_status(tr!(
                    "Already at remote root (/). Click Disconnect to return to local folder."
                ));
            }
            return;
        }
        let show_hidden = self.show_hidden;
        let dirs_first = self.dirs_first;
        let result = self.panels[panel]
            .active_tab_mut()
            .go_up(show_hidden, dirs_first);
        if let Err(err) = result {
            self.set_error(tr!("Cannot go up: {}", err));
        }
    }

    fn go_back_panel(&mut self, panel: usize) {
        if let Some(target) = self.panels[panel].active_tab().peek_back_remote() {
            let remote_dir = target.remote_dir.clone();
            self.spawn_remote_list_dir(panel, target, remote_dir, false, Some(false), None, None);
            return;
        }
        let show_hidden = self.show_hidden;
        let dirs_first = self.dirs_first;
        let result = self.panels[panel]
            .active_tab_mut()
            .go_back(show_hidden, dirs_first);
        if let Err(err) = result {
            self.set_error(tr!("Cannot go back: {}", err));
        }
    }

    fn go_forward_panel(&mut self, panel: usize) {
        if let Some(target) = self.panels[panel].active_tab().peek_forward_remote() {
            let remote_dir = target.remote_dir.clone();
            self.spawn_remote_list_dir(panel, target, remote_dir, false, Some(true), None, None);
            return;
        }
        let show_hidden = self.show_hidden;
        let dirs_first = self.dirs_first;
        let result = self.panels[panel]
            .active_tab_mut()
            .go_forward(show_hidden, dirs_first);
        if let Err(err) = result {
            self.set_error(tr!("Cannot go forward: {}", err));
        }
    }

    fn refresh_panel(&mut self, panel: usize) {
        if let Some(remote) = self.panels[panel].active_tab().remote_location().cloned() {
            let dir = remote.remote_dir.clone();
            self.spawn_remote_list_dir(panel, remote, dir, false, None, None, None);
            return;
        }
        let show_hidden = self.show_hidden;
        let dirs_first = self.dirs_first;
        let tab = self.panels[panel].active_tab_mut();
        if let Err(err) = tab.reload(show_hidden, dirs_first) {
            // The current folder may have been deleted/renamed: walk up to the
            // nearest ancestor that still exists.
            // 瀏覽封存檔時 tab.path 已是封存檔所在資料夾，先試它本身再往上。
            let mut moved = false;
            let mut target = if tab.is_archive() {
                Some(tab.path.clone())
            } else {
                tab.path.parent().map(Path::to_path_buf)
            };
            while let Some(candidate) = target {
                if tab.navigate(&candidate, show_hidden, dirs_first).is_ok() {
                    moved = true;
                    break;
                }
                target = candidate.parent().map(Path::to_path_buf);
            }
            if !moved {
                tab.error = Some(err.to_string());
            }
        }
    }

    fn refresh_active_panel(&mut self) {
        // F2 也會結束 Mark newer, hide same 的比較檢視（兩個面板一起恢復）。
        if self.panels[LEFT].active_tab().in_comparison()
            || self.panels[RIGHT].active_tab().in_comparison()
        {
            self.clear_comparison_view();
            self.set_status(tr!("Refreshed (comparison view closed)"));
            return;
        }
        // F2 也會退出 Find Files 的搜尋結果清單檢視，回到搜尋根目錄。
        if self.panels[self.active].active_tab().in_search_feed() {
            let show_hidden = self.show_hidden;
            let dirs_first = self.dirs_first;
            match self.panels[self.active]
                .active_tab_mut()
                .clear_search_feed(show_hidden, dirs_first)
            {
                Ok(()) => self.set_status(tr!("Refreshed (search results closed)")),
                Err(err) => self.fail(tr!("Cannot open folder"), err),
            }
            return;
        }
        self.refresh_panel(self.active);
        self.set_status(tr!("Refreshed"));
    }

    /// 結束比較檢視並重新讀取兩個面板。
    fn clear_comparison_view(&mut self) {
        for panel in [LEFT, RIGHT] {
            self.panels[panel].active_tab_mut().comparison = None;
        }
        self.refresh_both_active_panels();
    }

    fn refresh_both_active_panels(&mut self) {
        self.refresh_panel(LEFT);
        self.refresh_panel(RIGHT);
    }

    fn switch_active_panel(&mut self) {
        self.active = 1 - self.active;
    }

    fn new_tab_panel(&mut self, panel: usize, activate: bool, path: Option<PathBuf>) {
        let show_hidden = self.show_hidden;
        let dirs_first = self.dirs_first;
        let (col, order, filter, source_archive, source_path) = {
            let source = self.panels[panel].active_tab();
            (
                source.sort_column,
                source.sort_order,
                source.filter.clone(),
                source.archive.clone(),
                source.path.clone(),
            )
        };
        let mut tab = if let Some(target_path) = path {
            Tab::new(&target_path, col, order, filter, show_hidden, dirs_first)
        } else if let Some(arch) = source_archive {
            Tab::from_archive(
                &arch.zip_path,
                &arch.inner_dir,
                col,
                order,
                filter,
                show_hidden,
                dirs_first,
            )
        } else {
            Tab::new(&source_path, col, order, filter, show_hidden, dirs_first)
        };
        tab.dirs_sort_by_name = self.prefs.dirs_sort_by_name;
        tab.natural_sort = self.prefs.natural_sort;
        if tab.dirs_sort_by_name || tab.natural_sort {
            let _ = tab.reload(show_hidden, dirs_first);
        }
        self.panels[panel].new_tab(tab, activate);
        if activate {
            self.active = panel;
        }
    }

    fn new_archive_tab_panel(
        &mut self,
        panel: usize,
        zip_path: &Path,
        inner_dir: &str,
        activate: bool,
    ) {
        if needs_archive_password(zip_path, &[]) {
            self.ask_archive_password(
                zip_path,
                AfterPassword::Open {
                    panel,
                    inner_dir: inner_dir.to_string(),
                    new_tab: Some(activate),
                },
            );
            return;
        }
        let show_hidden = self.show_hidden;
        let dirs_first = self.dirs_first;
        let (col, order, filter) = {
            let source = self.panels[panel].active_tab();
            (source.sort_column, source.sort_order, source.filter.clone())
        };
        let tab = Tab::from_archive(
            zip_path,
            inner_dir,
            col,
            order,
            filter,
            show_hidden,
            dirs_first,
        );
        self.panels[panel].new_tab(tab, activate);
        if activate {
            self.active = panel;
        }
    }

    fn open_archive_panel(&mut self, panel: usize, zip_path: &Path, inner_dir: &str) {
        let show_hidden = self.show_hidden;
        let dirs_first = self.dirs_first;
        let result = self.panels[panel].active_tab_mut().open_archive(
            zip_path,
            inner_dir,
            show_hidden,
            dirs_first,
        );
        match result {
            Ok(()) => self.set_status(tr!(
                "Archive: {}",
                self.panels[panel].active_tab().display_path()
            )),
            Err(err)
                if err.kind() == std::io::ErrorKind::PermissionDenied
                    && needs_archive_password(zip_path, &[]) =>
            {
                self.ask_archive_password(
                    zip_path,
                    AfterPassword::Open {
                        panel,
                        inner_dir: inner_dir.to_string(),
                        new_tab: None,
                    },
                );
            }
            Err(err) => self.set_error(tr!("Cannot open archive: {}", err)),
        }
    }

    fn ask_archive_password(&mut self, zip_path: &Path, next: AfterPassword) {
        self.modal = Some(Modal::ArchivePassword(ArchivePasswordDialog {
            zip_path: zip_path.to_path_buf(),
            next,
            password: String::new(),
            error: None,
            focus: true,
        }));
    }

    fn view_archive_entry(&mut self, zip_path: &Path, entry: &FileEntry) {
        let Some(inner) = inner_path_from_entry(zip_path, &entry.path) else {
            self.set_error(tr!("Cannot resolve archive entry."));
            return;
        };
        if inner.is_empty() {
            return;
        }
        if needs_archive_password(zip_path, std::slice::from_ref(&inner)) {
            self.ask_archive_password(
                zip_path,
                AfterPassword::View {
                    inner_path: inner,
                    display_name: entry.name.clone(),
                },
            );
            return;
        }
        self.open_lister_archive_entry(zip_path.to_path_buf(), inner, entry.name.clone());
    }

    /// 開啟或聚焦檢視磁碟檔案的獨立 Lister 視窗。
    fn open_lister_file(&mut self, path: PathBuf) {
        let display = display_path(&path);
        if let Some(existing) = self
            .lister_windows
            .iter_mut()
            .find(|w| w.matches_file(&path))
        {
            existing.request_reload_and_focus();
        } else if !self.push_lister_window(ListerSource::File(path), false) {
            return;
        }
        self.set_status(tr!("Viewing: {}", display));
    }

    /// 開啟或聚焦檢視 ZIP 封存內項目的獨立 Lister 視窗。
    fn open_lister_archive_entry(
        &mut self,
        zip_path: PathBuf,
        inner_path: String,
        display_name: String,
    ) {
        let status = tr!("Viewing: {}", display_name);
        if let Some(existing) = self
            .lister_windows
            .iter_mut()
            .find(|w| w.matches_archive_entry(&zip_path, &inner_path))
        {
            existing.request_reload_and_focus();
        } else if !self.push_lister_window(
            ListerSource::ArchiveEntry {
                zip_path,
                inner_path,
                display_name,
            },
            false,
        ) {
            return;
        }
        self.set_status(status);
    }

    /// 將內嵌 Quick View 彈出為跟隨游標的獨立視窗（若已存在則直接聚焦）。
    fn pop_out_quick_view(&mut self) {
        if let Some(existing) = self.lister_windows.iter_mut().find(|w| w.follow_cursor) {
            existing.request_focus();
        } else {
            let source = ListerSource::Snapshot {
                title_name: String::new(),
                subtitle: String::new(),
            };
            // 達到視窗上限時保留內嵌 Quick View，不讓使用者失去預覽。
            if !self.push_lister_window(source, true) {
                return;
            }
        }
        self.quick_view = None;
        self.set_status(tr!("Quick View detached to its own window"));
    }

    /// 新增獨立 Lister 視窗；達到上限時回報錯誤並回傳 `false`。
    fn push_lister_window(&mut self, source: ListerSource, follow_cursor: bool) -> bool {
        if self.lister_windows.len() >= MAX_LISTER_WINDOWS {
            self.set_error(tr!(
                "Too many viewer windows open (limit: {}). Close one first.",
                MAX_LISTER_WINDOWS
            ));
            return false;
        }
        let id = self.next_lister_id;
        self.next_lister_id = self.next_lister_id.saturating_add(1);
        let word_wrap = self.effective_prefs().viewer_word_wrap;
        self.lister_windows
            .push(ListerWindow::new(id, source, follow_cursor, word_wrap));
        true
    }

    /// 繪製並同步所有已開啟的獨立 Lister／Quick View 視窗。
    fn render_lister_windows(&mut self, ctx: &egui::Context) {
        if self.lister_windows.is_empty() {
            return;
        }
        let cfg = ListerRenderConfig::from_prefs(self.effective_prefs());
        let active_tab = self.panels[self.active].active_tab();
        self.lister_windows
            .retain_mut(|window| window.show(ctx, active_tab, cfg));
    }

    fn close_tab_panel(&mut self, panel: usize, index: usize) {
        if self.panels[panel].tabs.len() <= 1 {
            self.set_error(tr!("At least one tab must remain open."));
            return;
        }
        self.panels[panel].close_tab(index);
        self.prune_unused_remote_sessions();
    }

    fn swap_dirs(&mut self) {
        self.quick_view = None;
        let active = self.active;
        let other = 1 - active;
        let idx_a = self.panels[active]
            .active
            .min(self.panels[active].tabs.len().saturating_sub(1));
        let idx_b = self.panels[other]
            .active
            .min(self.panels[other].tabs.len().saturating_sub(1));
        let tab_a = self.panels[active].tabs.remove(idx_a);
        let tab_b = self.panels[other].tabs.remove(idx_b);
        self.panels[active].tabs.insert(idx_a, tab_b);
        self.panels[other].tabs.insert(idx_b, tab_a);
        self.panels[active].active = idx_a.min(self.panels[active].tabs.len() - 1);
        self.panels[other].active = idx_b.min(self.panels[other].tabs.len() - 1);
        self.panels[active].active_tab_mut().restore_scroll_offset();
        self.panels[other].active_tab_mut().restore_scroll_offset();
    }

    fn swap_panels(&mut self) {
        self.quick_view = None;
        self.panels.swap(0, 1);
        self.active = 1 - self.active;
        self.panels[LEFT].active_tab_mut().restore_scroll_offset();
        self.panels[RIGHT].active_tab_mut().restore_scroll_offset();
    }

    fn sort_active(&mut self, column: SortColumn) {
        let show_hidden = self.show_hidden;
        let dirs_first = self.dirs_first;
        self.panels[self.active]
            .active_tab_mut()
            .sort_by(column, show_hidden, dirs_first);
    }

    // ------------------------------------------------------------------
    // Cursor actions
    // ------------------------------------------------------------------

    fn open_cursor(&mut self, new_tab: bool, via_shell: bool) {
        let active = self.active;
        let (entry, archive) = {
            let tab = self.panels[active].active_tab();
            (tab.cursor_entry().cloned(), tab.archive.clone())
        };
        let Some(entry) = entry else { return };
        if entry.is_parent() {
            self.go_up_panel(active);
            return;
        }
        if entry.is_dir_like() {
            if let Some(arch) = archive {
                if let Some(inner) = inner_path_from_entry(&arch.zip_path, &entry.path) {
                    let inner_dir = format!("{}/", inner.trim_matches('/'));
                    if new_tab {
                        self.new_archive_tab_panel(active, &arch.zip_path, &inner_dir, true);
                    } else {
                        self.open_archive_panel(active, &arch.zip_path, &inner_dir);
                    }
                }
            } else if new_tab {
                self.new_tab_panel(active, true, Some(entry.path.clone()));
            } else {
                self.navigate_panel(active, &entry.path);
            }
        } else if let Some(arch) = archive {
            self.view_archive_entry(&arch.zip_path, &entry);
        } else if is_archive_file(&entry.path) && !via_shell {
            match self.prefs.archive_open_action {
                ArchiveOpenAction::Browse => {
                    if new_tab {
                        self.new_archive_tab_panel(active, &entry.path, "", true);
                    } else {
                        self.open_archive_panel(active, &entry.path, "");
                    }
                }
                ArchiveOpenAction::Extract => {
                    self.start_extract_zip_file(self.prefs.extract_to_subfolder);
                }
                ArchiveOpenAction::SystemOpen => match platform::open_file(&entry.path) {
                    Ok(()) => self.set_status(tr!("Opened: {}", entry.name)),
                    Err(err) => self.set_error(tr!("Cannot open {}: {}", entry.name, err)),
                },
            }
        } else {
            match platform::open_file(&entry.path) {
                Ok(()) => self.set_status(tr!("Opened: {}", entry.name)),
                Err(err) => self.set_error(tr!("Cannot open {}: {}", entry.name, err)),
            }
        }
    }

    fn activate_row(&mut self, panel: usize, idx: usize) {
        self.active = panel;
        let (entry, archive, remote) = {
            let tab = self.panels[panel].active_tab();
            (
                tab.entries.get(idx).cloned(),
                tab.archive.clone(),
                tab.remote.clone(),
            )
        };
        let Some(entry) = entry else { return };
        if entry.is_parent() {
            self.go_up_panel(panel);
        } else if let Some(rem) = remote {
            if entry.is_dir_like() {
                let target_dir = join_remote_path(&rem.remote_dir, &entry.name);
                self.spawn_remote_list_dir(panel, rem, target_dir, true, None, None, None);
            } else {
                self.spawn_remote_view_file(&rem, &entry);
            }
        } else if entry.is_dir_like() {
            if let Some(arch) = archive {
                if let Some(inner) = inner_path_from_entry(&arch.zip_path, &entry.path) {
                    let inner_dir = format!("{}/", inner.trim_matches('/'));
                    self.open_archive_panel(panel, &arch.zip_path, &inner_dir);
                }
            } else {
                self.navigate_panel(panel, &entry.path);
            }
        } else if let Some(arch) = archive {
            self.view_archive_entry(&arch.zip_path, &entry);
        } else if is_archive_file(&entry.path) {
            match self.prefs.archive_open_action {
                ArchiveOpenAction::Browse => self.open_archive_panel(panel, &entry.path, ""),
                ArchiveOpenAction::Extract => {
                    self.panels[panel].active_tab_mut().set_cursor(idx);
                    self.start_extract_zip_file(self.prefs.extract_to_subfolder);
                }
                ArchiveOpenAction::SystemOpen => match platform::open_file(&entry.path) {
                    Ok(()) => self.set_status(tr!("Opened: {}", entry.name)),
                    Err(err) => self.set_error(tr!("Cannot open {}: {}", entry.name, err)),
                },
            }
        } else {
            match platform::open_file(&entry.path) {
                Ok(()) => self.set_status(tr!("Opened: {}", entry.name)),
                Err(err) => self.set_error(tr!("Cannot open {}: {}", entry.name, err)),
            }
        }
    }

    fn toggle_select_cursor(&mut self) {
        let active = self.active;
        let cursor = self.panels[active].active_tab().cursor;
        let changed = self.panels[active].active_tab_mut().toggle_select(cursor);
        if changed.is_some() {
            self.panels[active].active_tab_mut().move_cursor(1);
        }
    }

    fn view_cursor(&mut self) {
        let active = self.active;
        let entry = self.panels[active].active_tab().cursor_entry().cloned();
        let Some(entry) = entry else { return };
        if entry.is_parent() {
            self.set_status(tr!(
                "The .. entry is a folder; press Enter to open its parent."
            ));
            return;
        }
        if entry.is_dir_like() {
            self.show_message(
                tr!("View"),
                tr!("This is a folder. Enter opens it, F3 views files."),
            );
            return;
        }
        let (archive, remote) = {
            let tab = self.panels[active].active_tab();
            (tab.archive.clone(), tab.remote.clone())
        };
        if let Some(rem) = remote {
            self.spawn_remote_view_file(&rem, &entry);
            return;
        }
        if let Some(arch) = archive {
            self.view_archive_entry(&arch.zip_path, &entry);
            return;
        }
        self.open_lister_file(entry.path);
    }

    fn edit_cursor(&mut self) {
        let active = self.active;
        let entry = self.panels[active].active_tab().cursor_entry().cloned();
        let Some(entry) = entry else { return };
        if entry.is_dir_like() {
            self.set_error(tr!("Folders cannot be edited."));
            return;
        }
        if self.panels[active].active_tab().is_archive() {
            self.set_error(tr!(
                "Editing files inside archives is not supported. Extract them with F5 first."
            ));
            return;
        }
        if self.panels[active].active_tab().is_remote() {
            self.set_error(tr!(
                "Editing remote files directly is not supported. Download them with F5 first."
            ));
            return;
        }
        match platform::edit_file_with(&entry.path, &self.prefs.external_editor) {
            Ok(()) => self.set_status(tr!("Editing: {}", entry.name)),
            Err(err) => self.set_error(tr!("Cannot start the text editor: {}", err)),
        }
    }

    fn show_properties(&mut self) {
        let active = self.active;
        let entry = self.panels[active].active_tab().cursor_entry().cloned();
        let Some(entry) = entry else { return };
        let mut text = String::new();
        text.push_str(&tr!("Name: {}\n", entry.name));
        text.push_str(&tr!("Path: {}\n", display_path(&entry.path)));
        text.push_str(&tr!(
            "Type: {}\n",
            match entry.kind {
                crate::core::entry::EntryKind::Parent => tr!("Parent folder"),
                crate::core::entry::EntryKind::Directory => tr!("Folder"),
                crate::core::entry::EntryKind::File => tr!("File"),
                crate::core::entry::EntryKind::Symlink => tr!("Link"),
            }
        ));
        if !entry.is_parent() {
            text.push_str(&tr!(
                "Size: {} bytes ({})\n",
                format_size(entry.size),
                format_size_short(entry.size)
            ));
            text.push_str(&tr!("Modified: {}\n", format_datetime(entry.modified)));
            text.push_str(&tr!("Attributes: {}\n", format_attributes(&entry)));
        }
        self.show_message(tr!("Properties - {}", entry.name), text);
    }

    fn calculate_space(&mut self) {
        if self.space_calc.is_some() {
            return;
        }
        let active = self.active;
        if self.panels[active].active_tab().is_remote() {
            self.set_error(tr!(
                "Folder size calculation is not supported on remote connections."
            ));
            return;
        }
        let (targets, archive) = {
            let tab = self.panels[active].active_tab();
            (tab.targets(), tab.archive.clone())
        };
        if targets.is_empty() {
            self.set_error(tr!("No file or folder selected for size calculation."));
            return;
        }
        // 遞迴統計在背景執行緒進行，避免大目錄凍結 UI；完成後由 poll_space_calc 顯示結果。
        let (tx, rx) = mpsc::channel();
        let names = archive
            .as_ref()
            .map(|arch| archive_selection_names(arch, &targets));
        thread::spawn(move || {
            let result = if let (Some(arch), Some(names)) = (archive, names) {
                archive_selection_stats(&arch.zip_path, &names)
                    .map_err(|err| tr!("Cannot read archive: {}", err))
            } else {
                let mut files = 0u64;
                let mut bytes = 0u64;
                for entry in &targets {
                    let (f, b) = ops::directory_stats(&entry.path);
                    files += f;
                    bytes = bytes.saturating_add(b);
                }
                Ok((files, bytes))
            };
            let _ = tx.send(result);
        });
        self.space_calc = Some(rx);
        self.set_status(tr!("Calculating..."));
    }

    fn poll_space_calc(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.space_calc else {
            return;
        };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(100));
                return;
            }
            Err(mpsc::TryRecvError::Disconnected) => Err(tr!("Calculation failed.").to_string()),
        };
        self.space_calc = None;
        self.set_status("");
        match result {
            Ok((files, bytes)) => self.show_message(
                tr!("Calculate occupied space"),
                tr!(
                    "Files: {}\nTotal bytes: {}\nApproximately: {}",
                    files,
                    format_size(bytes),
                    format_size_short(bytes)
                ),
            ),
            Err(err) => self.set_error(err),
        }
    }

    // ------------------------------------------------------------------
    // Operation dialogs
    // ------------------------------------------------------------------

    fn ensure_not_busy(&mut self) -> bool {
        if self.job.is_some() {
            self.set_error(tr!(
                "A file operation is already running. Wait or cancel it first."
            ));
            false
        } else {
            true
        }
    }

    fn start_copy(&mut self) {
        if !self.ensure_not_busy() {
            return;
        }
        let active = self.active;
        let other = 1 - active;
        let (archive, src_remote, targets) = {
            let tab = self.panels[active].active_tab();
            (tab.archive.clone(), tab.remote.clone(), tab.targets())
        };
        let dst_remote = self.panels[other].active_tab().remote_location().cloned();
        let dst_archive = self.panels[other].active_tab().is_archive();

        // 遠端面板 -> 本機面板：下載（支援前景與背景佇列）。
        if let Some(rem) = src_remote {
            if dst_remote.is_some() || dst_archive {
                self.set_error(tr!(
                    "Remote downloads require a local filesystem folder in the other panel."
                ));
                return;
            }
            if targets.is_empty() {
                self.set_error(tr!("No file or folder selected to download."));
                return;
            }
            let Some(session) = self.remote_sessions.get(&rem.session_id) else {
                self.set_error(tr!("Remote session is no longer connected."));
                return;
            };
            let items: Vec<RemoteItem> = targets
                .into_iter()
                .map(|e| {
                    let is_dir = e.is_dir();
                    RemoteItem {
                        remote_path: join_remote_path(&rem.remote_dir, &e.name),
                        name: e.name,
                        is_dir,
                        size: e.size,
                        modified: e.modified,
                    }
                })
                .collect();
            let dest = self.panels[other].active_tab().path.clone();
            self.modal = Some(Modal::RemoteTransfer(RemoteTransferDialog {
                panel: active,
                direction: RemoteTransferDirection::Download {
                    spec: session.spec().clone(),
                    items,
                    base_local_dir: dest.clone(),
                },
                target_input: display_path(&dest),
                overwrite_existing: !matches!(
                    self.prefs.default_conflict_policy,
                    DefaultConflictPolicy::Skip
                ),
                error: None,
            }));
            return;
        }

        // 本機面板 -> 遠端面板：上傳（支援前景與背景佇列）。
        if let Some(rem) = dst_remote {
            if archive.is_some() {
                self.set_error(tr!(
                    "Uploading directly from an archive is not supported. Extract first."
                ));
                return;
            }
            let sources: Vec<PathBuf> = targets.into_iter().map(|e| e.path).collect();
            if sources.is_empty() {
                self.set_error(tr!("No file or folder selected to upload."));
                return;
            }
            let Some(session) = self.remote_sessions.get(&rem.session_id) else {
                self.set_error(tr!("Remote session is no longer connected."));
                return;
            };
            self.modal = Some(Modal::RemoteTransfer(RemoteTransferDialog {
                panel: active,
                direction: RemoteTransferDirection::Upload {
                    spec: session.spec().clone(),
                    sources,
                    endpoint: rem.endpoint.clone(),
                },
                target_input: rem.remote_dir.clone(),
                overwrite_existing: !matches!(
                    self.prefs.default_conflict_policy,
                    DefaultConflictPolicy::Skip
                ),
                error: None,
            }));
            return;
        }

        if let Some(arch) = archive {
            if targets.is_empty() {
                self.set_error(tr!("No file or folder selected to extract."));
                return;
            }
            let selections = archive_selection_names(&arch, &targets);
            if selections.is_empty() {
                self.set_error(tr!("No archive entries selected to extract."));
                return;
            }
            let base_dir = self.panels[active].active_tab().path.clone();
            let mut dest = self.panels[1 - active].active_tab().path.clone();
            if self.prefs.extract_to_subfolder
                && let Some(stem) = archive_folder_stem(&arch.zip_path)
            {
                dest = dest.join(stem);
            }
            let ask_password = needs_archive_password(&arch.zip_path, &selections);
            self.modal = Some(Modal::Extract(ExtractDialog {
                panel: active,
                zip_path: arch.zip_path,
                selections,
                base_dir,
                dest_dir: display_path(&dest),
                conflicts: None,
                overwrite_flags: Vec::new(),
                error: None,
                queue_in_background: false,
                ask_password,
                password: String::new(),
            }));
            return;
        }
        let targets: Vec<PathBuf> = targets.into_iter().map(|e| e.path).collect();
        if targets.is_empty() {
            self.set_error(tr!("No file or folder selected to copy."));
            return;
        }
        let base_dir = self.panels[active].active_tab().path.clone();
        let dest = self.panels[1 - active].active_tab().path.clone();
        // 若使用者關閉「複製／移動前確認」，且目標無需詢問衝突，直接開始傳輸。
        if !self.prefs.confirm_transfer && !same_path(&base_dir, &dest) {
            let conflicts = ops::collect_conflicts(&targets, &dest);
            let auto_policy = match self.prefs.default_conflict_policy {
                DefaultConflictPolicy::Overwrite => Some(ConflictPolicy::Overwrite),
                DefaultConflictPolicy::Skip => Some(ConflictPolicy::Skip),
                DefaultConflictPolicy::Ask => {
                    conflicts.is_empty().then_some(ConflictPolicy::Overwrite)
                }
            };
            if let Some(policy) = auto_policy {
                self.pending_outcome = Some(Outcome::Transfer {
                    kind: TransferKind::Copy,
                    panel: active,
                    sources: targets,
                    dest_dir: dest,
                    policy,
                    cut_after_success: false,
                    rename_to: None,
                    enqueue: false,
                });
                return;
            }
        }
        self.modal = Some(Modal::Transfer(TransferDialog {
            kind: TransferKind::Copy,
            panel: active,
            sources: targets,
            base_dir,
            dest_dir: display_path(&dest),
            conflicts: None,
            overwrite_flags: Vec::new(),
            error: None,
            cut_after_success: false,
            rename_to: None,
            queue_in_background: false,
        }));
    }

    /// Shift+F5：同目錄複製改名。
    /// 單選項目時，對話框的目標欄位改為「新名稱」（預設 `<原名> - Copy`），
    /// 複製到來源所在資料夾；多選時沿用一般複製對話框，目標欄位是資料夾
    /// （預設同目錄，需改成其他資料夾才能複製，否則 validate_copy 會拒絕相同路徑）。
    fn start_copy_in_place(&mut self) {
        if !self.ensure_not_busy() {
            return;
        }
        let active = self.active;
        let (archive, targets, base_dir) = {
            let tab = self.panels[active].active_tab();
            (tab.is_archive(), tab.targets(), tab.path.clone())
        };
        if archive {
            self.set_error(tr!(
                "Copying with rename inside an archive is not supported. Extract first."
            ));
            return;
        }
        if self.panels[active].active_tab().is_remote() {
            self.set_error(tr!(
                "Copying in place is not supported on remote connections."
            ));
            return;
        }
        if targets.is_empty() {
            self.set_error(tr!("No file or folder selected to copy."));
            return;
        }
        let sources: Vec<PathBuf> = targets.into_iter().map(|e| e.path).collect();
        // 只有單選時才提供改名；多選時欄位仍解讀為目標資料夾。
        let rename_to = if sources.len() == 1 {
            Some(default_copy_name(&sources[0]))
        } else {
            None
        };
        self.modal = Some(Modal::Transfer(TransferDialog {
            kind: TransferKind::Copy,
            panel: active,
            sources,
            dest_dir: display_path(&base_dir),
            base_dir,
            conflicts: None,
            overwrite_flags: Vec::new(),
            error: None,
            cut_after_success: false,
            rename_to,
            queue_in_background: false,
        }));
    }

    fn start_pack(&mut self) {
        if !self.ensure_not_busy() {
            return;
        }
        let active = self.active;
        if self.panels[active].active_tab().is_archive() {
            self.set_error(tr!("Packing is not supported from inside an archive."));
            return;
        }
        if self.panels[active].active_tab().is_remote() {
            self.set_error(tr!(
                "Packing is not supported on remote connections. Download files first."
            ));
            return;
        }
        let targets = self.panels[active].active_tab().targets();
        if targets.is_empty() {
            self.set_error(tr!("No file or folder selected to pack."));
            return;
        }
        let base_dir = self.panels[active].active_tab().path.clone();
        let sources: Vec<PathBuf> = targets.iter().map(|e| e.path.clone()).collect();
        let format = self.prefs.default_pack_format;
        let ext = format.extension();
        let default_name = if targets.len() == 1 {
            let source = &targets[0].path;
            let stem = if format == PackFormat::Zst && !source.is_dir() {
                // 單檔 .zst 慣例保留原副檔名（例如 notes.txt -> notes.txt.zst）。
                source
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "archive".to_string())
            } else if source.is_dir() {
                source
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "archive".to_string())
            } else {
                source
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "archive".to_string())
            };
            let mut candidate = format!("{stem}.{ext}");
            if same_path(source, &base_dir.join(&candidate)) {
                let full = source
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "archive".to_string());
                candidate = format!("{full}.{ext}");
            }
            candidate
        } else {
            format!("archive.{ext}")
        };
        let zip_path = base_dir.join(default_name);
        self.modal = Some(Modal::Pack(PackDialog {
            panel: active,
            sources,
            base_dir,
            zip_path: display_path(&zip_path),
            format,
            compress: self.prefs.zip_compress_default,
            password: String::new(),
            error: None,
        }));
    }

    /// 開啟「建立校驗檔」對話框（支援 SHA-256 / MD5、單一檔或每檔獨立檔）。
    fn start_create_checksum(&mut self) {
        if !self.ensure_not_busy() {
            return;
        }
        let active = self.active;
        if self.panels[active].active_tab().is_archive()
            || self.panels[active].active_tab().is_remote()
        {
            self.set_error(tr!(
                "Checksums are not supported in archives or remote panels."
            ));
            return;
        }
        let targets = self.panels[active].active_tab().targets();
        if targets.is_empty() {
            self.set_error(tr!("No file or folder selected to calculate checksums."));
            return;
        }
        let base_dir = self.panels[active].active_tab().path.clone();
        let sources: Vec<PathBuf> = targets.iter().map(|e| e.path.clone()).collect();
        let algo = ChecksumAlgo::Sha256;
        let output_path = default_checksum_path(&sources, &base_dir, algo);
        self.modal = Some(Modal::CreateChecksum(CreateChecksumDialog {
            panel: active,
            sources,
            base_dir,
            algo,
            output_path: display_path(&output_path),
            separate_per_file: false,
            error: None,
        }));
    }

    /// 驗證目前游標（或單選）指向的 `.sha256` / `.md5` 校驗檔。
    fn start_verify_checksum(&mut self, ctx: &egui::Context) {
        if !self.ensure_not_busy() {
            return;
        }
        let active = self.active;
        if self.panels[active].active_tab().is_archive()
            || self.panels[active].active_tab().is_remote()
        {
            self.set_error(tr!(
                "Checksums are not supported in archives or remote panels."
            ));
            return;
        }
        let targets = self.panels[active].active_tab().targets();
        if targets.len() > 1 {
            self.set_error(tr!("Select only one checksum file to verify."));
            return;
        }
        let Some(entry) = targets.first() else {
            self.set_error(tr!("Select a .sha256 or .md5 checksum file to verify."));
            return;
        };
        if entry.is_dir_like() || !is_checksum_file(&entry.path) {
            self.set_error(tr!("Select a .sha256 or .md5 checksum file to verify."));
            return;
        }
        let path = entry.path.clone();
        self.spawn_verify_checksum_job(ctx, path);
    }

    /// 工具列「Checksum」按鈕：單選／游標為校驗檔時直接驗證，否則開啟建立校驗檔對話框。
    fn start_checksum_smart(&mut self, ctx: &egui::Context) {
        let active = self.active;
        let tab = self.panels[active].active_tab();
        if !tab.is_archive() {
            let targets = tab.targets();
            if targets.len() == 1 && !targets[0].is_dir_like() && is_checksum_file(&targets[0].path)
            {
                self.start_verify_checksum(ctx);
                return;
            }
        }
        self.start_create_checksum();
    }

    /// 取得對面面板可寫入的預設目錄；若對面面板處於壓縮檔或搜尋結果，則退回來源面板目錄。
    fn default_other_panel_dir(&self, active: usize) -> PathBuf {
        let other = 1 - active;
        let other_tab = self.panels[other].active_tab();
        if !other_tab.is_archive() && !other_tab.in_search_feed() {
            other_tab.path.clone()
        } else {
            self.panels[active].active_tab().path.clone()
        }
    }

    /// 開啟「分割檔案」對話框（Total Commander `.001`/`.002`... + `.crc` 格式）。
    fn start_split_file(&mut self) {
        if !self.ensure_not_busy() {
            return;
        }
        let active = self.active;
        if self.panels[active].active_tab().is_archive()
            || self.panels[active].active_tab().is_remote()
        {
            self.set_error(tr!(
                "Splitting files is not supported in archives or remote panels."
            ));
            return;
        }
        let targets = self.panels[active].active_tab().targets();
        if targets.len() > 1 {
            self.set_error(tr!("Select only one file to split."));
            return;
        }
        let Some(entry) = targets.first() else {
            self.set_error(tr!("Select a file to split."));
            return;
        };
        if entry.is_dir_like() {
            self.set_error(tr!("Select a regular file (not a folder) to split."));
            return;
        }
        let source = entry.path.clone();
        let file_size = entry.size;
        let dest_dir = self.default_other_panel_dir(active);
        let base_dir = self.panels[active].active_tab().path.clone();
        self.modal = Some(Modal::Split(SplitDialog {
            panel: active,
            source,
            file_size,
            base_dir,
            dest_dir: display_path(&dest_dir),
            by_parts: false,
            size_input: "100".to_string(),
            size_unit: SplitSizeUnit::Megabytes,
            exact_preset_bytes: None,
            parts_input: "2".to_string(),
            overwrite: false,
            error: None,
        }));
    }

    /// 開啟「合併檔案」對話框（從 `.001`/`.002`... 或 `.crc` 自動偵測分片）。
    fn start_combine_files(&mut self) {
        if !self.ensure_not_busy() {
            return;
        }
        let active = self.active;
        if self.panels[active].active_tab().is_archive()
            || self.panels[active].active_tab().is_remote()
        {
            self.set_error(tr!(
                "Combining files is not supported in archives or remote panels."
            ));
            return;
        }
        let targets = self.panels[active].active_tab().targets();
        if targets.len() > 1 {
            self.set_error(tr!("Select only one .001 or .crc file to combine."));
            return;
        }
        let Some(entry) = targets.first() else {
            self.set_error(tr!("Select a .001 split part or .crc file to combine."));
            return;
        };
        if entry.is_dir_like() || !is_combinable_file(&entry.path) {
            self.set_error(tr!("Select a .001 split part or .crc file to combine."));
            return;
        }
        let plan = match inspect_combine_target(&entry.path) {
            Ok(plan) => plan,
            Err(err) => {
                self.set_error(err.to_string());
                return;
            }
        };
        let dest_dir = self.default_other_panel_dir(active);
        let mut dest_file = dest_dir.join(&plan.suggested_filename);
        if plan.parts.iter().any(|p| p == &dest_file) {
            dest_file = dest_dir.join(format!("{}.combined", plan.suggested_filename));
        }
        let base_dir = self.panels[active].active_tab().path.clone();
        self.modal = Some(Modal::Combine(CombineDialog {
            panel: active,
            plan,
            base_dir,
            target_exists: dest_file.exists(),
            dest_file: display_path(&dest_file),
            overwrite: false,
            error: None,
        }));
    }

    /// 工具列「Split」智慧按鈕：單選／游標為可合併分片或 `.crc` 時開啟合併，否則開啟分割。
    fn start_split_or_combine_smart(&mut self) {
        let active = self.active;
        let tab = self.panels[active].active_tab();
        if !tab.is_archive() {
            let targets = tab.targets();
            if targets.len() == 1
                && !targets[0].is_dir_like()
                && is_combinable_file(&targets[0].path)
            {
                self.start_combine_files();
                return;
            }
        }
        self.start_split_file();
    }

    fn start_move(&mut self, rename_in_place: bool) {
        if !self.ensure_not_busy() {
            return;
        }
        let active = self.active;
        if self.panels[active].active_tab().is_archive() {
            self.set_error(tr!(
                "Moving or renaming inside an archive is not supported. Extract first."
            ));
            return;
        }
        if let Some(rem) = self.panels[active].active_tab().remote_location().cloned() {
            let targets = self.panels[active].active_tab().targets();
            if targets.is_empty() {
                self.set_error(tr!("No file or folder selected to rename."));
                return;
            }
            if !rename_in_place {
                self.set_error(tr!(
                    "Use F5 to download from remote or Shift+F6 to rename on the server."
                ));
                return;
            }
            if targets.len() > 1 {
                self.show_message(
                    tr!("Rename"),
                    tr!("Remote rename supports one item at a time."),
                );
                return;
            }
            self.modal = Some(Modal::RemoteRename(RemoteRenameDialog {
                panel: active,
                location: rem,
                original_name: targets[0].name.clone(),
                new_name: targets[0].name.clone(),
                error: None,
            }));
            return;
        }
        if !rename_in_place && self.panels[1 - active].active_tab().is_remote() {
            self.set_error(tr!("Use F5 to upload local files to the remote server."));
            return;
        }
        let targets = self.panels[active].active_tab().targets();
        if targets.is_empty() {
            self.set_error(tr!("No file or folder selected to move."));
            return;
        }
        if targets.len() > 1 {
            if rename_in_place {
                self.show_message(
                    tr!("Rename"),
                    tr!(
                        "Shift+F6 renames one item at a time. Use Ctrl+M for the multi-rename tool."
                    ),
                );
                return;
            }
            let base_dir = self.panels[active].active_tab().path.clone();
            let dest = self.panels[1 - active].active_tab().path.clone();
            let sources: Vec<PathBuf> = targets.into_iter().map(|e| e.path).collect();
            self.modal = Some(Modal::Transfer(TransferDialog {
                kind: TransferKind::Move,
                panel: active,
                sources,
                base_dir,
                dest_dir: display_path(&dest),
                conflicts: None,
                overwrite_flags: Vec::new(),
                error: None,
                cut_after_success: false,
                rename_to: None,
                queue_in_background: false,
            }));
            return;
        }
        let source = targets[0].path.clone();
        let base_dir = self.panels[active].active_tab().path.clone();
        let default_target = if rename_in_place {
            source.clone()
        } else {
            let name = source
                .file_name()
                .map(|n| n.to_os_string())
                .unwrap_or_default();
            self.panels[1 - active].active_tab().path.join(name)
        };
        self.modal = Some(Modal::Move(MoveDialog {
            panel: active,
            source,
            base_dir,
            target: display_path(&default_target),
            error: None,
            confirm_overwrite: None,
            rename_in_place,
        }));
    }

    fn start_mkdir(&mut self, in_other_panel: bool) {
        if !self.ensure_not_busy() {
            return;
        }
        let active = self.active;
        let target_panel = if in_other_panel { 1 - active } else { active };
        if self.panels[target_panel].active_tab().is_archive() {
            self.set_error(tr!("Creating folders inside an archive is not supported."));
            return;
        }
        if self.panels[target_panel].active_tab().in_search_feed() {
            self.set_error(tr!(
                "This action is not available in search results. Press F2 or Backspace to exit."
            ));
            return;
        }
        if let Some(rem) = self.panels[target_panel]
            .active_tab()
            .remote_location()
            .cloned()
        {
            self.modal = Some(Modal::Mkdir(MkdirDialog {
                panel: target_panel,
                parent: PathBuf::from(format!("{}{}", rem.endpoint, rem.remote_dir)),
                name: tr!("New Folder").to_string(),
                error: None,
                remote: Some(rem),
            }));
            return;
        }
        let parent = if in_other_panel {
            self.panels[1 - active].active_tab().path.clone()
        } else {
            self.panels[active].active_tab().path.clone()
        };
        self.modal = Some(Modal::Mkdir(MkdirDialog {
            panel: active,
            parent,
            name: tr!("New Folder").to_string(),
            error: None,
            remote: None,
        }));
    }

    fn start_new_file(&mut self) {
        if !self.ensure_not_busy() {
            return;
        }
        let active = self.active;
        if self.panels[active].active_tab().is_archive() {
            self.set_error(tr!("Creating files inside an archive is not supported."));
            return;
        }
        if self.panels[active].active_tab().is_remote() {
            self.set_error(tr!(
                "Creating empty files directly on remote servers is not supported."
            ));
            return;
        }
        if self.panels[active].active_tab().in_search_feed() {
            self.set_error(tr!(
                "This action is not available in search results. Press F2 or Backspace to exit."
            ));
            return;
        }
        let parent = self.panels[active].active_tab().path.clone();
        self.modal = Some(Modal::NewFile(NewFileDialog {
            panel: active,
            parent,
            name: "new.txt".to_string(),
            error: None,
        }));
    }

    fn start_delete(&mut self, permanent: bool) {
        if !self.ensure_not_busy() {
            return;
        }
        let active = self.active;
        if self.panels[active].active_tab().is_archive() {
            self.set_error(tr!(
                "Deleting entries inside an archive is not supported yet. Extract first."
            ));
            return;
        }
        if let Some(rem) = self.panels[active].active_tab().remote_location().cloned() {
            let entries = self.panels[active].active_tab().targets();
            if entries.is_empty() {
                self.set_error(tr!("No file or folder selected to delete."));
                return;
            }
            let Some(session) = self.remote_sessions.get(&rem.session_id) else {
                self.set_error(tr!("Remote session is no longer connected."));
                return;
            };
            let targets: Vec<PathBuf> = entries.iter().map(|e| e.path.clone()).collect();
            let remote_items: Vec<RemoteItem> = entries
                .into_iter()
                .map(|e| {
                    let is_dir = e.is_dir();
                    RemoteItem {
                        remote_path: join_remote_path(&rem.remote_dir, &e.name),
                        name: e.name,
                        is_dir,
                        size: e.size,
                        modified: e.modified,
                    }
                })
                .collect();
            // 遠端伺服器沒有回收筒，一律以永久刪除確認對話框防呆。
            self.modal = Some(Modal::Delete(DeleteDialog {
                targets,
                permanent: true,
                remote: Some((session.spec().clone(), remote_items)),
            }));
            return;
        }
        let targets = self.panels[active].active_tab().target_paths();
        if targets.is_empty() {
            self.set_error(tr!("No file or folder selected to delete."));
            return;
        }
        let effective_permanent = permanent || !self.prefs.delete_to_trash;
        // 移至垃圾桶且關閉確認時直接執行；永久刪除一律保留確認對話框以防呆。
        if !effective_permanent && !self.prefs.confirm_delete {
            self.pending_outcome = Some(Outcome::Delete {
                targets,
                permanent: false,
                remote: None,
            });
            return;
        }
        self.modal = Some(Modal::Delete(DeleteDialog {
            targets,
            permanent: effective_permanent,
            remote: None,
        }));
    }

    fn start_select_mask(&mut self, select: bool) {
        if !self.ensure_not_busy() {
            return;
        }
        let active = self.active;
        let mask = self.panels[active].active_tab().filter.clone();
        self.modal = Some(Modal::SelectMask(SelectMaskDialog {
            panel: active,
            select,
            mask: if mask.is_empty() {
                "*.*".to_string()
            } else {
                mask
            },
        }));
    }

    fn start_quick_filter(&mut self) {
        if !self.ensure_not_busy() {
            return;
        }
        let active = self.active;
        let mask = self.panels[active].active_tab().filter.clone();
        self.modal = Some(Modal::QuickFilter(QuickFilterDialog {
            panel: active,
            mask,
        }));
    }

    fn start_drive_picker(&mut self, panel: usize) {
        if !self.ensure_not_busy() {
            return;
        }
        self.drives = platform::drives();
        self.modal = Some(Modal::Drives(DrivesDialog {
            panel,
            drives: self.drives.clone(),
        }));
    }

    fn start_multi_rename(&mut self) {
        if !self.ensure_not_busy() {
            return;
        }
        let active = self.active;
        if self.panels[active].active_tab().is_archive()
            || self.panels[active].active_tab().is_remote()
        {
            self.set_error(tr!(
                "Multi-rename is only available for local filesystem folders."
            ));
            return;
        }
        let targets = self.panels[active].active_tab().targets();
        if targets.is_empty() {
            self.set_error(tr!("No file or folder selected for multi-rename."));
            return;
        }
        let sources: Vec<PathBuf> = targets.into_iter().map(|e| e.path).collect();
        let rules = RenameRules::default();
        let preview = build_rename_plan(&sources, &rules);
        self.modal = Some(Modal::MultiRename(MultiRenameDialog {
            panel: active,
            sources,
            rules,
            preview,
            dirty: false,
        }));
    }

    /// 切換指定面板的檢視模式（Full / Brief / Thumbnails）並於狀態列回饋。
    fn set_panel_view_mode(&mut self, panel: usize, mode: ViewMode) {
        self.active = panel;
        self.panel_view_modes[panel] = mode;
        let label = match mode {
            ViewMode::Full => tr!("Full (Details)"),
            ViewMode::Brief => tr!("Brief (Names only)"),
            ViewMode::Thumbnails => tr!("Thumbnails"),
        };
        self.set_status(tr!("View mode: {}", label));
    }

    fn show_command_history(&mut self) {
        if self.cmd_history.is_empty() {
            self.set_status(tr!("Command history is empty."));
            return;
        }
        let history = self.cmd_history.clone();
        self.modal = Some(Modal::CommandHistory(CommandHistoryDialog { history }));
    }

    /// 開啟目錄熱清單（Directory Hotlist），供快速跳轉與管理常用資料夾。
    fn start_hotlist(&mut self, panel: usize) {
        self.active = panel;
        let current_tab = self.panels[panel].active_tab();
        let other_tab = self.panels[1 - panel].active_tab();
        let current_path = if current_tab.is_archive() {
            String::new()
        } else {
            display_path(&current_tab.path)
        };
        let other_path = if other_tab.is_archive() {
            String::new()
        } else {
            display_path(&other_tab.path)
        };
        let missing_flags = self
            .hotlist
            .iter()
            .map(|item| !Path::new(item.path.trim()).is_dir())
            .collect();
        self.modal = Some(Modal::Hotlist(HotlistDialog {
            panel,
            current_path,
            other_path,
            items: self.hotlist.clone(),
            missing_flags,
            filter: String::new(),
            selected: 0,
            managing: false,
            edit_index: None,
            edit_title: String::new(),
            edit_path: String::new(),
            edit_target: String::new(),
            import_path: wincmd::default_ini_path()
                .map(|path| display_path(&path))
                .unwrap_or_default(),
            notice: None,
            error: None,
            focus_filter: true,
            needs_save: false,
        }));
    }

    /// 外觀設為「跟隨系統」時，系統切換深淺色後跟著重新套用。
    /// 設定畫面開啟中則以畫面上尚未儲存的選擇為準。
    fn follow_system_theme(&self, ctx: &egui::Context) {
        let (mode, light, dark) = match &self.modal {
            Some(Modal::Settings(dialog)) => (
                dialog.settings.theme_mode,
                &dialog.settings.theme,
                &dialog.settings.dark_theme,
            ),
            _ => (self.theme_mode, &self.theme, &self.dark_theme),
        };
        if resolve_dark(ctx, mode) != skin::is_dark() {
            apply_appearance(ctx, mode, light, dark);
        }
    }

    /// 開啟設定畫面（七大分頁）。
    fn start_settings(&mut self) {
        // 已安裝字型只掃描一次，之後開啟設定畫面直接沿用快取。
        let installed = self
            .font_list
            .get_or_insert_with(fonts::installed_fonts)
            .clone();
        let mut prefs = self.prefs.clone();
        prefs.left_view_mode = self.panel_view_modes[LEFT];
        prefs.right_view_mode = self.panel_view_modes[RIGHT];
        let settings = DisplaySettings {
            family: self.font_family.trim().to_string(),
            size: self.font_size,
            bold: self.font_bold,
            italic: self.font_italic,
            theme: self.theme,
            dark_theme: self.dark_theme,
            theme_mode: self.theme_mode,
            icon_theme: self.icon_theme,
            app_icon: self.app_icon,
            language: self.language,
            show_hidden: self.show_hidden,
            dirs_first: self.dirs_first,
            prefs,
        };
        self.modal = Some(Modal::Settings(Box::new(SettingsDialog {
            tab: SettingsTab::Display,
            settings: settings.clone(),
            fonts: installed,
            applied: Some(settings.clone()),
            original: settings,
            error: None,
            notice: None,
            keymap: self.keymap.clone(),
            capturing: None,
            shortcut_filter: String::new(),
            clear_history: false,
            history_count: self.cmd_history.len(),
        })));
    }

    fn copy_selection_to_clipboard(&mut self, cut: bool) {
        if !self.ensure_not_busy() {
            return;
        }
        let active = self.active;
        if self.panels[active].active_tab().is_archive()
            || self.panels[active].active_tab().is_remote()
        {
            self.set_error(tr!(
                "Clipboard copy/cut is only available for local filesystem files."
            ));
            return;
        }
        let paths = self.panels[active].active_tab().target_paths();
        if paths.is_empty() {
            self.set_error(tr!("No file or folder selected."));
            return;
        }
        let write_result = platform::clipboard_write_paths(&paths, cut);
        let system = write_result.is_ok();
        self.clipboard = Some(FileClipboard {
            paths: paths.clone(),
            cut,
            system,
        });
        let verb = if cut { tr!("Cut") } else { tr!("Copied") };
        match write_result {
            Ok(()) => self.set_status(tr!("{} {} item(s) to clipboard", verb, paths.len())),
            Err(err) => self.set_status(tr!(
                "{} {} item(s) (system clipboard unavailable: {})",
                verb,
                paths.len(),
                err
            )),
        }
    }

    fn paste_clipboard(&mut self) {
        if !self.ensure_not_busy() {
            return;
        }
        let active = self.active;
        if self.panels[active].active_tab().is_archive()
            || self.panels[active].active_tab().is_remote()
        {
            self.set_error(tr!(
                "Cannot paste into an archive or remote panel. Open a local folder first."
            ));
            return;
        }
        // 系統剪貼簿內容與內部紀錄不同時，代表之後在 Finder／Explorer 又複製了別的檔案，
        // 以系統剪貼簿為準；相同（或系統剪貼簿無檔案）時沿用內部紀錄以保留「剪下」語意。
        let system = platform::clipboard_read_paths();
        let (paths, cut) = match (&self.clipboard, system) {
            (Some(clip), Ok((sys_paths, _))) if sys_paths.is_empty() || sys_paths == clip.paths => {
                (clip.paths.clone(), clip.cut)
            }
            (Some(clip), Err(_)) => (clip.paths.clone(), clip.cut),
            (_, Ok((paths, cut))) => (paths, cut.unwrap_or(false)),
            (None, Err(err)) => {
                self.set_error(tr!("Cannot read clipboard: {}", err));
                return;
            }
        };
        let paths: Vec<PathBuf> = paths.into_iter().filter(|p| p.exists()).collect();
        if paths.is_empty() {
            self.set_error(tr!("Clipboard contains no existing files or folders."));
            return;
        }
        let base_dir = self.panels[active].active_tab().path.clone();
        self.modal = Some(Modal::Transfer(TransferDialog {
            kind: if cut {
                TransferKind::Move
            } else {
                TransferKind::Copy
            },
            panel: active,
            sources: paths,
            dest_dir: display_path(&base_dir),
            base_dir,
            conflicts: None,
            overwrite_flags: Vec::new(),
            error: None,
            cut_after_success: cut,
            rename_to: None,
            queue_in_background: false,
        }));
    }

    /// 切換 Quick View；已彈出為獨立視窗時改為關閉該視窗，不另開內嵌預覽。
    fn toggle_quick_view(&mut self) {
        if self.quick_view.is_some() {
            self.quick_view = None;
            self.set_status(tr!("Quick View closed"));
        } else if self.lister_windows.iter().any(|w| w.follow_cursor) {
            self.lister_windows.retain(|w| !w.follow_cursor);
            self.set_status(tr!("Quick View closed"));
        } else {
            let source = self.active;
            self.quick_view = Some(QuickViewState {
                source_panel: source,
                target_panel: 1 - source,
                identity: String::new(),
                preview: QuickPreview::Empty(tr!("Loading preview...").to_string()),
            });
            self.set_status(tr!(
                "Quick View: showing the file under the cursor in the other panel"
            ));
        }
    }

    fn refresh_quick_view(&mut self, ctx: &egui::Context) {
        let Some(qv) = self.quick_view.as_ref() else {
            return;
        };
        let render_md = self.effective_prefs().quick_view_markdown;
        let max_bytes = self
            .effective_prefs()
            .viewer_max_mb
            .saturating_mul(1024 * 1024);
        let tab = self.panels[qv.source_panel].active_tab();
        // The theme, markdown toggle and max size are part of the identity.
        let identity = format!(
            "{}|{}|{}|{}",
            quick_view_identity(tab, tab.cursor_entry()),
            ctx.global_style().visuals.dark_mode,
            render_md,
            max_bytes,
        );
        if identity == qv.identity {
            return;
        }
        let (_, preview) = build_quick_preview(ctx, tab, tab.cursor_entry(), render_md, max_bytes);
        if let Some(qv) = self.quick_view.as_mut() {
            qv.identity = identity;
            qv.preview = preview;
        }
    }

    fn quick_view_ui(&mut self, ui: &mut egui::Ui, panel_idx: usize) {
        let source_panel = self
            .quick_view
            .as_ref()
            .map(|q| q.source_panel)
            .unwrap_or(1 - panel_idx);
        let mut close = false;
        let mut pop_out = false;
        ui.horizontal(|ui| {
            ui.label(RichText::new(tr!("Quick View")).strong());
            ui.separator();
            let name = self.panels[source_panel]
                .active_tab()
                .cursor_entry()
                .map(|e| e.name.clone())
                .unwrap_or_else(|| tr!("(empty)").to_string());
            ui.add(egui::Label::new(RichText::new(name).color(accent_blue())).truncate());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .small_button(tr!("Close"))
                    .on_hover_text(format!(
                        "{} ({})",
                        tr!("Close Quick View"),
                        self.keymap.label(Command::QuickView)
                    ))
                    .clicked()
                {
                    close = true;
                }
                if ui
                    .small_button(tr!("Pop out"))
                    .on_hover_text(tr!("Open Quick View in a separate window"))
                    .clicked()
                {
                    pop_out = true;
                }
            });
        });
        ui.separator();
        let viewer_opts = ViewerRenderOpts::from_prefs(self.effective_prefs());
        if let Some(qv) = self.quick_view.as_mut() {
            render_quick_preview_ui(ui, &mut qv.preview, ui.available_height(), viewer_opts);
        }
        if pop_out {
            self.pop_out_quick_view();
        } else if close {
            self.quick_view = None;
            self.set_status(tr!("Quick View closed"));
        }
    }

    fn start_finder(&mut self) {
        self.start_finder_in(None);
    }

    fn start_finder_in(&mut self, root_override: Option<PathBuf>) {
        if !self.ensure_not_busy() {
            return;
        }
        let active = self.active;
        if root_override.is_none() && self.panels[active].active_tab().is_remote() {
            self.set_error(tr!(
                "Find Files is only available for local filesystem folders."
            ));
            return;
        }
        let (root_display, base_dir, filter) = {
            let tab = self.panels[active].active_tab();
            let base = root_override.unwrap_or_else(|| tab.path.clone());
            (display_path(&base), base, tab.filter.clone())
        };
        let mask = if filter.trim().is_empty() {
            "*.*".to_string()
        } else {
            filter
        };
        self.modal = Some(Modal::Finder(FinderDialog {
            panel: active,
            base_dir,
            tab: FinderTab::General,
            root: root_display,
            mask,
            contains: String::new(),
            case_sensitive: false,
            include_subdirs: true,
            advanced: FinderAdvanced::default(),
            running: None,
            results: Vec::new(),
            selected: None,
            stats: SearchProgress::default(),
            error: None,
            finished: false,
            truncated: false,
            cancelled: false,
        }));
    }

    fn goto_search_result(&mut self, panel: usize, path: &Path, is_dir: bool) {
        self.active = panel;
        if is_dir {
            self.navigate_panel(panel, path);
            return;
        }
        let Some(parent) = path.parent() else { return };
        let parent = parent.to_path_buf();
        self.navigate_panel(panel, &parent);
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            return;
        };
        if let Some(pos) = self.panels[panel]
            .active_tab()
            .entries
            .iter()
            .position(|e| e.name == name)
        {
            self.panels[panel].active_tab_mut().set_cursor(pos);
        }
    }

    /// 將 Find Files 的搜尋結果送進指定面板（Feed to listbox）。
    fn feed_search_results(
        &mut self,
        panel: usize,
        root: PathBuf,
        query_label: String,
        results: Vec<SearchMatch>,
    ) {
        self.active = panel;
        let show_hidden = self.show_hidden;
        let dirs_first = self.dirs_first;
        let count = self.panels[panel].active_tab_mut().set_search_feed(
            root,
            query_label,
            &results,
            show_hidden,
            dirs_first,
        );
        self.set_status(tr!("Search results: {} item(s) fed to panel", count));
    }

    fn start_compare(&mut self) {
        if !self.ensure_not_busy() {
            return;
        }
        if self.panels[LEFT].active_tab().is_remote() || self.panels[RIGHT].active_tab().is_remote()
        {
            self.set_error(tr!(
                "Compare by content is not available for remote panels."
            ));
            return;
        }
        // 依原版 Compare by content 規則解析要比對的兩個檔案：
        // 1. 作用中面板多選 → 前兩個被選取的檔案；
        // 2. 作用中面板單選 → 與另一面板第一個被選取檔比較；
        // 3. 作用中面板單選且另一面板無選取 → 與另一面板同名檔比較；
        // 4. 作用中面板無選取 → 游標檔與另一面板同名檔比較。
        let left_side = self.panels[LEFT].active_tab().compare_side();
        let right_side = self.panels[RIGHT].active_tab().compare_side();
        let pair = match pick_compare_pair(&left_side, &right_side, self.active == LEFT) {
            Ok(pair) => pair,
            Err(err) => {
                self.set_error(err.to_string());
                return;
            }
        };
        let (left_path, right_path) = (pair.left.path, pair.right.path);
        let left_source = self.compare_source(&left_path);
        let right_source = self.compare_source(&right_path);
        for source in [&left_source, &right_source] {
            let CompareSource::File(path) = source else {
                continue;
            };
            match std::fs::metadata(path) {
                Ok(meta) if meta.is_file() => {}
                Ok(_) => {
                    self.set_error(tr!("Not a regular file: {}", display_path(path)));
                    return;
                }
                Err(err) => {
                    self.set_error(tr!("Cannot open {}: {}", display_path(path), err));
                    return;
                }
            }
        }
        match compare_sources(&left_source, &right_source, false) {
            Ok(result) => {
                let mut dialog = CompareDialog {
                    left_path,
                    right_path,
                    left_source,
                    right_source,
                    ignore_whitespace: false,
                    error: None,
                    result,
                    diff_rows: Vec::new(),
                    current_diff: 0,
                    scroll_to: None,
                };
                dialog.refresh_diff_rows();
                self.modal = Some(Modal::Compare(dialog));
            }
            Err(err) => self.set_error(tr!("Compare failed: {}", err)),
        }
    }

    /// 封存面板的項目路徑為「封存檔路徑/內部路徑」，據此判斷要從磁碟或封存檔讀取。
    fn compare_source(&self, path: &Path) -> CompareSource {
        self.panels
            .iter()
            .filter_map(|panel| panel.active_tab().archive.as_ref())
            .find_map(|arch| {
                inner_path_from_entry(&arch.zip_path, path)
                    .filter(|inner| !inner.is_empty())
                    .map(|inner| CompareSource::ArchiveEntry {
                        archive: arch.zip_path.clone(),
                        inner,
                    })
            })
            .unwrap_or_else(|| CompareSource::File(path.to_path_buf()))
    }

    fn start_sync_dirs(&mut self) {
        if !self.ensure_not_busy() {
            return;
        }
        let left_tab = self.panels[LEFT].active_tab();
        let right_tab = self.panels[RIGHT].active_tab();
        if left_tab.is_archive()
            || right_tab.is_archive()
            || left_tab.is_remote()
            || right_tab.is_remote()
        {
            self.set_error(tr!(
                "Synchronize directories is only available for filesystem folders in both panels."
            ));
            return;
        }
        let left_root = left_tab.path.clone();
        let right_root = right_tab.path.clone();
        if let Err(err) = validate_sync_roots(&left_root, &right_root) {
            self.set_error(err.to_string());
            return;
        }
        self.modal = Some(Modal::Sync(SyncDialog {
            left_root,
            right_root,
            include_subdirs: true,
            compare_content: false,
            use_trash: self.prefs.delete_to_trash,
            running: None,
            items: Vec::new(),
            actions: Vec::new(),
            progress: SyncProgress::default(),
            scanned_files: 0,
            scanned_dirs: 0,
            same_files: 0,
            error: None,
            finished: false,
            cancelled: false,
        }));
    }

    /// Compare file lists（Shift+F2）：比較左右面板目前資料夾的檔案清單，
    /// 直接以選取標記「只在該側存在」「該側較新」「同時間但大小不同」的檔案。
    /// 不開對話框，結果摘要寫入狀態列。
    fn start_compare_lists(&mut self, hide_same: bool) {
        let Some((left_root, right_root)) = self.prepare_compare_lists() else {
            return;
        };
        match compare_file_lists(&left_root, &right_root, self.show_hidden) {
            Ok(comparison) => self.apply_list_comparison(&comparison, hide_same),
            Err(err) => self.set_error(tr!("Compare file lists failed: {}", err)),
        }
    }

    /// Compare file lists 含子資料夾：在背景遞迴掃描，完成後標記檔案與有差異的資料夾。
    fn spawn_compare_lists_job(&mut self, ctx: &egui::Context) {
        let Some((left_root, right_root)) = self.prepare_compare_lists() else {
            return;
        };
        let show_hidden = self.show_hidden;
        let (tx, cancel, pause_gate) =
            self.begin_job(JobKind::CompareLists, false, tr!("Scanning"), 0, 0);
        let ctx = ctx.clone();
        thread::spawn(move || {
            let mut last_emit = Instant::now() - Duration::from_secs(1);
            let mut on_dir = |dir: &Path| {
                pause_gate.wait_if_paused(&cancel);
                if last_emit.elapsed() >= Duration::from_millis(50) {
                    last_emit = Instant::now();
                    let _ = tx.send(JobEvent::Progress(JobProgress {
                        phase: tr!("Scanning").to_string(),
                        current: display_path(dir),
                        ..Default::default()
                    }));
                    ctx.request_repaint();
                }
            };
            let result = compare_file_lists_recursive(
                &left_root,
                &right_root,
                show_hidden,
                &cancel,
                &mut on_dir,
            );
            let event = match result {
                Ok(Some(comparison)) => JobEvent::ListsCompared(Box::new(ListsCompared {
                    left_root,
                    right_root,
                    comparison,
                })),
                Ok(None) => JobEvent::Finished(Err(JobFailure::Cancelled(OpReport::default()))),
                Err(err) => JobEvent::Finished(Err(JobFailure::Message(err.to_string()))),
            };
            let _ = tx.send(event);
            ctx.request_repaint();
        });
    }

    /// 檢查並重新讀取兩側面板，回傳要比較的左右資料夾；無法比較時顯示錯誤並回傳 `None`。
    fn prepare_compare_lists(&mut self) -> Option<(PathBuf, PathBuf)> {
        if !self.ensure_not_busy() {
            return None;
        }
        if self.panels[LEFT].active_tab().is_archive()
            || self.panels[RIGHT].active_tab().is_archive()
            || self.panels[LEFT].active_tab().is_remote()
            || self.panels[RIGHT].active_tab().is_remote()
        {
            self.set_error(tr!(
                "Compare file lists is only available for filesystem folders in both panels."
            ));
            return None;
        }
        // 先結束先前的比較檢視並重新讀取兩邊目前資料夾，確保標記的項目與磁碟現況一致。
        for panel in [LEFT, RIGHT] {
            self.panels[panel].active_tab_mut().comparison = None;
        }
        self.refresh_panel(LEFT);
        self.refresh_panel(RIGHT);
        Some((
            self.panels[LEFT].active_tab().path.clone(),
            self.panels[RIGHT].active_tab().path.clone(),
        ))
    }

    /// 依比較結果標記兩側面板並更新狀態列；`hide_same` 時另外隱藏相同檔案。
    fn apply_list_comparison(&mut self, comparison: &FileListComparison, hide_same: bool) {
        let left_names = comparison.left_selection_names();
        let right_names = comparison.right_selection_names();
        let left_marked = self.panels[LEFT]
            .active_tab_mut()
            .select_files_by_names(&left_names)
            + self.panels[LEFT]
                .active_tab_mut()
                .add_dirs_to_selection(&comparison.left_dirs);
        let right_marked = self.panels[RIGHT]
            .active_tab_mut()
            .select_files_by_names(&right_names)
            + self.panels[RIGHT]
                .active_tab_mut()
                .add_dirs_to_selection(&comparison.right_dirs);
        if hide_same {
            for panel in [LEFT, RIGHT] {
                self.panels[panel]
                    .active_tab_mut()
                    .set_comparison_hidden(&comparison.same_names);
            }
            self.set_status(tr!(
                "Comparison: marked {} left, {} right, hid {} identical (F2 to restore)",
                left_marked,
                right_marked,
                comparison.same_files
            ));
            return;
        }
        let summary = if left_marked == 0 && right_marked == 0 {
            tr!(
                "Compare lists: no differences ({} identical)",
                comparison.same_files
            )
        } else {
            tr!(
                "Compare lists: marked {} left, {} right ({} identical)",
                left_marked,
                right_marked,
                comparison.same_files
            )
        };
        if comparison.unreadable_dirs > 0 {
            self.set_error(tr!(
                "{}; {} unreadable subfolder(s) treated as different",
                summary,
                comparison.unreadable_dirs
            ));
        } else {
            self.set_status(summary);
        }
    }

    fn begin_job(
        &mut self,
        kind: JobKind,
        clear_cut_on_success: bool,
        phase: &str,
        items_total: u64,
        bytes_total: u64,
    ) -> (mpsc::Sender<JobEvent>, Arc<AtomicBool>, Arc<PauseGate>) {
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let pause_gate = Arc::new(PauseGate::new(false));
        self.job = Some(BackgroundJob {
            kind,
            channel: JobChannel::Other(rx),
            cancel: cancel.clone(),
            pause_gate: pause_gate.clone(),
            progress: JobProgress {
                phase: phase.to_string(),
                current: String::new(),
                items_done: 0,
                items_total,
                bytes_done: 0,
                bytes_total,
            },
            clear_cut_on_success,
            started: Instant::now(),
            paused_accum: Duration::ZERO,
            paused_since: None,
        });
        (tx, cancel, pause_gate)
    }

    /// 開啟或隱藏 Background Transfer Manager 浮動視窗。
    fn toggle_transfer_manager(&mut self) {
        self.transfer_queue.open = !self.transfer_queue.open;
    }

    /// 開啟遠端連線管理員（FTP / FTPS / SFTP）。
    fn start_remote_manager(&mut self) {
        if !self.ensure_not_busy() {
            return;
        }
        let selected = if self.remote_profiles.is_empty() {
            None
        } else {
            Some(0)
        };
        let draft = selected
            .and_then(|i| self.remote_profiles.get(i).cloned())
            .unwrap_or_default();
        let port_input = draft.port.to_string();
        self.modal = Some(Modal::RemoteManager(RemoteManagerDialog {
            panel: self.active,
            profiles: self.remote_profiles.clone(),
            selected,
            draft,
            port_input,
            password: String::new(),
            connecting: false,
            host_key: None,
            error: None,
            needs_save: false,
        }));
    }

    /// 中斷指定面板（預設作用中面板）的遠端連線並切回本機目錄。
    fn disconnect_remote_panel(&mut self, panel: usize) {
        let Some(remote) = self.panels[panel].active_tab().remote_location().cloned() else {
            self.set_status(tr!("Active panel is not connected to a remote server."));
            return;
        };
        let show_hidden = self.show_hidden;
        let dirs_first = self.dirs_first;
        if let Err(err) = self.panels[panel]
            .active_tab_mut()
            .leave_remote(show_hidden, dirs_first)
        {
            self.set_error(tr!("Failed to return to local folder: {}", err));
        } else {
            self.set_status(tr!("Disconnected from {}", remote.profile_name));
        }
        self.prune_unused_remote_sessions();
    }

    /// 清除所有已沒有任何分頁引用的遠端工作階段。
    fn prune_unused_remote_sessions(&mut self) {
        let used: HashSet<u64> = self
            .panels
            .iter()
            .flat_map(|p| p.tabs.iter())
            .filter_map(|t| t.remote_location().map(|r| r.session_id))
            .collect();
        let stale: Vec<u64> = self
            .remote_sessions
            .keys()
            .copied()
            .filter(|id| !used.contains(id))
            .collect();
        for id in stale {
            if let Some(session) = self.remote_sessions.remove(&id) {
                // 在背景關閉 socket 避免斷線握手拖慢主執行緒。
                thread::spawn(move || session.disconnect());
            }
        }
    }

    /// 在背景建立遠端連線並讀取初始目錄清單。
    fn spawn_remote_connect(&mut self, panel: usize, spec: RemoteConnectionSpec) {
        let (tx, rx) = mpsc::channel();
        let repaint = self.repaint_ctx.clone();
        self.remote_tasks.push(PendingRemoteTask { receiver: rx });
        self.set_status(tr!("Connecting to {}...", spec.profile.endpoint_label()));
        thread::spawn(move || {
            let event = match RemoteSession::connect(spec.clone()) {
                Ok((session, initial_dir)) => match session.list_dir(&initial_dir) {
                    Ok(entries) => RemoteTaskEvent::Connected {
                        panel,
                        session,
                        remote_dir: initial_dir,
                        entries,
                    },
                    Err(err) => {
                        session.disconnect();
                        RemoteTaskEvent::ConnectFailed(err.to_string())
                    }
                },
                Err(err) => match remote::unknown_host_key(&err) {
                    Some(key) => RemoteTaskEvent::UnknownHostKey(Box::new(PendingHostKey {
                        key: key.clone(),
                        spec,
                    })),
                    None => RemoteTaskEvent::ConnectFailed(err.to_string()),
                },
            };
            let _ = tx.send(event);
            if let Some(ctx) = repaint {
                ctx.request_repaint();
            }
        });
    }

    /// 在背景列出指定遠端目錄（供進入子資料夾、回上層、歷史跳轉、路徑列輸入與 F2 刷新使用）。
    #[allow(clippy::too_many_arguments)]
    fn spawn_remote_list_dir(
        &mut self,
        panel: usize,
        mut location: RemoteLocation,
        target_dir: String,
        push_history: bool,
        history_step: Option<bool>,
        status_override: Option<String>,
        select_name: Option<String>,
    ) {
        let Some(session) = self.remote_sessions.get(&location.session_id).cloned() else {
            self.set_error(tr!("Remote session is no longer connected."));
            return;
        };
        location.remote_dir = normalize_remote_path(&target_dir);
        let dir_for_worker = location.remote_dir.clone();
        let (tx, rx) = mpsc::channel();
        let repaint = self.repaint_ctx.clone();
        self.remote_tasks.push(PendingRemoteTask { receiver: rx });
        self.set_status(tr!("Loading remote folder {}...", dir_for_worker));
        thread::spawn(move || {
            let event = match session.list_dir(&dir_for_worker) {
                Ok(entries) => RemoteTaskEvent::Listed {
                    panel,
                    location,
                    entries,
                    push_history,
                    history_step,
                    status_override,
                    select_name,
                },
                Err(err) => RemoteTaskEvent::OpFailed {
                    title: tr!("Cannot open remote folder").to_string(),
                    message: err.to_string(),
                },
            };
            let _ = tx.send(event);
            if let Some(ctx) = repaint {
                ctx.request_repaint();
            }
        });
    }

    /// 在背景於遠端建立資料夾並重新讀取目錄。
    fn spawn_remote_mkdir(&mut self, panel: usize, location: RemoteLocation, name: String) {
        let Some(session) = self.remote_sessions.get(&location.session_id).cloned() else {
            self.set_error(tr!("Remote session is no longer connected."));
            return;
        };
        let target = join_remote_path(&location.remote_dir, &name);
        let list_dir = location.remote_dir.clone();
        let (tx, rx) = mpsc::channel();
        let repaint = self.repaint_ctx.clone();
        self.remote_tasks.push(PendingRemoteTask { receiver: rx });
        thread::spawn(move || {
            let event = match session.mkdir(&target) {
                Ok(()) => match session.list_dir(&list_dir) {
                    Ok(entries) => RemoteTaskEvent::Listed {
                        panel,
                        location,
                        entries,
                        push_history: false,
                        history_step: None,
                        status_override: Some(tr!("Created remote folder: {}", target)),
                        select_name: Some(name),
                    },
                    Err(err) => RemoteTaskEvent::OpFailed {
                        title: tr!("Create folder failed").to_string(),
                        message: err.to_string(),
                    },
                },
                Err(err) => RemoteTaskEvent::OpFailed {
                    title: tr!("Create folder failed").to_string(),
                    message: err.to_string(),
                },
            };
            let _ = tx.send(event);
            if let Some(ctx) = repaint {
                ctx.request_repaint();
            }
        });
    }

    /// 在背景執行遠端改名並重新讀取目錄。
    fn spawn_remote_rename(
        &mut self,
        panel: usize,
        location: RemoteLocation,
        old_name: String,
        new_name: String,
    ) {
        let Some(session) = self.remote_sessions.get(&location.session_id).cloned() else {
            self.set_error(tr!("Remote session is no longer connected."));
            return;
        };
        let from = join_remote_path(&location.remote_dir, &old_name);
        let to = join_remote_path(&location.remote_dir, &new_name);
        let list_dir = location.remote_dir.clone();
        let (tx, rx) = mpsc::channel();
        let repaint = self.repaint_ctx.clone();
        self.remote_tasks.push(PendingRemoteTask { receiver: rx });
        thread::spawn(move || {
            let event = match session.rename(&from, &to) {
                Ok(()) => match session.list_dir(&list_dir) {
                    Ok(entries) => RemoteTaskEvent::Listed {
                        panel,
                        location,
                        entries,
                        push_history: false,
                        history_step: None,
                        status_override: Some(tr!("Renamed {} to {}", old_name, new_name)),
                        select_name: Some(new_name),
                    },
                    Err(err) => RemoteTaskEvent::OpFailed {
                        title: tr!("Rename failed").to_string(),
                        message: err.to_string(),
                    },
                },
                Err(err) => RemoteTaskEvent::OpFailed {
                    title: tr!("Rename failed").to_string(),
                    message: err.to_string(),
                },
            };
            let _ = tx.send(event);
            if let Some(ctx) = repaint {
                ctx.request_repaint();
            }
        });
    }

    /// 在背景讀取遠端檔案前綴位元組，完成後開啟獨立 Lister 視窗檢視。
    fn spawn_remote_view_file(&mut self, location: &RemoteLocation, entry: &FileEntry) {
        let Some(session) = self.remote_sessions.get(&location.session_id).cloned() else {
            self.set_error(tr!("Remote session is no longer connected."));
            return;
        };
        let remote_path = join_remote_path(&location.remote_dir, &entry.name);
        let remote_url = format!("{}{}", location.endpoint, remote_path);
        let display_name = entry.name.clone();
        let total_size = entry.size;
        let max_bytes = if is_image_extension(&display_name) {
            (MAX_IMAGE_BYTES as usize).min(8 * 1024 * 1024)
        } else {
            self.prefs.viewer_max_mb.saturating_mul(1024 * 1024)
        };
        let (tx, rx) = mpsc::channel();
        let repaint = self.repaint_ctx.clone();
        self.remote_tasks.push(PendingRemoteTask { receiver: rx });
        self.set_status(tr!("Loading remote file {}...", display_name));
        thread::spawn(move || {
            let event = match session.read_file_prefix(&remote_path, max_bytes) {
                Ok(bytes) => RemoteTaskEvent::PreviewLoaded {
                    display_name,
                    remote_url,
                    bytes,
                    total_size,
                },
                Err(err) => RemoteTaskEvent::OpFailed {
                    title: tr!("Cannot view remote file").to_string(),
                    message: err.to_string(),
                },
            };
            let _ = tx.send(event);
            if let Some(ctx) = repaint {
                ctx.request_repaint();
            }
        });
    }

    /// 以背景進度視窗執行遠端檔案／資料夾遞迴刪除。
    fn spawn_remote_delete_job(
        &mut self,
        ctx: &egui::Context,
        spec: RemoteConnectionSpec,
        items: Vec<RemoteItem>,
    ) {
        if !self.ensure_not_busy() {
            return;
        }
        let total = items.len() as u64;
        let (tx, cancel, pause_gate) =
            self.begin_job(JobKind::Delete, false, tr!("Deleting"), total, 0);
        let repaint_ctx = ctx.clone();
        thread::spawn(move || {
            let progress_tx = tx.clone();
            let cb_cancel = cancel.clone();
            let cb_pause = pause_gate.clone();
            let cb_ctx = repaint_ctx.clone();
            let mut last_emit = Instant::now() - Duration::from_secs(1);
            let result = remote::delete_remote_controlled(&spec, &items, &cancel, |p| {
                cb_pause.wait_if_paused(&cb_cancel);
                if cb_cancel.load(Ordering::Relaxed) {
                    return;
                }
                if last_emit.elapsed() >= Duration::from_millis(50) {
                    last_emit = Instant::now();
                    let _ = progress_tx.send(JobEvent::Progress(p.clone()));
                    cb_ctx.request_repaint();
                }
            })
            .map_err(|err| match err {
                OpError::Cancelled(report) => JobFailure::Cancelled(report),
                OpError::Io(io_err) => JobFailure::Message(io_err.to_string()),
            });
            let _ = tx.send(JobEvent::Finished(result));
            repaint_ctx.request_repaint();
        });
    }

    /// 輪詢非同步遠端控制工作的回傳結果。
    fn poll_remote_task(&mut self, ctx: &egui::Context) {
        if self.remote_tasks.is_empty() {
            return;
        }
        let mut ready = Vec::new();
        let mut disconnected = false;
        let mut still_running = Vec::with_capacity(self.remote_tasks.len());
        for task in self.remote_tasks.drain(..) {
            match task.receiver.try_recv() {
                Ok(ev) => ready.push(ev),
                Err(mpsc::TryRecvError::Empty) => still_running.push(task),
                Err(mpsc::TryRecvError::Disconnected) => disconnected = true,
            }
        }
        self.remote_tasks = still_running;
        if !self.remote_tasks.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
        if disconnected {
            if let Some(Modal::RemoteManager(dialog)) = &mut self.modal {
                dialog.connecting = false;
                dialog.error = Some(tr!("Remote worker ended unexpectedly.").to_string());
            } else {
                self.set_error(tr!("Remote worker ended unexpectedly."));
            }
        }

        for event in ready {
            match event {
                RemoteTaskEvent::Connected {
                    panel,
                    session,
                    remote_dir,
                    entries,
                } => {
                    let id = self.next_remote_session_id;
                    self.next_remote_session_id += 1;
                    let profile = session.spec().profile.clone();
                    let location = RemoteLocation {
                        session_id: id,
                        protocol: profile.protocol,
                        profile_name: profile.display_name(),
                        endpoint: profile.endpoint_label(),
                        remote_dir: remote_dir.clone(),
                    };
                    self.remote_sessions.insert(id, session);
                    let show_hidden = self.show_hidden;
                    let dirs_first = self.dirs_first;
                    self.panels[panel].active_tab_mut().set_remote_listing(
                        location.clone(),
                        entries,
                        show_hidden,
                        dirs_first,
                        true,
                    );
                    self.active = panel;
                    if matches!(self.modal, Some(Modal::RemoteManager(_))) {
                        self.modal = None;
                    }
                    self.prune_unused_remote_sessions();
                    self.set_status(tr!(
                        "Connected to {}",
                        format_remote_url(&profile, &remote_dir)
                    ));
                }
                RemoteTaskEvent::UnknownHostKey(pending) => {
                    if let Some(Modal::RemoteManager(dialog)) = &mut self.modal {
                        dialog.connecting = false;
                        dialog.host_key = Some(pending);
                        self.set_status(tr!("Confirm the server host key to continue."));
                    } else {
                        self.set_error(tr!("Connection failed: {}", pending.key));
                    }
                }
                RemoteTaskEvent::ConnectFailed(err) => {
                    if let Some(Modal::RemoteManager(dialog)) = &mut self.modal {
                        dialog.connecting = false;
                        dialog.error = Some(err.clone());
                    }
                    self.set_error(tr!("Connection failed: {}", err));
                }
                RemoteTaskEvent::Listed {
                    panel,
                    location,
                    entries,
                    push_history,
                    history_step,
                    status_override,
                    select_name,
                } => {
                    let show_hidden = self.show_hidden;
                    let dirs_first = self.dirs_first;
                    let tab = self.panels[panel].active_tab_mut();
                    tab.set_remote_listing(
                        location.clone(),
                        entries,
                        show_hidden,
                        dirs_first,
                        push_history,
                    );
                    if let Some(forward) = history_step {
                        tab.commit_history_step(forward);
                    }
                    if let Some(name) = select_name
                        && let Some(pos) = tab.entries.iter().position(|e| e.name == name)
                    {
                        tab.set_cursor(pos);
                    }
                    if let Some(msg) = status_override {
                        self.set_status(msg);
                    } else {
                        self.set_status(tr!(
                            "Remote folder: {}{}",
                            location.endpoint,
                            location.remote_dir
                        ));
                    }
                }
                RemoteTaskEvent::OpFailed { title, message } => {
                    self.set_error(format!("{}: {}", title, message));
                }
                RemoteTaskEvent::PreviewLoaded {
                    display_name,
                    remote_url,
                    bytes,
                    total_size,
                } => {
                    let status = tr!("Viewing: {}", display_name);
                    if self.push_lister_window(
                        ListerSource::RemoteBuffer {
                            display_name,
                            remote_url,
                            bytes,
                            total_size,
                        },
                        false,
                    ) {
                        self.set_status(status);
                    }
                }
            }
        }
    }

    /// 將傳輸規格加入背景作業佇列並立即輪詢啟動（若佇列空閒且未暫停）。
    fn enqueue_transfer(&mut self, ctx: &egui::Context, panel: usize, spec: TransferSpec) {
        self.active = panel;
        let summary = spec.summary();
        let kind_title = spec.kind().title();
        self.transfer_queue.enqueue(spec);
        self.transfer_queue.open = true;
        self.panels[panel].active_tab_mut().deselect_all();
        self.poll_transfer_queue(ctx);
        let remaining = self.transfer_queue.remaining_count();
        if self.transfer_queue.is_paused() {
            self.set_status(tr!(
                "Queued {}: {} ({} in queue, paused)",
                kind_title,
                summary,
                remaining
            ));
        } else {
            self.set_status(tr!(
                "Queued {}: {} ({} in queue)",
                kind_title,
                summary,
                remaining
            ));
        }
    }

    /// 以前景進度視窗啟動可轉背景的傳輸作業（複製／移動／解壓／打包）。
    fn spawn_transfer_foreground(&mut self, ctx: &egui::Context, panel: usize, spec: TransferSpec) {
        if !self.ensure_not_busy() {
            return;
        }
        self.active = panel;
        let kind = match spec.kind() {
            TransferJobKind::Copy => JobKind::Copy,
            TransferJobKind::Move => JobKind::Move,
            TransferJobKind::Extract => JobKind::Extract,
            TransferJobKind::Compress => JobKind::Compress,
            TransferJobKind::Download => JobKind::Download,
            TransferJobKind::Upload => JobKind::Upload,
        };
        let clear_cut = spec.clear_cut_on_success();
        let item = QueuedTransfer {
            id: 0,
            kind: spec.kind(),
            summary: spec.summary(),
            clear_cut_on_success: clear_cut,
            spec: Some(spec.clone()),
        };
        let repaint_ctx = ctx.clone();
        let running = spawn_transfer_worker(item, spec, move || repaint_ctx.request_repaint());
        self.job = Some(BackgroundJob {
            kind,
            channel: JobChannel::Transfer {
                item: Box::new(running.item),
                receiver: running.receiver,
            },
            cancel: running.cancel,
            pause_gate: running.pause_gate,
            progress: running.progress,
            clear_cut_on_success: clear_cut,
            started: running.started,
            paused_accum: Duration::ZERO,
            paused_since: None,
        });
    }

    fn spawn_delete_job(&mut self, ctx: &egui::Context, targets: Vec<PathBuf>, permanent: bool) {
        if !self.ensure_not_busy() {
            return;
        }
        let kind = if permanent {
            JobKind::Delete
        } else {
            JobKind::Recycle
        };
        let phase = if permanent {
            tr!("Deleting")
        } else {
            tr!("Recycling")
        };
        // 不在 UI 主執行緒遞迴掃描子樹：回收筒直接以頂層項目計數，永久刪除交由背景工作計算總量。
        let initial_items = if permanent { 0 } else { targets.len() as u64 };
        let (tx, cancel, pause_gate) = self.begin_job(kind, false, phase, initial_items, 0);
        let ctx = ctx.clone();
        thread::spawn(move || {
            let progress_tx = tx.clone();
            let repaint_ctx = ctx.clone();
            let cb_cancel = cancel.clone();
            let cb_pause = pause_gate.clone();
            let mut last_emit = Instant::now() - Duration::from_secs(1);
            let mut last_was_preparing = false;
            let preparing_text = tr!("Preparing...");
            let mut callback = move |p: &JobProgress| {
                cb_pause.wait_if_paused(&cb_cancel);
                if cb_cancel.load(Ordering::Relaxed) {
                    return;
                }
                let is_preparing = p.current == preparing_text;
                // 從「準備中...」切換到第一個實際項目時立即放行，避免被 50ms 節流吃掉。
                let left_preparing = last_was_preparing && !is_preparing;
                if left_preparing || last_emit.elapsed() >= Duration::from_millis(50) {
                    last_emit = Instant::now();
                    last_was_preparing = is_preparing;
                    let _ = progress_tx.send(JobEvent::Progress(p.clone()));
                    repaint_ctx.request_repaint();
                }
            };
            let result = if permanent {
                ops::delete_items_controlled(&targets, &cancel, &mut callback)
            } else {
                ops::recycle_items_controlled(&targets, &cancel, &mut callback)
            }
            .map_err(map_op_error);
            let _ = tx.send(JobEvent::Finished(result));
            ctx.request_repaint();
        });
    }

    fn spawn_sync_job(
        &mut self,
        ctx: &egui::Context,
        left_root: PathBuf,
        right_root: PathBuf,
        tasks: Vec<SyncTask>,
        use_trash: bool,
    ) {
        if !self.ensure_not_busy() {
            return;
        }
        let bytes_total: u64 = tasks
            .iter()
            .filter(|task| task.action != SyncAction::Skip)
            .map(|task| task.size)
            .sum();
        let (tx, cancel, pause_gate) = self.begin_job(
            JobKind::Sync,
            false,
            tr!("Preparing"),
            tasks.len() as u64,
            bytes_total,
        );
        let ctx = ctx.clone();
        thread::spawn(move || {
            let progress_tx = tx.clone();
            let repaint_ctx = ctx.clone();
            let cb_cancel = cancel.clone();
            let cb_pause = pause_gate.clone();
            let mut last_emit = Instant::now() - Duration::from_secs(1);
            let mut callback = move |p: &JobProgress| {
                cb_pause.wait_if_paused(&cb_cancel);
                if cb_cancel.load(Ordering::Relaxed) {
                    return;
                }
                if last_emit.elapsed() >= Duration::from_millis(50) {
                    last_emit = Instant::now();
                    let _ = progress_tx.send(JobEvent::Progress(p.clone()));
                    repaint_ctx.request_repaint();
                }
            };
            let result = execute_sync_controlled(
                &left_root,
                &right_root,
                &tasks,
                use_trash,
                &cancel,
                &mut callback,
            )
            .map_err(map_op_error);
            let _ = tx.send(JobEvent::Finished(result));
            ctx.request_repaint();
        });
    }

    /// 啟動背景執行緒計算雜湊並寫入校驗檔。
    fn spawn_create_checksum_job(
        &mut self,
        ctx: &egui::Context,
        panel: usize,
        sources: Vec<PathBuf>,
        base_dir: PathBuf,
        algo: ChecksumAlgo,
        output: ChecksumOutput,
    ) {
        if !self.ensure_not_busy() {
            return;
        }
        self.active = panel;
        let (tx, cancel, pause_gate) =
            self.begin_job(JobKind::CreateChecksum, false, tr!("Preparing"), 0, 0);
        let ctx = ctx.clone();
        thread::spawn(move || {
            let progress_tx = tx.clone();
            let repaint_ctx = ctx.clone();
            let cb_cancel = cancel.clone();
            let cb_pause = pause_gate.clone();
            let mut last_emit = Instant::now() - Duration::from_secs(1);
            let mut saw_work = false;
            let mut callback = move |p: JobProgress| {
                cb_pause.wait_if_paused(&cb_cancel);
                if cb_cancel.load(Ordering::Relaxed) {
                    return;
                }
                let first_work = !saw_work && p.items_total > 0;
                if first_work || last_emit.elapsed() >= Duration::from_millis(50) {
                    if first_work {
                        saw_work = true;
                    }
                    last_emit = Instant::now();
                    let _ = progress_tx.send(JobEvent::Progress(p));
                    repaint_ctx.request_repaint();
                }
            };
            let result = create_checksums_controlled(
                &sources,
                &base_dir,
                algo,
                output,
                &cancel,
                &mut callback,
            );
            let _ = tx.send(JobEvent::ChecksumCreated(result));
            ctx.request_repaint();
        });
    }

    /// 啟動背景執行緒驗證校驗檔內所有檔案。
    fn spawn_verify_checksum_job(&mut self, ctx: &egui::Context, checksum_file: PathBuf) {
        if !self.ensure_not_busy() {
            return;
        }
        let (tx, cancel, pause_gate) =
            self.begin_job(JobKind::VerifyChecksum, false, tr!("Preparing"), 0, 0);
        let ctx = ctx.clone();
        thread::spawn(move || {
            let progress_tx = tx.clone();
            let repaint_ctx = ctx.clone();
            let cb_cancel = cancel.clone();
            let cb_pause = pause_gate.clone();
            let mut last_emit = Instant::now() - Duration::from_secs(1);
            let mut saw_work = false;
            let mut callback = move |p: JobProgress| {
                cb_pause.wait_if_paused(&cb_cancel);
                if cb_cancel.load(Ordering::Relaxed) {
                    return;
                }
                let first_work = !saw_work && p.items_total > 0;
                if first_work || last_emit.elapsed() >= Duration::from_millis(50) {
                    if first_work {
                        saw_work = true;
                    }
                    last_emit = Instant::now();
                    let _ = progress_tx.send(JobEvent::Progress(p));
                    repaint_ctx.request_repaint();
                }
            };
            let result = verify_checksum_file_controlled(&checksum_file, &cancel, &mut callback);
            let _ = tx.send(JobEvent::ChecksumVerified(result));
            ctx.request_repaint();
        });
    }

    /// 啟動背景執行緒將大檔分割為 `.001`/`.002`... 與 `.crc`。
    fn spawn_split_job(
        &mut self,
        ctx: &egui::Context,
        panel: usize,
        source: PathBuf,
        dest_dir: PathBuf,
        mode: SplitMode,
        overwrite: bool,
    ) {
        if !self.ensure_not_busy() {
            return;
        }
        let (tx, cancel, pause_gate) =
            self.begin_job(JobKind::Split, false, tr!("Splitting"), 0, 0);
        let ctx = ctx.clone();
        thread::spawn(move || {
            let progress_tx = tx.clone();
            let repaint_ctx = ctx.clone();
            let cb_cancel = cancel.clone();
            let cb_pause = pause_gate.clone();
            let mut last_emit = Instant::now() - Duration::from_secs(1);
            let mut saw_work = false;
            let mut callback = move |p: &JobProgress| {
                cb_pause.wait_if_paused(&cb_cancel);
                if cb_cancel.load(Ordering::Relaxed) {
                    return;
                }
                let first_work = !saw_work && p.items_total > 0;
                if first_work || last_emit.elapsed() >= Duration::from_millis(50) {
                    if first_work {
                        saw_work = true;
                    }
                    last_emit = Instant::now();
                    let _ = progress_tx.send(JobEvent::Progress(p.clone()));
                    repaint_ctx.request_repaint();
                }
            };
            let result =
                split_file_controlled(&source, &dest_dir, mode, overwrite, &cancel, &mut callback);
            let _ = tx.send(JobEvent::SplitDone(result));
            ctx.request_repaint();
        });
        self.panels[panel].active_tab_mut().deselect_all();
    }

    /// 啟動背景執行緒將分片合併回單一檔案並執行 CRC-32 驗證。
    fn spawn_combine_job(
        &mut self,
        ctx: &egui::Context,
        panel: usize,
        plan: CombinePlan,
        dest_file: PathBuf,
        overwrite: bool,
    ) {
        if !self.ensure_not_busy() {
            return;
        }
        let (tx, cancel, pause_gate) =
            self.begin_job(JobKind::Combine, false, tr!("Combining"), 0, 0);
        let ctx = ctx.clone();
        thread::spawn(move || {
            let progress_tx = tx.clone();
            let repaint_ctx = ctx.clone();
            let cb_cancel = cancel.clone();
            let cb_pause = pause_gate.clone();
            let mut last_emit = Instant::now() - Duration::from_secs(1);
            let mut saw_work = false;
            let mut callback = move |p: &JobProgress| {
                cb_pause.wait_if_paused(&cb_cancel);
                if cb_cancel.load(Ordering::Relaxed) {
                    return;
                }
                let first_work = !saw_work && p.items_total > 0;
                if first_work || last_emit.elapsed() >= Duration::from_millis(50) {
                    if first_work {
                        saw_work = true;
                    }
                    last_emit = Instant::now();
                    let _ = progress_tx.send(JobEvent::Progress(p.clone()));
                    repaint_ctx.request_repaint();
                }
            };
            let result =
                combine_files_controlled(&plan, &dest_file, overwrite, &cancel, &mut callback);
            let _ = tx.send(JobEvent::CombineDone(result));
            ctx.request_repaint();
        });
        self.panels[panel].active_tab_mut().deselect_all();
    }

    /// 輪詢背景作業佇列，並於單筆作業完成時更新面板、剪貼簿與狀態列。
    fn poll_transfer_queue(&mut self, ctx: &egui::Context) {
        let repaint_ctx = ctx.clone();
        let completed = self
            .transfer_queue
            .poll(move || repaint_ctx.request_repaint());
        // 即使 BTM 視窗已隱藏，只要仍有背景作業進行中就定期重繪以刷新狀態列進度與耗時。
        if self.transfer_queue.active.is_some() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        if completed.is_empty() {
            return;
        }
        if self.job.is_none() && !self.transfer_queue.has_unfinished() {
            self.confirm_close_job = false;
            self.allow_close_with_job = false;
        }
        self.refresh_both_active_panels();
        for ev in completed {
            if ev.clear_cut {
                let had_system = self
                    .clipboard
                    .as_ref()
                    .map(|clip| clip.system)
                    .unwrap_or(false);
                self.clipboard = None;
                if had_system {
                    let _ = platform::clipboard_clear();
                }
            }
            match ev.status {
                FinishedStatus::Failed => self.set_error(ev.status_message),
                FinishedStatus::Succeeded | FinishedStatus::Cancelled => {
                    self.set_status(ev.status_message);
                }
            }
        }
    }

    fn poll_job(&mut self) {
        enum JobDone {
            ListsCompared(Box<ListsCompared>),
            Standard(Result<OpReport, JobFailure>),
            ChecksumCreated(Result<ChecksumCreateReport, ChecksumError>),
            ChecksumVerified(Result<ChecksumVerifyReport, ChecksumError>),
            SplitDone(Result<SplitReport, SplitError>),
            CombineDone(Result<CombineReport, SplitError>),
        }
        let mut finished: Option<(JobKind, JobDone, bool)> = None;
        if let Some(job) = self.job.as_mut() {
            match &mut job.channel {
                JobChannel::Transfer { receiver, .. } => loop {
                    match receiver.try_recv() {
                        Ok(TransferWorkerEvent::Progress(progress)) => job.progress = progress,
                        Ok(TransferWorkerEvent::Finished(result)) => {
                            let mapped = result.map_err(|err| match err {
                                TransferFailure::Cancelled(r) => JobFailure::Cancelled(r),
                                TransferFailure::Message(m) => JobFailure::Message(m),
                            });
                            finished = Some((
                                job.kind,
                                JobDone::Standard(mapped),
                                job.clear_cut_on_success,
                            ));
                            break;
                        }
                        Err(mpsc::TryRecvError::Empty) => break,
                        Err(mpsc::TryRecvError::Disconnected) => {
                            finished = Some((
                                job.kind,
                                JobDone::Standard(Err(JobFailure::Message(
                                    tr!("worker ended unexpectedly").to_string(),
                                ))),
                                job.clear_cut_on_success,
                            ));
                            break;
                        }
                    }
                },
                JobChannel::Other(receiver) => loop {
                    match receiver.try_recv() {
                        Ok(JobEvent::Progress(progress)) => job.progress = progress,
                        Ok(JobEvent::Finished(result)) => {
                            finished = Some((
                                job.kind,
                                JobDone::Standard(result),
                                job.clear_cut_on_success,
                            ));
                            break;
                        }
                        Ok(JobEvent::ListsCompared(result)) => {
                            finished = Some((
                                job.kind,
                                JobDone::ListsCompared(result),
                                job.clear_cut_on_success,
                            ));
                            break;
                        }
                        Ok(JobEvent::ChecksumCreated(result)) => {
                            finished = Some((
                                job.kind,
                                JobDone::ChecksumCreated(result),
                                job.clear_cut_on_success,
                            ));
                            break;
                        }
                        Ok(JobEvent::ChecksumVerified(result)) => {
                            finished = Some((
                                job.kind,
                                JobDone::ChecksumVerified(result),
                                job.clear_cut_on_success,
                            ));
                            break;
                        }
                        Ok(JobEvent::SplitDone(result)) => {
                            finished = Some((
                                job.kind,
                                JobDone::SplitDone(result),
                                job.clear_cut_on_success,
                            ));
                            break;
                        }
                        Ok(JobEvent::CombineDone(result)) => {
                            finished = Some((
                                job.kind,
                                JobDone::CombineDone(result),
                                job.clear_cut_on_success,
                            ));
                            break;
                        }
                        Err(mpsc::TryRecvError::Empty) => break,
                        Err(mpsc::TryRecvError::Disconnected) => {
                            finished = Some((
                                job.kind,
                                JobDone::Standard(Err(JobFailure::Message(
                                    tr!("worker ended unexpectedly").to_string(),
                                ))),
                                job.clear_cut_on_success,
                            ));
                            break;
                        }
                    }
                },
            }
        }
        let Some((kind, done, clear_cut)) = finished else {
            return;
        };
        self.job = None;
        if !self.transfer_queue.has_unfinished() {
            self.confirm_close_job = false;
            self.allow_close_with_job = false;
        }
        self.refresh_both_active_panels();
        match done {
            JobDone::Standard(Ok(report)) => {
                if clear_cut {
                    let had_system = self
                        .clipboard
                        .as_ref()
                        .map(|clip| clip.system)
                        .unwrap_or(false);
                    self.clipboard = None;
                    if had_system {
                        let _ = platform::clipboard_clear();
                    }
                }
                self.set_status(format_job_success(kind, &report));
            }
            JobDone::Standard(Err(JobFailure::Cancelled(report))) => {
                self.set_status(format_job_cancelled(kind, &report));
            }
            JobDone::Standard(Err(JobFailure::Message(message))) => {
                self.fail(tr!("{} failed", kind.title()), message);
            }
            JobDone::ListsCompared(result) => {
                if self.panels[LEFT].active_tab().path == result.left_root
                    && self.panels[RIGHT].active_tab().path == result.right_root
                {
                    self.apply_list_comparison(&result.comparison, false);
                } else {
                    self.set_status(tr!(
                        "Compare lists: panel folders changed, result discarded"
                    ));
                }
            }
            JobDone::ChecksumCreated(Ok(report)) => {
                if report.entries.len() == 1 && report.files_written == 1 {
                    let entry = &report.entries[0];
                    let out_name = entry
                        .output_file
                        .file_name()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_else(|| display_path(&entry.output_file));
                    self.set_status(tr!(
                        "Created {} checksum -> {} ({})",
                        report.algo.label(),
                        out_name,
                        &entry.digest
                    ));
                } else {
                    self.set_status(tr!(
                        "Created {} checksums for {} file(s) ({} file(s) written, {})",
                        report.algo.label(),
                        report.entries.len(),
                        report.files_written,
                        format_size(report.bytes_processed)
                    ));
                }
            }
            JobDone::ChecksumCreated(Err(ChecksumError::Cancelled { done_files, .. })) => {
                if done_files > 0 {
                    self.set_status(tr!(
                        "{} cancelled ({} file(s) hashed)",
                        kind.title(),
                        done_files
                    ));
                } else {
                    self.set_status(tr!("{} cancelled", kind.title()));
                }
            }
            JobDone::ChecksumCreated(Err(ChecksumError::Message(message))) => {
                self.fail(tr!("{} failed", kind.title()), message);
            }
            JobDone::ChecksumVerified(Ok(report)) => {
                if report.has_failures() {
                    self.set_error(tr!(
                        "Verify finished: {} OK, {} mismatch, {} missing, {} error(s)",
                        report.ok_count,
                        report.mismatch_count,
                        report.missing_count,
                        report.error_count
                    ));
                } else {
                    self.set_status(tr!(
                        "Verify passed: all {} file(s) OK ({})",
                        report.ok_count,
                        format_size(report.bytes_processed)
                    ));
                }
                self.modal = Some(Modal::VerifyChecksum(VerifyChecksumDialog {
                    report,
                    only_errors: false,
                    copied_notice: false,
                }));
            }
            JobDone::ChecksumVerified(Err(ChecksumError::Cancelled { done_files, .. })) => {
                if done_files > 0 {
                    self.set_status(tr!(
                        "{} cancelled ({} file(s) verified)",
                        kind.title(),
                        done_files
                    ));
                } else {
                    self.set_status(tr!("{} cancelled", kind.title()));
                }
            }
            JobDone::ChecksumVerified(Err(ChecksumError::Message(message))) => {
                self.fail(tr!("{} failed", kind.title()), message);
            }
            JobDone::SplitDone(Ok(report)) => {
                self.set_status(tr!(
                    "Split into {} part(s) + .crc ({}, CRC-32 {})",
                    report.parts.len(),
                    format_size(report.total_bytes),
                    format!("{:08X}", report.crc32)
                ));
            }
            JobDone::SplitDone(Err(SplitError::Cancelled { .. })) => {
                self.set_status(tr!("{} cancelled", kind.title()));
            }
            JobDone::SplitDone(Err(SplitError::Message(message))) => {
                self.fail(tr!("{} failed", kind.title()), message);
            }
            JobDone::CombineDone(Ok(report)) => match report.verification {
                CombineVerification::VerifiedOk { crc32 } => {
                    self.set_status(tr!(
                        "Combined {} part(s) -> {} ({}, CRC-32 {} OK)",
                        report.parts_count,
                        report
                            .dest_file
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| display_path(&report.dest_file)),
                        format_size(report.total_bytes),
                        format!("{crc32:08X}")
                    ));
                }
                CombineVerification::NoCrcFile { actual_crc32 } => {
                    self.set_status(tr!(
                        "Combined {} part(s) -> {} ({}, no .crc file, CRC-32 {})",
                        report.parts_count,
                        report
                            .dest_file
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| display_path(&report.dest_file)),
                        format_size(report.total_bytes),
                        format!("{actual_crc32:08X}")
                    ));
                }
                CombineVerification::Mismatch {
                    expected_size,
                    actual_size,
                    expected_crc32,
                    actual_crc32,
                } => {
                    let msg = tr!(
                        "Combined {} part(s) into '{}', but CRC verification failed!\nExpected size: {} bytes, actual: {} bytes\nExpected CRC-32: {}, actual: {}",
                        report.parts_count,
                        display_path(&report.dest_file),
                        expected_size,
                        actual_size,
                        format!("{expected_crc32:08X}"),
                        format!("{actual_crc32:08X}")
                    );
                    self.fail(tr!("CRC verification failed"), msg);
                }
            },
            JobDone::CombineDone(Err(SplitError::Cancelled { .. })) => {
                self.set_status(tr!("{} cancelled", kind.title()));
            }
            JobDone::CombineDone(Err(SplitError::Message(message))) => {
                self.fail(tr!("{} failed", kind.title()), message);
            }
        }
    }

    fn job_ui(&mut self, ctx: &egui::Context) {
        let (title, progress, elapsed, paused, can_bg, queue_accepts) = match self.job.as_ref() {
            Some(job) => (
                tr!("{} - in progress", job.kind.title()),
                job.progress.clone(),
                job.elapsed_secs(),
                job.is_paused(),
                job.can_send_to_background(),
                self.transfer_queue.can_adopt(),
            ),
            None => return,
        };
        let mut cancel_clicked = false;
        let mut toggle_pause_clicked = false;
        let mut send_bg_clicked = false;
        egui::Window::new(title)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .default_width(480.0)
            .show(ctx, |ui| {
                let status_line = if paused {
                    format!(
                        "{} {} ({})",
                        progress.phase,
                        progress.current,
                        tr!("Paused")
                    )
                } else {
                    format!("{} {}", progress.phase, progress.current)
                };
                ui.label(RichText::new(status_line).small().color(text_gray()));
                let items_text = if progress.items_total > 0 {
                    tr!("{}/{} items", progress.items_done, progress.items_total)
                } else {
                    tr!("{} items", progress.items_done)
                };
                ui.add(
                    egui::ProgressBar::new(progress.items_ratio())
                        .show_percentage()
                        .text(items_text),
                );
                if progress.bytes_total > 0 {
                    let bytes_text = format!(
                        "{} / {}",
                        format_size_short(progress.bytes_done),
                        format_size_short(progress.bytes_total)
                    );
                    ui.add(
                        egui::ProgressBar::new(progress.bytes_ratio())
                            .show_percentage()
                            .text(bytes_text),
                    );
                }
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(tr!("Elapsed: {}s", elapsed))
                            .small()
                            .color(text_gray()),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if skin::button(ui, tr!("Cancel")).clicked() {
                            cancel_clicked = true;
                        }
                        if can_bg {
                            let bg_resp = skin::enabled_button(
                                ui,
                                queue_accepts,
                                tr!("Background"),
                                Tone::Silver,
                            );
                            if bg_resp.clicked() {
                                send_bg_clicked = true;
                            }
                            if !queue_accepts {
                                bg_resp.on_disabled_hover_text(tr!(
                                    "Background Transfer Manager already has an active transfer."
                                ));
                            }
                        }
                        let pause_label = if paused { tr!("Resume") } else { tr!("Pause") };
                        let pause_tone = if paused { Tone::Blue } else { Tone::Silver };
                        if skin::button_tone(ui, pause_label, pause_tone).clicked() {
                            toggle_pause_clicked = true;
                        }
                    });
                });
            });
        if cancel_clicked {
            if let Some(job) = self.job.as_ref() {
                job.cancel_and_wake();
            }
            self.set_status(tr!("Cancelling..."));
        } else if send_bg_clicked
            && self.transfer_queue.can_adopt()
            && self
                .job
                .as_ref()
                .is_some_and(BackgroundJob::can_send_to_background)
            && let Some(job) = self.job.take()
            && let Some(running) = job.into_running_transfer()
            && self.transfer_queue.adopt_transfer(running)
        {
            self.set_status(tr!("Moved operation to Background Transfer Manager"));
        } else if toggle_pause_clicked {
            let now_paused = self.job.as_mut().map(|job| {
                job.toggle_pause();
                job.is_paused()
            });
            if let Some(is_paused) = now_paused {
                self.set_status(if is_paused {
                    tr!("Operation paused")
                } else {
                    tr!("Operation resumed")
                });
            }
        }
        ctx.request_repaint_after(Duration::from_millis(100));
    }

    /// 非模態浮動視窗：Background Transfer Manager（背景作業佇列）。
    fn transfer_queue_ui(&mut self, ctx: &egui::Context) {
        if !self.transfer_queue.open {
            return;
        }
        let mut hide_clicked = false;
        let mut toggle_pause = false;
        let mut cancel_active = false;
        let mut clear_history = false;
        let mut move_up_id: Option<u64> = None;
        let mut move_down_id: Option<u64> = None;
        let mut remove_id: Option<u64> = None;
        let mut retry_id: Option<u64> = None;

        let is_paused = self.transfer_queue.is_paused();
        let has_active = self.transfer_queue.active.is_some();
        let active_cancelling = self.transfer_queue.is_active_cancelling();
        let has_history = !self.transfer_queue.history.is_empty();
        let pending_len = self.transfer_queue.pending.len();

        egui::Window::new(tr!("Background Transfer Manager"))
            .collapsible(false)
            .resizable(true)
            .default_width(540.0)
            .min_width(440.0)
            .show(ctx, |ui| {
                skin::dialog_header_strip(ui, tr!("Background Transfer Manager"));

                // 頂部控制列：暫停／恢復、取消目前作業、清除已完成紀錄、隱藏視窗。
                ui.horizontal(|ui| {
                    let pause_label = if is_paused {
                        tr!("Resume")
                    } else {
                        tr!("Pause")
                    };
                    let pause_tone = if is_paused { Tone::Blue } else { Tone::Silver };
                    if skin::button_tone(ui, pause_label, pause_tone).clicked() {
                        toggle_pause = true;
                    }
                    let cancel_label = if active_cancelling {
                        tr!("Cancelling...")
                    } else {
                        tr!("Cancel current")
                    };
                    if skin::enabled_button(
                        ui,
                        has_active && !active_cancelling,
                        cancel_label,
                        Tone::Red,
                    )
                    .clicked()
                    {
                        cancel_active = true;
                    }
                    if skin::enabled_button(ui, has_history, tr!("Clear done"), Tone::Silver)
                        .clicked()
                    {
                        clear_history = true;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if skin::button(ui, tr!("Hide")).clicked() {
                            hide_clicked = true;
                        }
                    });
                });

                ui.add_space(6.0);
                ui.separator();

                // 目前執行中的作業區
                if let Some(active) = self.transfer_queue.active.as_ref() {
                    let badge = if is_paused {
                        tr!("[{}] {} (Paused)", active.item.kind.title(), active.item.summary)
                    } else {
                        tr!("[{}] {}", active.item.kind.title(), active.item.summary)
                    };
                    ui.label(RichText::new(badge).strong());
                    ui.label(
                        RichText::new(format!(
                            "{} {}",
                            active.progress.phase, active.progress.current
                        ))
                        .small()
                        .color(text_gray()),
                    );
                    let items_text = if active.progress.items_total > 0 {
                        tr!(
                            "{}/{} items",
                            active.progress.items_done,
                            active.progress.items_total
                        )
                    } else {
                        tr!("{} items", active.progress.items_done)
                    };
                    ui.add(
                        egui::ProgressBar::new(active.progress.items_ratio())
                            .show_percentage()
                            .text(items_text),
                    );
                    if active.progress.bytes_total > 0 {
                        let bytes_text = format!(
                            "{} / {}",
                            format_size_short(active.progress.bytes_done),
                            format_size_short(active.progress.bytes_total)
                        );
                        ui.add(
                            egui::ProgressBar::new(active.progress.bytes_ratio())
                                .show_percentage()
                                .text(bytes_text),
                        );
                    }
                    ui.label(
                        RichText::new(tr!("Elapsed: {}s", active.elapsed_secs()))
                            .small()
                            .color(text_gray()),
                    );
                } else if pending_len > 0 && is_paused {
                    ui.label(
                        RichText::new(tr!("Queue is paused ({} pending)", pending_len))
                            .strong()
                            .color(Color32::from_rgb(180, 100, 0)),
                    );
                } else if pending_len == 0 && !has_history {
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(tr!(
                            "No transfers queued. Use Queue (F2) in Copy, Move, Extract, or Pack dialogs, or click Background on a running job."
                        ))
                        .small()
                        .color(text_gray()),
                    );
                    ui.add_space(6.0);
                } else {
                    ui.label(
                        RichText::new(tr!("Idle - all queued transfers finished."))
                            .small()
                            .color(text_gray()),
                    );
                }

                // 待執行佇列清單
                if pending_len > 0 {
                    ui.add_space(6.0);
                    ui.separator();
                    ui.label(RichText::new(tr!("Queued ({})", pending_len)).strong());
                    egui::ScrollArea::vertical()
                        .id_salt("btm_pending_scroll")
                        .max_height(150.0)
                        .show(ui, |ui| {
                            for (idx, item) in self.transfer_queue.pending.iter().enumerate() {
                                ui.push_id(item.id, |ui| {
                                    // 先在右側配置固定按鈕，再以截斷文字佔滿剩餘空間，避免長路徑把按鈕推出視窗。
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if skin::small_button(ui, tr!("Remove")).clicked() {
                                            remove_id = Some(item.id);
                                        }
                                        if idx + 1 < pending_len
                                            && skin::small_button(ui, tr!("Down")).clicked()
                                        {
                                            move_down_id = Some(item.id);
                                        }
                                        if idx > 0 && skin::small_button(ui, tr!("Up")).clicked() {
                                            move_up_id = Some(item.id);
                                        }
                                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                            let line = format!(
                                                "{}. [{}] {}",
                                                idx + 1,
                                                item.kind.title(),
                                                item.summary
                                            );
                                            ui.add(egui::Label::new(&line).truncate())
                                                .on_hover_text(&line);
                                        });
                                    });
                                });
                            }
                        });
                }

                // 已完成／取消／失敗紀錄
                if has_history {
                    ui.add_space(6.0);
                    ui.separator();
                    ui.label(
                        RichText::new(tr!("Completed ({})", self.transfer_queue.history.len()))
                            .strong(),
                    );
                    egui::ScrollArea::vertical()
                        .id_salt("btm_history_scroll")
                        .max_height(140.0)
                        .show(ui, |ui| {
                            for item in &self.transfer_queue.history {
                                ui.push_id(item.id, |ui| {
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if item.status != FinishedStatus::Succeeded
                                            && item.spec.is_some()
                                            && skin::small_button(ui, tr!("Retry")).clicked()
                                        {
                                            retry_id = Some(item.id);
                                        }
                                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                            let (tag, color) = match item.status {
                                                FinishedStatus::Succeeded => {
                                                    (tr!("OK"), Color32::from_rgb(30, 130, 60))
                                                }
                                                FinishedStatus::Cancelled => (
                                                    tr!("Cancelled"),
                                                    Color32::from_rgb(170, 110, 0),
                                                ),
                                                FinishedStatus::Failed => {
                                                    (tr!("Failed"), error_red())
                                                }
                                            };
                                            ui.colored_label(color, format!("[{tag}]"));
                                            let summary = format!(
                                                "[{}] {} ({}s)",
                                                item.kind.title(),
                                                item.summary,
                                                item.elapsed_secs
                                            );
                                            ui.add(egui::Label::new(&summary).truncate())
                                                .on_hover_text(&item.message);
                                        });
                                    });
                                });
                            }
                        });
                }
            });

        if hide_clicked {
            self.transfer_queue.open = false;
        }
        if toggle_pause {
            self.transfer_queue.toggle_pause();
            if !self.transfer_queue.is_paused() {
                self.poll_transfer_queue(ctx);
            }
            self.set_status(if self.transfer_queue.is_paused() {
                tr!("Transfer queue paused")
            } else {
                tr!("Transfer queue resumed")
            });
        }
        if cancel_active && self.transfer_queue.cancel_active() {
            self.set_status(tr!("Cancelling active queued transfer..."));
        }
        if clear_history {
            self.transfer_queue.clear_history();
        }
        if let Some(id) = move_up_id {
            self.transfer_queue.move_pending_up(id);
        }
        if let Some(id) = move_down_id {
            self.transfer_queue.move_pending_down(id);
        }
        if let Some(id) = remove_id {
            self.transfer_queue.remove_pending(id);
        }
        if let Some(id) = retry_id
            && self.transfer_queue.retry_history(id).is_some()
        {
            self.poll_transfer_queue(ctx);
            self.set_status(tr!("Transfer re-queued"));
        }
    }

    /// 攔截視窗關閉請求：若仍有前景或背景佇列工作在執行，先取消關閉並跳出確認對話框。
    fn handle_close_request(&mut self, ctx: &egui::Context) {
        if !ctx.input(|i| i.viewport().close_requested()) {
            return;
        }
        if (self.job.is_some() || self.transfer_queue.has_unfinished())
            && !self.allow_close_with_job
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.confirm_close_job = true;
        }
    }

    /// 背景工作進行中嘗試關閉視窗時的確認對話框。
    fn close_confirm_ui(&mut self, ctx: &egui::Context) {
        if !self.confirm_close_job {
            return;
        }
        let fg_title = self.job.as_ref().map(|job| job.kind.title());
        let queue_remaining = self.transfer_queue.remaining_count();
        if fg_title.is_none() && queue_remaining == 0 {
            self.confirm_close_job = false;
            return;
        }
        let mut keep_running = ctx.input(|i| i.key_pressed(Key::Escape));
        let mut cancel_and_exit = false;
        egui::Window::new(tr!("Close RSCommander?"))
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .order(egui::Order::Foreground)
            .default_width(420.0)
            .show(ctx, |ui| {
                let prompt = match (fg_title, queue_remaining) {
                    (Some(kind_title), 0) => tr!(
                        "A background operation ({}) is still in progress. Closing now will cancel it.",
                        kind_title
                    ),
                    (None, count) => tr!(
                        "{} queued background transfer(s) are still pending or running. Closing now will cancel them.",
                        count
                    ),
                    (Some(kind_title), count) => tr!(
                        "A background operation ({}) and {} queued transfer(s) are still active. Closing now will cancel them.",
                        kind_title,
                        count
                    ),
                };
                ui.label(prompt);
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if skin::button(ui, tr!("Continue running")).clicked() {
                        keep_running = true;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if skin::button_tone(ui, tr!("Cancel job and exit"), skin::Tone::Red)
                            .clicked()
                        {
                            cancel_and_exit = true;
                        }
                    });
                });
            });
        if cancel_and_exit {
            if let Some(job) = self.job.as_ref() {
                job.cancel_and_wake();
            }
            self.transfer_queue.cancel_all();
            self.allow_close_with_job = true;
            self.confirm_close_job = false;
            self.set_status(tr!("Cancelling..."));
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else if keep_running {
            self.confirm_close_job = false;
        }
    }

    fn show_help(&mut self) {
        let text = self.keymap.help_text();
        self.show_message(tr!("RSCommander Help - Keyboard & Commands"), text);
    }

    fn execute_command_line(&mut self) {
        let command = self.cmdline.trim().to_string();
        if command.is_empty() {
            self.open_cursor(false, false);
            return;
        }
        if self.cmd_history.last().map(|s| s.as_str()) != Some(command.as_str()) {
            self.cmd_history.push(command.clone());
            let limit = self.prefs.command_history_limit.max(1);
            if self.cmd_history.len() > limit {
                let drain = self.cmd_history.len() - limit;
                self.cmd_history.drain(0..drain);
            }
        }
        let lower = command.to_lowercase();
        if lower == "cd" || lower.starts_with("cd ") {
            let arg = command[2..].trim().trim_matches('"');
            let base = self.active_path();
            let target = if arg.is_empty() {
                std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
                    .map(PathBuf::from)
                    .unwrap_or_else(fallback_dir)
            } else {
                resolve_typed_path(&base, arg)
            };
            self.navigate_panel(self.active, &target);
        } else if lower.starts_with("md ") || lower.starts_with("mkdir ") {
            let name = command
                .split_once(' ')
                .map(|x| x.1)
                .unwrap_or("")
                .trim()
                .trim_matches('"');
            if name.is_empty() {
                self.set_error(tr!("Usage: md <name>"));
            } else {
                let base = self.active_path();
                match ops::create_directory(&base, name) {
                    Ok(_) => {
                        self.refresh_active_panel();
                        self.set_status(tr!("Created folder: {}", name));
                    }
                    Err(err) => self.set_error(tr!("Cannot create folder: {}", err)),
                }
            }
        } else if lower == "rd" || lower.starts_with("rd ") || lower.starts_with("rmdir ") {
            let arg = command
                .split_once(' ')
                .map(|x| x.1)
                .unwrap_or("")
                .trim()
                .trim_matches('"');
            if arg.is_empty() {
                self.set_error(tr!("Usage: rd <empty folder>"));
            } else {
                let base = self.active_path();
                let target = resolve_typed_path(&base, arg);
                let result = (|| -> std::io::Result<()> {
                    let meta = std::fs::symlink_metadata(&target)?;
                    if !meta.is_dir() {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidInput,
                            tr!("Not a folder"),
                        ));
                    }
                    if std::fs::read_dir(&target)?.next().is_some() {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::DirectoryNotEmpty,
                            tr!("Folder is not empty"),
                        ));
                    }
                    std::fs::remove_dir(&target)
                })();
                match result {
                    Ok(()) => {
                        self.refresh_active_panel();
                        self.set_status(tr!("Removed folder: {}", arg));
                    }
                    Err(err) => self.set_error(tr!("Cannot remove folder: {}", err)),
                }
            }
        } else {
            let cwd = self.active_path();
            match platform::spawn_shell_command(&command, &cwd) {
                Ok(()) => self.set_status(tr!("Started: {}", command)),
                Err(err) => self.set_error(tr!("Cannot start command: {}", err)),
            }
        }
        self.cmdline.clear();
    }

    // ------------------------------------------------------------------
    // Keyboard handling
    // ------------------------------------------------------------------

    fn handle_keyboard(&mut self, ctx: &egui::Context) {
        if self.modal.is_some() || self.job.is_some() || self.inline_rename.is_some() {
            return;
        }
        let events = ctx.input(|i| i.events.clone());
        let wants_kb = ctx.egui_wants_keyboard_input();
        for event in events {
            match event {
                egui::Event::Text(text) => {
                    if wants_kb {
                        continue;
                    }
                    if text.trim().is_empty() || text.chars().any(|c| c.is_control()) {
                        continue;
                    }
                    self.pending_inline_rename = None;
                    self.handle_quick_search(&text);
                }
                egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => {
                    self.pending_inline_rename = None;
                    self.handle_key(ctx, key, modifiers, wants_kb);
                }
                _ => {}
            }
        }
        if let Some(at) = self.quick_search_at
            && at.elapsed() > Duration::from_millis(1400)
        {
            self.quick_search.clear();
            self.quick_search_at = None;
        }
    }

    fn handle_quick_search(&mut self, text: &str) {
        let reset = self
            .quick_search_at
            .map(|at| at.elapsed() > Duration::from_millis(1400))
            .unwrap_or(true);
        if reset {
            self.quick_search.clear();
        }
        self.quick_search.push_str(text);
        self.quick_search_at = Some(Instant::now());
        let buffer = self.quick_search.clone();
        let active = self.active;
        let found = self.panels[active].active_tab_mut().quick_search(&buffer);
        if found {
            self.set_status(tr!("Quick search: {}", buffer));
        } else {
            self.set_status(tr!("Quick search (no match): {}", buffer));
        }
    }

    fn handle_key(&mut self, ctx: &egui::Context, key: Key, m: egui::Modifiers, wants_kb: bool) {
        let shortcut = Shortcut::from_event(key, m);
        // 文字框有焦點時只處理功能鍵與「設定」（Cmd+, 等），其餘按鍵交給文字框。
        if let Some(command) = self.keymap.lookup(shortcut)
            && (!wants_kb || shortcut.is_function_key() || command == Command::Settings)
        {
            self.run_command(ctx, command);
            return;
        }
        if wants_kb || shortcut.is_function_key() {
            return;
        }

        if m.alt {
            return;
        }

        match key {
            Key::Tab => {
                if !m.shift {
                    if self.quick_view.is_some() {
                        self.quick_view = None;
                    }
                    self.switch_active_panel();
                }
            }
            Key::Escape => {
                if !self.quick_search.is_empty() {
                    self.quick_search.clear();
                    self.quick_search_at = None;
                    self.set_status(tr!("Quick search cleared"));
                } else {
                    let active = self.active;
                    if !self.panels[active].active_tab().filter.is_empty() {
                        let show_hidden = self.show_hidden;
                        let dirs_first = self.dirs_first;
                        self.panels[active].active_tab_mut().set_filter(
                            String::new(),
                            show_hidden,
                            dirs_first,
                        );
                        self.set_status(tr!("Filter cleared"));
                    } else if self.quick_view.is_some() {
                        self.quick_view = None;
                        self.set_status(tr!("Quick View closed"));
                    } else {
                        self.status.clear();
                    }
                }
            }
            Key::Enter => {
                self.open_cursor(false, m.shift);
            }
            Key::Backspace => {
                self.go_up_panel(self.active);
            }
            Key::Delete => {
                self.start_delete(m.shift);
            }
            Key::Insert | Key::Space => {
                self.toggle_select_cursor();
            }
            Key::ArrowDown => {
                self.panels[self.active].active_tab_mut().move_cursor(1);
            }
            Key::ArrowUp => {
                self.panels[self.active].active_tab_mut().move_cursor(-1);
            }
            Key::PageDown => {
                self.panels[self.active].active_tab_mut().move_cursor(20);
            }
            Key::PageUp => {
                self.panels[self.active].active_tab_mut().move_cursor(-20);
            }
            Key::Home => {
                self.panels[self.active].active_tab_mut().set_cursor(0);
            }
            Key::End => {
                let len = self.panels[self.active].active_tab().entries.len();
                self.panels[self.active]
                    .active_tab_mut()
                    .set_cursor(len.saturating_sub(1));
            }
            _ => {}
        }
    }

    /// 執行快速鍵對應的指令。
    fn run_command(&mut self, ctx: &egui::Context, command: Command) {
        let active = self.active;
        match command {
            Command::DrivesLeft => self.start_drive_picker(LEFT),
            Command::DrivesRight => self.start_drive_picker(RIGHT),
            Command::Back => self.go_back_panel(active),
            Command::Forward => self.go_forward_panel(active),
            Command::GoUp => self.go_up_panel(active),
            Command::OpenCursor => self.open_cursor(false, false),
            Command::OpenInNewTab => self.open_cursor(true, false),
            Command::SwapDirs => self.swap_dirs(),
            Command::SwapPanels => self.swap_panels(),
            Command::NewTab => self.new_tab_panel(active, true, None),
            Command::NewTabBackground => self.new_tab_panel(active, false, None),
            Command::CloseTab => {
                let idx = self.panels[active].active;
                self.close_tab_panel(active, idx);
            }
            Command::NextTab => self.panels[active].next_tab(),
            Command::PrevTab => self.panels[active].prev_tab(),
            Command::DirectoryHotlist => self.start_hotlist(active),
            Command::SelectAll => self.panels[active].active_tab_mut().select_all(),
            Command::DeselectAll => self.panels[active].active_tab_mut().deselect_all(),
            Command::SelectMask => self.start_select_mask(true),
            Command::DeselectMask => self.start_select_mask(false),
            Command::SelectSameExt => self.panels[active]
                .active_tab_mut()
                .select_same_extension(true),
            Command::DeselectSameExt => self.panels[active]
                .active_tab_mut()
                .select_same_extension(false),
            Command::QuickFilter => self.start_quick_filter(),
            Command::SortName => self.sort_active(SortColumn::Name),
            Command::SortExt => self.sort_active(SortColumn::Ext),
            Command::SortDate => self.sort_active(SortColumn::Date),
            Command::SortSize => self.sort_active(SortColumn::Size),
            Command::Refresh => self.refresh_active_panel(),
            Command::QuickView => self.toggle_quick_view(),
            Command::QuickViewWindow => self.pop_out_quick_view(),
            Command::CompareLists => self.start_compare_lists(false),
            Command::CompareListsRecursive => self.spawn_compare_lists_job(ctx),
            Command::HideSame => self.start_compare_lists(true),
            Command::CopyPathToCommandLine => {
                self.cmdline = self.active_path().display().to_string();
                self.set_status(tr!("Current path copied to command line."));
            }
            Command::CalculateSpace => self.calculate_space(),
            Command::ViewModeBrief => self.set_panel_view_mode(active, ViewMode::Brief),
            Command::ViewModeFull => self.set_panel_view_mode(active, ViewMode::Full),
            Command::ViewModeThumbnails => self.set_panel_view_mode(active, ViewMode::Thumbnails),
            Command::View => self.view_cursor(),
            Command::Edit => self.edit_cursor(),
            Command::NewFile => self.start_new_file(),
            Command::Copy => self.start_copy(),
            Command::CopyInPlace => self.start_copy_in_place(),
            Command::Pack => self.start_pack(),
            Command::Move => self.start_move(false),
            Command::RenameInPlace => self.start_move(true),
            Command::NewFolder => self.start_mkdir(false),
            Command::NewFolderInOtherPanel => self.start_mkdir(true),
            Command::Delete => self.start_delete(false),
            Command::DeletePermanently => self.start_delete(true),
            Command::MultiRename => self.start_multi_rename(),
            Command::CopyFiles => self.copy_selection_to_clipboard(false),
            Command::CutFiles => self.copy_selection_to_clipboard(true),
            Command::PasteFiles => self.paste_clipboard(),
            Command::Properties => self.show_properties(),
            Command::Help => self.show_help(),
            Command::Settings => self.start_settings(),
            Command::FindFiles => self.start_finder(),
            Command::Compare => self.start_compare(),
            Command::SyncDirs => self.start_sync_dirs(),
            Command::CreateChecksum => self.start_create_checksum(),
            Command::VerifyChecksum => self.start_verify_checksum(ctx),
            Command::SplitFile => self.start_split_file(),
            Command::CombineFiles => self.start_combine_files(),
            Command::CommandHistory => self.show_command_history(),
            Command::TransferManager => self.toggle_transfer_manager(),
            Command::RemoteConnect => self.start_remote_manager(),
            Command::RemoteDisconnect => self.disconnect_remote_panel(self.active),
        }
    }

    // ------------------------------------------------------------------
    // Actions from UI widgets
    // ------------------------------------------------------------------

    /// 取消預約中與進行中的就地編輯檔名狀態。
    fn cancel_inline_rename(&mut self) {
        self.pending_inline_rename = None;
        self.inline_rename = None;
    }

    /// 每幀檢查慢點兩下預約是否已超過雙擊等待時間，並驗證進行中的編輯狀態是否仍有效。
    fn poll_inline_rename(&mut self, ctx: &egui::Context) {
        if self.modal.is_some() || self.job.is_some() {
            // 編輯到一半被對話框或背景工作打斷時，提示使用者輸入內容已捨棄。
            if self
                .inline_rename
                .as_ref()
                .is_some_and(|st| st.buffer != st.original_name)
            {
                self.set_status(tr!("Inline rename cancelled."));
            }
            self.cancel_inline_rename();
            return;
        }
        // 驗證進行中的就地編輯是否仍對應目前面板與分頁的同一項目。
        if let Some(state) = &self.inline_rename {
            let valid = self.active == state.panel
                && self.panels[state.panel].active == state.tab_idx
                && !self.panels[state.panel].active_tab().is_archive()
                && !self.panels[state.panel].active_tab().in_search_feed()
                && self.panels[state.panel]
                    .active_tab()
                    .entries
                    .iter()
                    .any(|e| e.path == state.path);
            if !valid {
                self.inline_rename = None;
            }
        }
        // 檢查預約中的慢點兩下是否到期。
        let Some(pending) = self.pending_inline_rename.clone() else {
            return;
        };
        let prefs = self.effective_prefs();
        let still_valid = prefs.slow_click_rename
            && !prefs.single_click_open
            && self.active == pending.panel
            && self.panels[pending.panel].active == pending.tab_idx
            && !self.panels[pending.panel].active_tab().is_archive()
            && !self.panels[pending.panel].active_tab().in_search_feed()
            && self.panels[pending.panel]
                .active_tab()
                .cursor_entry()
                .is_some_and(|e| e.path == pending.path && e.name == pending.name);
        if !still_valid {
            self.pending_inline_rename = None;
            return;
        }
        let now = Instant::now();
        if now >= pending.trigger_at {
            self.pending_inline_rename = None;
            self.inline_rename = Some(InlineRenameState {
                panel: pending.panel,
                tab_idx: pending.tab_idx,
                path: pending.path,
                original_name: pending.name.clone(),
                buffer: pending.name,
                is_dir: pending.is_dir,
                needs_init_focus: true,
                undrawn_frames: 0,
            });
            ctx.request_repaint();
        } else {
            ctx.request_repaint_after(pending.trigger_at.saturating_duration_since(now));
        }
    }

    /// 處理就地編輯輸入框回傳的提交或取消事件。
    fn handle_inline_rename_event(&mut self, event: InlineRenameEvent) {
        match event {
            InlineRenameEvent::Cancel => {
                self.inline_rename = None;
            }
            InlineRenameEvent::Commit { keep_open_on_error } => {
                self.commit_inline_rename(keep_open_on_error);
            }
        }
    }

    /// 執行就地改名並刷新面板與游標位置。
    fn commit_inline_rename(&mut self, keep_open_on_error: bool) {
        let Some(mut state) = self.inline_rename.take() else {
            return;
        };
        // 先以原始內容比對，避免原名含前後空白時未修改也被 trim 後改名。
        if state.buffer == state.original_name {
            return;
        }
        let new_name = state.buffer.trim().to_string();
        // 失焦時內容為空：靜默結束編輯。
        if new_name.is_empty() && !keep_open_on_error {
            return;
        }
        let panel = state.panel;
        let tab_idx = state.tab_idx;
        // 遠端面板慢點兩下就地改名：驗證遠端檔名後非同步呼叫遠端 rename。
        if let Some(rem) = self.panels[panel]
            .tabs
            .get(tab_idx)
            .and_then(|tab| tab.remote_location().cloned())
        {
            match validate_remote_segment(&new_name) {
                Ok(valid) => {
                    self.spawn_remote_rename(panel, rem, state.original_name, valid.to_string());
                }
                Err(err) => {
                    self.set_error(tr!("Cannot rename {}: {}", state.original_name, err));
                    if keep_open_on_error {
                        state.needs_init_focus = true;
                        self.inline_rename = Some(state);
                    }
                }
            }
            return;
        }
        // 使用者同一幀可能已點選其他列；僅在游標仍停在被改名項目時才移到新名稱。
        let cursor_on_renamed = self.panels[panel]
            .tabs
            .get(tab_idx)
            .and_then(|tab| tab.cursor_entry())
            .is_some_and(|e| e.path == state.path);
        match ops::rename_in_place(&state.path, &new_name) {
            Ok(new_path) => {
                self.refresh_both_active_panels();
                if cursor_on_renamed
                    && let Some(tab) = self.panels[panel].tabs.get_mut(tab_idx)
                    && let Some(pos) = tab.entries.iter().position(|e| e.path == new_path)
                {
                    tab.set_cursor(pos);
                }
                self.set_status(tr!("Renamed {} to {}", state.original_name, new_name));
            }
            Err(err) => {
                self.set_error(tr!("Cannot rename {}: {}", state.original_name, err));
                if keep_open_on_error {
                    state.needs_init_focus = true;
                    self.inline_rename = Some(state);
                }
            }
        }
    }

    fn apply_action(&mut self, action: Action) {
        if !matches!(action, Action::RowClicked { .. }) {
            self.pending_inline_rename = None;
        }
        match action {
            Action::ActivatePanel(panel) => {
                self.active = panel;
            }
            Action::ActivateTab { panel, idx } => {
                self.active = panel;
                self.panels[panel].set_active(idx);
            }
            Action::CloseTab { panel, idx } => {
                self.active = panel;
                self.close_tab_panel(panel, idx);
            }
            Action::MoveTab {
                from,
                to_panel,
                to_idx,
            } => {
                self.active = to_panel;
                if from.panel == to_panel {
                    self.panels[to_panel].move_tab(from.idx, to_idx);
                } else {
                    // 跨面板拖放為移動；來源只剩一個分頁時改為複製。
                    let source = &mut self.panels[from.panel];
                    let tab = if source.tabs.len() > 1 {
                        source.take_tab(from.idx)
                    } else {
                        source.tabs.get(from.idx).cloned()
                    };
                    if let Some(tab) = tab {
                        self.panels[to_panel].insert_tab(to_idx, tab);
                    }
                }
            }
            Action::NewTab { panel, activate } => {
                self.new_tab_panel(panel, activate, None);
            }
            Action::GoUp { panel } => {
                self.active = panel;
                self.go_up_panel(panel);
            }
            Action::Back { panel } => {
                self.active = panel;
                self.go_back_panel(panel);
            }
            Action::Forward { panel } => {
                self.active = panel;
                self.go_forward_panel(panel);
            }
            Action::NavigatePath { panel, path } => {
                self.active = panel;
                self.navigate_panel(panel, &path);
            }
            Action::OpenHotlist(panel) => {
                self.start_hotlist(panel);
            }
            Action::DisconnectRemote(panel) => {
                self.active = panel;
                self.disconnect_remote_panel(panel);
            }
            Action::CycleViewMode(panel) => {
                let next = self.panel_view_modes[panel].next();
                self.set_panel_view_mode(panel, next);
            }
            Action::NavigateText { panel, text } => {
                self.active = panel;
                if let Some(rem) = self.panels[panel].active_tab().remote_location().cloned() {
                    let trimmed = text.trim();
                    let next_dir = if let Some(rest) = trimmed.strip_prefix(&rem.endpoint) {
                        normalize_remote_path(rest)
                    } else if trimmed.starts_with('/') {
                        normalize_remote_path(trimmed)
                    } else if !trimmed.is_empty() {
                        join_remote_path(&rem.remote_dir, trimmed)
                    } else {
                        rem.remote_dir.clone()
                    };
                    self.panels[panel].active_tab_mut().path_input =
                        self.panels[panel].active_tab().display_path();
                    if next_dir != rem.remote_dir {
                        self.spawn_remote_list_dir(panel, rem, next_dir, true, None, None, None);
                    }
                    return;
                }
                let base = self.panels[panel].active_tab().path.clone();
                let is_archive = self.panels[panel].active_tab().is_archive();
                let display = self.panels[panel].active_tab().display_path();
                if text.trim().is_empty() || (is_archive && text.trim() == display) {
                    self.panels[panel].active_tab_mut().path_input = display;
                } else {
                    let target = resolve_typed_path(&base, &text);
                    self.navigate_panel(panel, &target);
                    // navigate_panel restores path_input on failure.
                    if self.panels[panel].active_tab().path != target {
                        self.panels[panel].active_tab_mut().path_input =
                            self.panels[panel].active_tab().display_path();
                    }
                }
            }
            Action::Sort { panel, column } => {
                self.active = panel;
                self.sort_active(column);
            }
            Action::RowToggled { panel, idx } => {
                self.active = panel;
                let tab = self.panels[panel].active_tab_mut();
                tab.set_cursor(idx);
                tab.toggle_select(idx);
            }
            Action::RowClicked {
                panel,
                idx,
                on_name_col,
            } => {
                let was_active_cursor =
                    self.active == panel && self.panels[panel].active_tab().cursor == idx;
                self.active = panel;
                self.panels[panel].active_tab_mut().set_cursor(idx);
                if self.prefs.single_click_open {
                    self.pending_inline_rename = None;
                    self.activate_row(panel, idx);
                } else if self.prefs.slow_click_rename
                    && was_active_cursor
                    && on_name_col
                    && self.modal.is_none()
                    && self.job.is_none()
                    && self.inline_rename.is_none()
                {
                    let tab_idx = self.panels[panel].active;
                    let tab = self.panels[panel].active_tab();
                    if !tab.is_archive()
                        && !tab.in_search_feed()
                        && let Some(entry) = tab.entries.get(idx)
                        && entry.is_selectable()
                    {
                        self.pending_inline_rename = Some(PendingInlineRename {
                            panel,
                            tab_idx,
                            path: entry.path.clone(),
                            name: entry.name.clone(),
                            is_dir: entry.is_dir_like(),
                            trigger_at: Instant::now() + SLOW_CLICK_RENAME_DELAY,
                        });
                    } else {
                        self.pending_inline_rename = None;
                    }
                } else {
                    self.pending_inline_rename = None;
                }
            }
            Action::RowContextClicked { panel, idx } => {
                self.active = panel;
                let tab = self.panels[panel].active_tab_mut();
                if self.prefs.right_click_select {
                    tab.set_cursor(idx);
                    let _ = tab.toggle_select(idx);
                } else if let Some(entry) = tab.entries.get(idx) {
                    let keep_selection =
                        entry.is_selectable() && tab.selected.contains(&entry.path);
                    if !keep_selection {
                        tab.selected.clear();
                    }
                    tab.set_cursor(idx);
                }
            }
            Action::RowActivated { panel, idx } => {
                self.activate_row(panel, idx);
            }
        }
    }

    /// 執行右鍵選單點選的動作。
    fn apply_context_menu_action(&mut self, ctx: &egui::Context, action: ContextMenuAction) {
        match action {
            ContextMenuAction::Open { panel } => {
                self.active = panel;
                self.open_cursor(false, false);
            }
            ContextMenuAction::OpenWithSystem { panel } => {
                self.active = panel;
                if let Some(entry) = self.panels[panel].active_tab().cursor_entry().cloned() {
                    match platform::open_file(&entry.path) {
                        Ok(()) => self.set_status(tr!("Opened: {}", entry.name)),
                        Err(err) => self.set_error(tr!("Cannot open {}: {}", entry.name, err)),
                    }
                }
            }
            ContextMenuAction::OpenInNewTab { panel } => {
                self.active = panel;
                self.open_cursor(true, false);
            }
            ContextMenuAction::OpenInOtherPanel { panel } => {
                self.active = panel;
                self.open_cursor_in_other_panel();
            }
            ContextMenuAction::RevealInFileManager { panel } => {
                self.active = panel;
                if let Some(entry) = self.panels[panel].active_tab().cursor_entry().cloned() {
                    match platform::reveal_in_file_manager(&entry.path) {
                        Ok(()) => self.set_status(tr!("Revealed: {}", entry.name)),
                        Err(err) => self.set_error(tr!("Cannot reveal {}: {}", entry.name, err)),
                    }
                }
            }
            ContextMenuAction::OpenTerminal { panel } => {
                self.active = panel;
                let dir = self.panels[panel]
                    .active_tab()
                    .cursor_entry()
                    .map(|entry| {
                        if entry.is_dir_like() {
                            entry.path.clone()
                        } else {
                            entry
                                .path
                                .parent()
                                .map(Path::to_path_buf)
                                .unwrap_or_else(|| self.panels[panel].active_tab().path.clone())
                        }
                    })
                    .unwrap_or_else(|| self.panels[panel].active_tab().path.clone());
                match platform::open_terminal_with(&dir, &self.prefs.external_terminal) {
                    Ok(()) => self.set_status(tr!("Opened terminal in {}", display_path(&dir))),
                    Err(err) => self.set_error(tr!("Cannot open terminal: {}", err)),
                }
            }
            ContextMenuAction::View { panel } => {
                self.active = panel;
                self.view_cursor();
            }
            ContextMenuAction::QuickView { panel } => {
                self.active = panel;
                self.toggle_quick_view();
            }
            ContextMenuAction::Edit { panel } => {
                self.active = panel;
                self.edit_cursor();
            }
            ContextMenuAction::Cut { panel } => {
                self.active = panel;
                self.copy_selection_to_clipboard(true);
            }
            ContextMenuAction::CopyFiles { panel } => {
                self.active = panel;
                self.copy_selection_to_clipboard(false);
            }
            ContextMenuAction::Paste { panel } => {
                self.active = panel;
                self.paste_clipboard();
            }
            ContextMenuAction::CopyName { panel } => {
                self.active = panel;
                if let Some(entry) = self.panels[panel].active_tab().cursor_entry().cloned() {
                    self.copy_text_to_clipboard(
                        ctx,
                        entry.name.clone(),
                        tr!("Copied name: {}", entry.name),
                    );
                }
            }
            ContextMenuAction::CopyFullPath { panel } => {
                self.active = panel;
                if let Some(entry) = self.panels[panel].active_tab().cursor_entry().cloned() {
                    let path_text = display_path(&entry.path);
                    self.copy_text_to_clipboard(
                        ctx,
                        path_text.clone(),
                        tr!("Copied path: {}", path_text),
                    );
                }
            }
            ContextMenuAction::CopyParentDir { panel } => {
                self.active = panel;
                let dir = self.panels[panel]
                    .active_tab()
                    .cursor_entry()
                    .and_then(|e| e.path.parent().map(Path::to_path_buf))
                    .unwrap_or_else(|| self.panels[panel].active_tab().path.clone());
                let path_text = display_path(&dir);
                self.copy_text_to_clipboard(
                    ctx,
                    path_text.clone(),
                    tr!("Copied folder path: {}", path_text),
                );
            }
            ContextMenuAction::CopySelectedPaths { panel } => {
                self.active = panel;
                let paths: Vec<String> = self.panels[panel]
                    .active_tab()
                    .target_paths()
                    .iter()
                    .map(|p| display_path(p))
                    .collect();
                if !paths.is_empty() {
                    let count = paths.len();
                    self.copy_text_to_clipboard(
                        ctx,
                        paths.join("\n"),
                        tr!("Copied {} path(s) to clipboard", count),
                    );
                }
            }
            ContextMenuAction::CopyPathToCommandLine { panel } => {
                self.active = panel;
                let path = self.panels[panel]
                    .active_tab()
                    .cursor_entry()
                    .map(|e| e.path.clone())
                    .unwrap_or_else(|| self.active_path());
                self.cmdline = display_path(&path);
                self.set_status(tr!("Current path copied to command line."));
            }
            ContextMenuAction::RenameInPlace { panel } => {
                self.active = panel;
                self.start_move(true);
            }
            ContextMenuAction::MultiRename { panel } => {
                self.active = panel;
                self.start_multi_rename();
            }
            ContextMenuAction::CopyToOtherPanel { panel } => {
                self.active = panel;
                self.start_copy();
            }
            ContextMenuAction::CopyInPlace { panel } => {
                self.active = panel;
                self.start_copy_in_place();
            }
            ContextMenuAction::Move { panel } => {
                self.active = panel;
                self.start_move(false);
            }
            ContextMenuAction::Delete { panel } => {
                self.active = panel;
                self.start_delete(false);
            }
            ContextMenuAction::DeletePermanently { panel } => {
                self.active = panel;
                self.start_delete(true);
            }
            ContextMenuAction::PackZip { panel } => {
                self.active = panel;
                self.start_pack();
            }
            ContextMenuAction::ExtractToOtherPanel { panel } => {
                self.active = panel;
                self.start_extract_zip_file(false);
            }
            ContextMenuAction::ExtractHere { panel } => {
                self.active = panel;
                self.start_extract_zip_file(true);
            }
            ContextMenuAction::CompareByContent { panel } => {
                self.active = panel;
                self.start_compare();
            }
            ContextMenuAction::FindInFolder { panel } => {
                self.active = panel;
                let root = self.panels[panel]
                    .active_tab()
                    .cursor_entry()
                    .filter(|e| e.is_selectable() && e.is_dir_like())
                    .map(|e| e.path.clone());
                self.start_finder_in(root);
            }
            ContextMenuAction::SyncDirs { panel } => {
                self.active = panel;
                self.start_sync_dirs();
            }
            ContextMenuAction::CreateChecksum { panel } => {
                self.active = panel;
                self.start_create_checksum();
            }
            ContextMenuAction::VerifyChecksum { panel } => {
                self.active = panel;
                self.start_verify_checksum(ctx);
            }
            ContextMenuAction::SplitFile { panel } => {
                self.active = panel;
                self.start_split_file();
            }
            ContextMenuAction::CombineFiles { panel } => {
                self.active = panel;
                self.start_combine_files();
            }
            ContextMenuAction::CalculateSpace { panel } => {
                self.active = panel;
                self.calculate_space();
            }
            ContextMenuAction::Properties { panel } => {
                self.active = panel;
                self.show_properties();
            }
            ContextMenuAction::Refresh { panel } => {
                self.active = panel;
                self.refresh_active_panel();
            }
            ContextMenuAction::NewFolder { panel } => {
                self.active = panel;
                self.start_mkdir(false);
            }
            ContextMenuAction::NewFolderInOtherPanel { panel } => {
                self.active = panel;
                self.start_mkdir(true);
            }
            ContextMenuAction::NewFile { panel } => {
                self.active = panel;
                self.start_new_file();
            }
            ContextMenuAction::Sort { panel, column } => {
                self.active = panel;
                self.sort_active(column);
            }
            ContextMenuAction::SetViewMode { panel, mode } => {
                self.set_panel_view_mode(panel, mode);
            }
            ContextMenuAction::ToggleDirsFirst => {
                self.dirs_first = !self.dirs_first;
                self.refresh_both_active_panels();
            }
            ContextMenuAction::ToggleShowHidden => {
                self.show_hidden = !self.show_hidden;
                self.refresh_both_active_panels();
            }
            ContextMenuAction::SelectAll { panel } => {
                self.active = panel;
                self.panels[panel].active_tab_mut().select_all();
            }
            ContextMenuAction::DeselectAll { panel } => {
                self.active = panel;
                self.panels[panel].active_tab_mut().deselect_all();
            }
            ContextMenuAction::InvertSelection { panel } => {
                self.active = panel;
                self.panels[panel].active_tab_mut().invert_selection();
            }
            ContextMenuAction::SelectSameExt { panel } => {
                self.active = panel;
                self.panels[panel]
                    .active_tab_mut()
                    .select_same_extension(true);
            }
            ContextMenuAction::DeselectSameExt { panel } => {
                self.active = panel;
                self.panels[panel]
                    .active_tab_mut()
                    .select_same_extension(false);
            }
            ContextMenuAction::SelectMask { panel } => {
                self.active = panel;
                self.start_select_mask(true);
            }
            ContextMenuAction::QuickFilter { panel } => {
                self.active = panel;
                self.start_quick_filter();
            }
            ContextMenuAction::CompareLists { panel, hide_same } => {
                self.active = panel;
                self.start_compare_lists(hide_same);
            }
            ContextMenuAction::CopyCurrentDirPath { panel } => {
                self.active = panel;
                let path_text = self.panels[panel].active_tab().display_path();
                self.copy_text_to_clipboard(
                    ctx,
                    path_text.clone(),
                    tr!("Copied folder path: {}", path_text),
                );
            }
            ContextMenuAction::RevealCurrentDir { panel } => {
                self.active = panel;
                let dir = self.panels[panel].active_tab().path.clone();
                match platform::reveal_in_file_manager(&dir) {
                    Ok(()) => self.set_status(tr!("Revealed: {}", display_path(&dir))),
                    Err(err) => {
                        self.set_error(tr!("Cannot reveal {}: {}", display_path(&dir), err))
                    }
                }
            }
            ContextMenuAction::OpenTerminalCurrentDir { panel } => {
                self.active = panel;
                let dir = self.panels[panel].active_tab().path.clone();
                match platform::open_terminal_with(&dir, &self.prefs.external_terminal) {
                    Ok(()) => self.set_status(tr!("Opened terminal in {}", display_path(&dir))),
                    Err(err) => self.set_error(tr!("Cannot open terminal: {}", err)),
                }
            }
            ContextMenuAction::CurrentDirProperties { panel } => {
                self.active = panel;
                self.show_current_dir_properties();
            }
            ContextMenuAction::NewTab { panel } => {
                self.active = panel;
                self.new_tab_panel(panel, true, None);
            }
            ContextMenuAction::DuplicateTab { panel, idx } => {
                self.active = panel;
                self.panels[panel].duplicate_tab(idx);
            }
            ContextMenuAction::OpenTabInOtherPanel { panel, idx } => {
                self.active = panel;
                let other = 1 - panel;
                if let Some(tab) = self.panels[panel].tabs.get(idx).cloned() {
                    if let Some(arch) = tab.archive {
                        self.open_archive_panel(other, &arch.zip_path, &arch.inner_dir);
                    } else {
                        self.navigate_panel(other, &tab.path);
                    }
                }
            }
            ContextMenuAction::CloseTab { panel, idx } => {
                self.active = panel;
                self.close_tab_panel(panel, idx);
            }
            ContextMenuAction::CloseOtherTabs { panel, idx } => {
                self.active = panel;
                self.panels[panel].close_other_tabs(idx);
            }
            ContextMenuAction::CloseTabsToRight { panel, idx } => {
                self.active = panel;
                self.panels[panel].close_tabs_to_right(idx);
            }
            ContextMenuAction::CopyTabPath { panel, idx } => {
                self.active = panel;
                if let Some(tab) = self.panels[panel].tabs.get(idx) {
                    let path_text = tab.display_path();
                    self.copy_text_to_clipboard(
                        ctx,
                        path_text.clone(),
                        tr!("Copied path: {}", path_text),
                    );
                }
            }
            ContextMenuAction::EditPath { panel } => {
                self.active = panel;
                self.focus_path_input = Some(panel);
            }
        }
    }

    fn copy_text_to_clipboard(&mut self, ctx: &egui::Context, text: String, status: String) {
        ctx.copy_text(text);
        self.set_status(status);
    }

    fn open_cursor_in_other_panel(&mut self) {
        let active = self.active;
        let other = 1 - active;
        let (entry, archive) = {
            let tab = self.panels[active].active_tab();
            (tab.cursor_entry().cloned(), tab.archive.clone())
        };
        let Some(entry) = entry else { return };
        if entry.is_dir_like() {
            if let Some(arch) = archive {
                if let Some(inner) = inner_path_from_entry(&arch.zip_path, &entry.path) {
                    let inner_dir = format!("{}/", inner.trim_matches('/'));
                    self.open_archive_panel(other, &arch.zip_path, &inner_dir);
                }
            } else {
                self.navigate_panel(other, &entry.path);
            }
        } else if archive.is_none() && is_archive_file(&entry.path) {
            self.open_archive_panel(other, &entry.path, "");
        }
    }

    fn start_extract_zip_file(&mut self, into_subfolder: bool) {
        if !self.ensure_not_busy() {
            return;
        }
        let active = self.active;
        let Some(entry) = self.panels[active].active_tab().cursor_entry().cloned() else {
            return;
        };
        if !is_archive_file(&entry.path) {
            return;
        }
        let entries = match list_archive_directory(&entry.path, "") {
            Ok(list) => list,
            Err(err)
                if err.kind() == std::io::ErrorKind::PermissionDenied
                    && needs_archive_password(&entry.path, &[]) =>
            {
                self.ask_archive_password(&entry.path, AfterPassword::Extract { into_subfolder });
                return;
            }
            Err(err) => {
                self.set_error(tr!("Cannot open archive {}: {}", entry.name, err));
                return;
            }
        };
        let selections: Vec<String> = entries
            .iter()
            .filter(|e| e.is_selectable())
            .map(|e| {
                if e.is_dir_like() {
                    format!("{}/", e.name.trim_matches('/'))
                } else {
                    e.name.clone()
                }
            })
            .collect();
        if selections.is_empty() {
            self.set_error(tr!("Archive is empty."));
            return;
        }
        let base_dir = self.panels[active].active_tab().path.clone();
        let dest = if into_subfolder {
            let stem = archive_folder_stem(&entry.path).unwrap_or_else(|| "extracted".to_string());
            base_dir.join(stem)
        } else {
            self.panels[1 - active].active_tab().path.clone()
        };
        let ask_password = needs_archive_password(&entry.path, &selections);
        self.modal = Some(Modal::Extract(ExtractDialog {
            panel: active,
            zip_path: entry.path,
            selections,
            base_dir,
            dest_dir: display_path(&dest),
            conflicts: None,
            overwrite_flags: Vec::new(),
            error: None,
            queue_in_background: false,
            ask_password,
            password: String::new(),
        }));
    }

    fn show_current_dir_properties(&mut self) {
        let active = self.active;
        let tab = self.panels[active].active_tab();
        let dir = tab.path.clone();
        let name = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| display_path(&dir));
        let item_count = tab.entries.iter().filter(|e| e.is_selectable()).count();
        let mut text = String::new();
        text.push_str(&tr!("Name: {}\n", name));
        text.push_str(&tr!("Path: {}\n", display_path(&dir)));
        text.push_str(&tr!("Type: {}\n", tr!("Folder")));
        text.push_str(&tr!("Items: {}\n", item_count));
        if let Some(free) = tab.free_bytes {
            text.push_str(&tr!("Free space: {}\n", format_size_short(free)));
        }
        self.show_message(tr!("Properties - {}", name), text);
    }

    // ------------------------------------------------------------------
    // Rendering
    // ------------------------------------------------------------------

    /// 是否顯示視窗內選單列：macOS 由原生選單列（NSMenu）取代，其餘依設定。
    fn show_menubar(&self) -> bool {
        if cfg!(target_os = "macos") {
            return false;
        }
        self.effective_prefs().show_menubar
    }

    /// 繪製視窗內選單列，並執行被點選的項目。
    fn menubar_ui(&mut self, ui: &mut egui::Ui) {
        let picked = {
            let active = self.active;
            let state = menubar::MenubarState {
                keymap: &self.keymap,
                active_view_mode: self.effective_view_mode(active),
                has_selection: self.panels[active].active_tab().selected_count() > 0,
            };
            menubar::draw(ui, &state)
        };
        if let Some(entry) = picked {
            self.run_menu_entry(ui.ctx(), entry);
        }
    }

    /// 取出原生選單（macOS 選單列 / 系統匣 / Linux D-Bus）送回的事件並執行。
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn poll_native_menu(&mut self, ctx: &egui::Context) {
        let mut picked = Vec::new();
        if let Some(rx) = &self.native_menu_rx {
            while let Ok(event) = rx.try_recv() {
                if let Some(entry) = self.native_menu_actions.get(&event.id().0).copied() {
                    picked.push(entry);
                }
            }
        }
        for entry in picked {
            self.run_menu_entry(ctx, entry);
        }
        #[cfg(target_os = "linux")]
        if let Some(rx) = &self.dbus_menu_rx {
            // 先收完事件再執行，避免在持有借用的同時呼叫 &mut self 的方法。
            let mut pending = Vec::new();
            while let Ok(entry) = rx.try_recv() {
                pending.push(entry);
            }
            for entry in pending {
                self.run_menu_entry(ctx, entry);
            }
        }
        #[cfg(target_os = "macos")]
        if let Some(native) = &self.native_menu {
            native.set_view_mode(self.effective_view_mode(self.active));
        }
    }

    /// 取得 X11 視窗 ID 後向桌面環境註冊全域選單；Wayland 沒有通用做法，直接放棄。
    #[cfg(target_os = "linux")]
    fn register_global_menu(&mut self, frame: &eframe::Frame) {
        use raw_window_handle::HasWindowHandle;
        let Some(handle) = self.dbus_menu.as_mut() else {
            return;
        };
        if !handle.pending() {
            return;
        }
        // 視窗剛建立的最初幾個畫格可能還取不到控制代碼，下一格再試。
        let Ok(window) = frame.window_handle() else {
            return;
        };
        match crate::menu_x11::window_id(window.as_raw()) {
            Some(id) => handle.register_window(id),
            None => handle.give_up(),
        }
    }

    /// 執行選單項目：既有指令走 run_command，應用程式層級動作另外處理。
    fn run_menu_entry(&mut self, ctx: &egui::Context, entry: MenuEntry) {
        match entry {
            MenuEntry::Command(cmd) => self.run_command(ctx, cmd),
            MenuEntry::Action(AppAction::ShowWindow) => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
            MenuEntry::Action(AppAction::Quit) => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            MenuEntry::Separator => {}
        }
    }

    fn top_summary_ui(&mut self, ui: &mut egui::Ui) {
        let icons = &self.icons;
        let mut clicked: Option<Icon> = None;
        skin::with_toolbar_background(ui, 4.0, false, |ui| {
            let layout = Layout::left_to_right(Align::Min).with_main_wrap(true);
            ui.with_layout(layout, |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                // (圖示, 顯示文字, 無障礙標籤 / 提示)
                let keymap = &self.keymap;
                let drives_hint = format!(
                    "{} ({} / {})",
                    tr!("Drives"),
                    keymap.label(Command::DrivesLeft),
                    keymap.label(Command::DrivesRight)
                );
                let hidden = self.effective_prefs().hidden_toolbar_buttons.clone();
                // (設定識別, 圖示, 顯示文字, 無障礙標籤 / 提示, 分組編號)
                let items = [
                    (
                        ToolbarButton::Help,
                        Icon::Help,
                        tr!("Help"),
                        keymap.hint(Command::Help),
                        0u8,
                    ),
                    (
                        ToolbarButton::Settings,
                        Icon::Settings,
                        tr!("Settings"),
                        keymap.hint(Command::Settings),
                        0,
                    ),
                    (
                        ToolbarButton::Filter,
                        Icon::Filter,
                        tr!("Filter"),
                        keymap.hint(Command::QuickFilter),
                        0,
                    ),
                    (
                        ToolbarButton::SelectMask,
                        Icon::SelectMask,
                        tr!("Select"),
                        keymap.hint(Command::SelectMask),
                        0,
                    ),
                    (
                        ToolbarButton::Drive,
                        Icon::Drive,
                        tr!("Drives"),
                        drives_hint,
                        0,
                    ),
                    (
                        ToolbarButton::Hotlist,
                        Icon::Bookmark,
                        tr!("Hotlist"),
                        keymap.hint(Command::DirectoryHotlist),
                        0,
                    ),
                    (
                        ToolbarButton::QuickView,
                        Icon::QuickView,
                        tr!("Quick View"),
                        keymap.hint(Command::QuickView),
                        1,
                    ),
                    (
                        ToolbarButton::Find,
                        Icon::Find,
                        tr!("Find"),
                        keymap.hint(Command::FindFiles),
                        1,
                    ),
                    (
                        ToolbarButton::Compare,
                        Icon::Compare,
                        tr!("Compare"),
                        keymap.hint(Command::Compare),
                        2,
                    ),
                    (
                        ToolbarButton::Sync,
                        Icon::Sync,
                        tr!("Sync"),
                        keymap.hint(Command::SyncDirs),
                        2,
                    ),
                    (
                        ToolbarButton::CompareLists,
                        Icon::CompareLists,
                        tr!("Compare Lists"),
                        keymap.hint(Command::CompareLists),
                        2,
                    ),
                    (
                        ToolbarButton::HideSame,
                        Icon::HideSame,
                        tr!("Hide Same"),
                        keymap.hint(Command::HideSame),
                        2,
                    ),
                    (
                        ToolbarButton::Checksum,
                        Icon::Checksum,
                        tr!("Checksum"),
                        tr!("Create or verify SHA-256 / MD5 checksums").to_string(),
                        2,
                    ),
                    (
                        ToolbarButton::Split,
                        Icon::Split,
                        tr!("Split"),
                        tr!("Split a file into parts or combine split parts").to_string(),
                        2,
                    ),
                    (
                        ToolbarButton::Queue,
                        Icon::Queue,
                        tr!("Queue"),
                        keymap.hint(Command::TransferManager),
                        2,
                    ),
                    (
                        ToolbarButton::Remote,
                        Icon::Remote,
                        tr!("Remote"),
                        keymap.hint(Command::RemoteConnect),
                        2,
                    ),
                ];
                let mut prev_group: Option<u8> = None;
                for (btn, icon, label, tip, group) in items {
                    if hidden.contains(&btn) {
                        continue;
                    }
                    if let Some(prev) = prev_group
                        && prev != group
                    {
                        skin::separator(ui, 44.0);
                    }
                    prev_group = Some(group);
                    if skin::tool_item(ui, icons, icon, label, &tip)
                        .on_hover_text(tip)
                        .clicked()
                    {
                        clicked = Some(icon);
                    }
                }
                // 不使用巢狀 right_to_left layout：在換行 layout 中它會取得整塊剩餘高度，
                // 視窗變窄時會把工具列撐滿。直接併入同一個換行流程。
                // 不換行：放不下時整段移到下一列，避免文字逐字折行讓工具列逐幀長高。
                ui.add(
                    egui::Label::new(
                        RichText::new(tr!(
                            "{} free on active drive",
                            self.panels[self.active]
                                .active_tab()
                                .free_bytes
                                .map(format_size_short)
                                .unwrap_or_else(|| "?".to_string())
                        ))
                        .small()
                        .color(text_gray()),
                    )
                    .extend(),
                );
            });
        });
        match clicked {
            Some(Icon::Help) => self.show_help(),
            Some(Icon::Settings) => self.start_settings(),
            Some(Icon::Filter) => self.start_quick_filter(),
            Some(Icon::SelectMask) => self.start_select_mask(true),
            Some(Icon::Drive) => self.start_drive_picker(self.active),
            Some(Icon::Bookmark) => self.start_hotlist(self.active),
            Some(Icon::QuickView) => self.toggle_quick_view(),
            Some(Icon::Find) => self.start_finder(),
            Some(Icon::Compare) => self.start_compare(),
            Some(Icon::Sync) => self.start_sync_dirs(),
            Some(Icon::CompareLists) => self.start_compare_lists(false),
            Some(Icon::HideSame) => self.start_compare_lists(true),
            Some(Icon::Checksum) => self.start_checksum_smart(ui.ctx()),
            Some(Icon::Split) => self.start_split_or_combine_smart(),
            Some(Icon::Queue) => self.toggle_transfer_manager(),
            Some(Icon::Remote) => self.start_remote_manager(),
            _ => {}
        }
    }

    fn panel_ui(&mut self, ui: &mut egui::Ui, panel_idx: usize) {
        let drives = self.drives.clone();
        let quick_search = self.quick_search.clone();
        let quick_search_active = !quick_search.is_empty();
        let mut actions: Vec<Action> = Vec::new();
        let mut menu_actions: Vec<ContextMenuAction> = Vec::new();
        let mut inline_event: Option<InlineRenameEvent> = None;
        let mut inline_drawn = false;
        let close_tab_hint = self.keymap.hint(Command::CloseTab);
        let new_tab_hint = self.keymap.hint(Command::NewTab);
        let back_hint = self.keymap.hint(Command::Back);
        let forward_hint = self.keymap.hint(Command::Forward);
        let hotlist_hint = self.keymap.hint(Command::DirectoryHotlist);
        let dirs_first = self.dirs_first;
        let show_hidden = self.show_hidden;
        let prefs = self.effective_prefs().clone();
        let marked_color = self.effective_marked_color();
        let row_height = prefs.row_density.row_height();
        let focus_this_path = self.focus_path_input == Some(panel_idx);
        if focus_this_path {
            self.focus_path_input = None;
        }

        let view_mode = self.effective_view_mode(panel_idx);
        {
            let icons = &self.icons;
            let keymap = &self.keymap;
            let inline_rename = &mut self.inline_rename;
            let view_mode_tip = match view_mode {
                ViewMode::Full => tr!("View mode: Full (click to switch)"),
                ViewMode::Brief => tr!("View mode: Brief (click to switch)"),
                ViewMode::Thumbnails => tr!("View mode: Thumbnails (click to switch)"),
            };
            let thumbnails = &mut self.thumbnails;
            let panel = &mut self.panels[panel_idx];
            let active_index = panel.active;

            // Folder tab bar（若設定僅單一分頁時隱藏則略過）
            if !prefs.hide_single_tab || panel.tabs.len() > 1 {
                let bar = ui.horizontal_wrapped(|ui| {
                    let tab_count = panel.tabs.len();
                    for (idx, tab) in panel.tabs.iter().enumerate() {
                        let mut title = tab.tab_title();
                        if !tab.filter.is_empty() {
                            title.push_str(" [*]");
                        }
                        let tone = if idx == active_index {
                            Tone::Blue
                        } else {
                            Tone::Silver
                        };
                        let tab_icon = if tab.is_remote() {
                            Icon::Remote
                        } else {
                            Icon::Folder
                        };
                        let (tab_resp, close) = skin::tab_button(
                            ui,
                            icons,
                            tab_icon,
                            &title,
                            tone,
                            tab_count > 1,
                            &close_tab_hint,
                        );
                        let tab_resp = tab_resp.interact(egui::Sense::drag());
                        if tab_resp.drag_started_by(egui::PointerButton::Primary) {
                            tab_resp.dnd_set_drag_payload(TabDragPayload {
                                panel: panel_idx,
                                idx,
                            });
                        }
                        if tab_resp.dnd_hover_payload::<TabDragPayload>().is_some() {
                            // 游標在分頁右半邊時插入到右側，並畫出插入線。
                            let rect = tab_resp.rect;
                            let after = ui
                                .ctx()
                                .pointer_latest_pos()
                                .is_some_and(|p| p.x > rect.center().x);
                            let gap = ui.spacing().item_spacing.x * 0.5;
                            let x = if after {
                                rect.right() + gap
                            } else {
                                rect.left() - gap
                            };
                            ui.painter().vline(
                                x,
                                rect.y_range(),
                                egui::Stroke::new(2.0, ui.visuals().selection.stroke.color),
                            );
                            if let Some(from) = tab_resp.dnd_release_payload::<TabDragPayload>() {
                                actions.push(Action::MoveTab {
                                    from: *from,
                                    to_panel: panel_idx,
                                    to_idx: idx + usize::from(after),
                                });
                            }
                        }
                        if close {
                            actions.push(Action::CloseTab {
                                panel: panel_idx,
                                idx,
                            });
                        } else if tab_resp.clicked() {
                            actions.push(Action::ActivateTab {
                                panel: panel_idx,
                                idx,
                            });
                        }
                        if tab_resp.secondary_clicked() {
                            actions.push(Action::ActivatePanel(panel_idx));
                        }
                        tab_resp.context_menu(|ui| {
                            if let Some(act) = render_tab_menu(
                                ui,
                                icons,
                                keymap,
                                TabMenuContext {
                                    panel: panel_idx,
                                    idx,
                                    tab_count,
                                },
                            ) {
                                menu_actions.push(act);
                            }
                        });
                    }
                    if skin::small_button(ui, "+")
                        .on_hover_text(&new_tab_hint)
                        .clicked()
                    {
                        actions.push(Action::NewTab {
                            panel: panel_idx,
                            activate: true,
                        });
                    }
                });
                // 放在分頁列空白處：移到最後。response 的範圍只包到內容，需延伸到面板右緣。
                let mut bar_rect = bar.response.rect;
                bar_rect.set_right(ui.max_rect().right());
                if ui.rect_contains_pointer(bar_rect)
                    && ui.input(|i| i.pointer.any_released())
                    && let Some(from) = egui::DragAndDrop::take_payload::<TabDragPayload>(ui.ctx())
                {
                    actions.push(Action::MoveTab {
                        from: *from,
                        to_panel: panel_idx,
                        to_idx: panel.tabs.len(),
                    });
                }
            }

            // Drive buttons, history and path box
            // 面板太窄時換行，避免整列的最小寬度撐寬左面板或被右側視窗邊緣裁掉。
            let tab = panel.active_tab_mut();
            ui.horizontal_wrapped(|ui| {
                if skin::bar_button(
                    ui,
                    icons,
                    Some(Icon::Parent),
                    tr!("Up"),
                    Tone::Silver,
                    tr!("Up"),
                )
                .on_hover_text(tr!("Up (Backspace)"))
                .clicked()
                {
                    actions.push(Action::GoUp { panel: panel_idx });
                }
                let back = ui.add_enabled_ui(tab.can_go_back(), |ui| {
                    skin::bar_button(ui, icons, None, "<", Tone::Silver, tr!("Back"))
                        .on_hover_text(&back_hint)
                });
                if back.inner.clicked() {
                    actions.push(Action::Back { panel: panel_idx });
                }
                let forward = ui.add_enabled_ui(tab.can_go_forward(), |ui| {
                    skin::bar_button(ui, icons, None, ">", Tone::Silver, tr!("Forward"))
                        .on_hover_text(&forward_hint)
                });
                if forward.inner.clicked() {
                    actions.push(Action::Forward { panel: panel_idx });
                }
                if prefs.show_drive_bar {
                    for drive in &drives {
                        let label = drive.root.trim_end_matches(['\\', '/']);
                        let label = if label.is_empty() { "/" } else { label };
                        // 掛載點只顯示最後一段名稱（例如 /Volumes/USB -> USB）。
                        let label = label
                            .rsplit(['/', '\\'])
                            .find(|s| !s.is_empty())
                            .unwrap_or(label);
                        if skin::bar_button(
                            ui,
                            icons,
                            Some(Icon::Drive),
                            label,
                            Tone::Silver,
                            label,
                        )
                        .on_hover_text(format!("{} ({})", drive.root, drive.kind))
                        .clicked()
                        {
                            actions.push(Action::NavigatePath {
                                panel: panel_idx,
                                path: PathBuf::from(&drive.root),
                            });
                        }
                    }
                }
                if tab.in_comparison() {
                    ui.label(
                        RichText::new(tr!("Comparison:"))
                            .strong()
                            .color(error_red()),
                    )
                    .on_hover_text(tr!("Identical files are hidden. Press F2 to restore."));
                }
                let is_remote_tab = tab.is_remote();
                let reserve = if is_remote_tab { 152.0 } else { 66.0 };
                if ui.available_width() - reserve < 120.0 {
                    ui.end_row();
                }
                let avail = (ui.available_width() - reserve).max(90.0);
                let in_archive_path = tab.is_archive();
                let resp = skin::field_sized(
                    ui,
                    [avail, 21.0],
                    egui::TextEdit::singleline(&mut tab.path_input)
                        .font(TextStyle::Monospace)
                        .hint_text(tr!("Path - press Enter to go")),
                );
                if focus_this_path {
                    resp.request_focus();
                }
                if resp.clicked() || resp.has_focus() || resp.secondary_clicked() {
                    actions.push(Action::ActivatePanel(panel_idx));
                }
                resp.context_menu(|ui| {
                    if let Some(act) = render_path_menu(
                        ui,
                        icons,
                        PathMenuContext {
                            panel: panel_idx,
                            in_archive: in_archive_path,
                        },
                    ) {
                        menu_actions.push(act);
                    }
                });
                if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    actions.push(Action::NavigateText {
                        panel: panel_idx,
                        text: tab.path_input.clone(),
                    });
                }
                if resp.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
                    tab.path_input = tab.display_path();
                    resp.surrender_focus();
                }
                if is_remote_tab {
                    let disconnect_tip = keymap.hint(Command::RemoteDisconnect);
                    if skin::bar_button(
                        ui,
                        icons,
                        None,
                        tr!("Disconnect"),
                        Tone::Red,
                        tr!("Disconnect"),
                    )
                    .on_hover_text(disconnect_tip)
                    .clicked()
                    {
                        actions.push(Action::DisconnectRemote(panel_idx));
                    }
                }
                let view_mode_a11y = format!(
                    "{} ({})",
                    tr!("View mode"),
                    if panel_idx == LEFT { "L" } else { "R" }
                );
                if skin::bar_button(
                    ui,
                    icons,
                    None,
                    view_mode.short_badge(),
                    Tone::Silver,
                    &view_mode_a11y,
                )
                .on_hover_text(view_mode_tip)
                .clicked()
                {
                    actions.push(Action::CycleViewMode(panel_idx));
                }
                let hotlist_a11y = format!(
                    "{} ({})",
                    tr!("Directory Hotlist"),
                    if panel_idx == LEFT { "L" } else { "R" }
                );
                if skin::bar_button(ui, icons, None, "*", Tone::Silver, &hotlist_a11y)
                    .on_hover_text(&hotlist_hint)
                    .clicked()
                {
                    actions.push(Action::OpenHotlist(panel_idx));
                }
            });

            ui.add_space(1.0);

            // File table. Reserve space for the status strip first.
            let status_height = 20.0;
            let table_height = (ui.available_height() - status_height).max(80.0);
            let entries = &tab.entries;
            let cursor = tab.cursor;
            let selected = &tab.selected;
            let need_scroll = tab.scroll_to_cursor;
            let pending_scroll = tab.pending_scroll_offset_y.take();
            let sort_col = tab.sort_column;
            let sort_order = tab.sort_order;
            let in_archive = tab.is_archive();
            let in_search_feed = tab.in_search_feed();
            let bg_ctx = BackgroundMenuContext {
                panel: panel_idx,
                in_archive,
                in_search_feed,
                sort_column: sort_col,
                sort_order,
                view_mode,
                dirs_first,
                show_hidden,
            };
            // 一般文字色跟著設定畫面的配色走（未選取列不另外指定顏色）。
            let normal_color = ui.visuals().text_color();
            let table_id = if panel_idx == LEFT {
                "file_table_left"
            } else {
                "file_table_right"
            };
            let mut latest_scroll_y = tab.scroll_offset_y;

            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width(), table_height),
                Layout::top_down(Align::Min),
                |ui| {
                    // 檔名等文字不可選取，點擊才會落到整列（選取檔案）而不是開始選文字。
                    ui.style_mut().interaction.selectable_labels = false;
                    if view_mode == ViewMode::Thumbnails {
                        // 縮圖網格檢視模式（虛擬化列繪製，圖片背景非同步解碼縮圖）。
                        let cell_w = 108.0_f32;
                        let cell_h = 104.0_f32;
                        let gap = 6.0_f32;
                        let cols = ((ui.available_width() - 12.0) / (cell_w + gap))
                            .floor()
                            .max(1.0) as usize;
                        let num_rows = entries.len().div_ceil(cols);
                        let mut scroll = egui::ScrollArea::vertical()
                            .id_salt((table_id, "thumbnails"))
                            .auto_shrink([false, false]);
                        if let Some(offset_y) = pending_scroll {
                            scroll = scroll.vertical_scroll_offset(offset_y);
                        } else if need_scroll && !entries.is_empty() {
                            let cursor_row = cursor / cols;
                            let pitch = cell_h + ui.spacing().item_spacing.y;
                            let target_y =
                                (cursor_row as f32 * pitch - table_height * 0.35).max(0.0);
                            scroll = scroll.vertical_scroll_offset(target_y);
                        }
                        let scroll_out = scroll.show_rows(ui, cell_h, num_rows, |ui, row_range| {
                            for grid_row in row_range {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = gap;
                                    let start = grid_row * cols;
                                    let end = (start + cols).min(entries.len());
                                    for (idx, entry) in
                                        entries.iter().enumerate().take(end).skip(start)
                                    {
                                        let is_cursor = idx == cursor;
                                        let is_selected = selected.contains(&entry.path);
                                        let (card_rect, resp) = ui.allocate_exact_size(
                                            Vec2::new(cell_w, cell_h),
                                            egui::Sense::click(),
                                        );
                                        let painter = ui.painter();
                                        if is_cursor {
                                            painter.add(skin::selection_shape(card_rect));
                                        } else if is_selected {
                                            painter.rect_filled(
                                                card_rect,
                                                4.0,
                                                marked_color.linear_multiply(0.18),
                                            );
                                            painter.rect_stroke(
                                                card_rect,
                                                4.0,
                                                Stroke::new(1.0, marked_color),
                                                egui::StrokeKind::Inside,
                                            );
                                        } else if resp.hovered() {
                                            painter.rect_filled(
                                                card_rect,
                                                4.0,
                                                Color32::from_rgba_unmultiplied(128, 128, 128, 32),
                                            );
                                        }
                                        // 縮圖或大圖示區域
                                        let preview_area = egui::Rect::from_min_size(
                                            card_rect.min + Vec2::new(10.0, 6.0),
                                            Vec2::new(cell_w - 20.0, 66.0),
                                        );
                                        let thumb_tex = if !in_archive
                                            && !entry.is_dir_like()
                                            && is_image_extension(&entry.name)
                                        {
                                            thumbnails.get_or_request(ui.ctx(), entry)
                                        } else {
                                            None
                                        };
                                        if let Some(tex) = thumb_tex {
                                            let sz = tex.size_vec2();
                                            let scale = (preview_area.width() / sz.x.max(1.0))
                                                .min(preview_area.height() / sz.y.max(1.0))
                                                .min(1.0);
                                            let draw_size = sz * scale;
                                            let img_rect = egui::Rect::from_center_size(
                                                preview_area.center(),
                                                draw_size,
                                            );
                                            painter.image(
                                                tex.id(),
                                                img_rect,
                                                egui::Rect::from_min_max(
                                                    egui::Pos2::ZERO,
                                                    egui::Pos2::new(1.0, 1.0),
                                                ),
                                                Color32::WHITE,
                                            );
                                        } else {
                                            let icon_rect = egui::Rect::from_center_size(
                                                preview_area.center(),
                                                Vec2::splat(52.0),
                                            );
                                            let icon = if entry.is_parent() {
                                                Icon::Parent
                                            } else if entry.is_dir_like() {
                                                Icon::Folder
                                            } else {
                                                icon_for_extension(&entry.extension)
                                            };
                                            icons.paint(
                                                painter,
                                                icon_rect,
                                                icon,
                                                entry.is_hidden(),
                                                entry.kind == EntryKind::Symlink,
                                            );
                                        }
                                        // 卡片底部檔名文字
                                        let text_color = match (is_cursor, is_selected) {
                                            (true, true) => Color32::from_rgb(255, 196, 196),
                                            (true, false) => Color32::WHITE,
                                            (false, true) => marked_color,
                                            (false, false) => normal_color,
                                        };
                                        let label_rect = egui::Rect::from_min_max(
                                            egui::Pos2::new(
                                                card_rect.min.x + 4.0,
                                                card_rect.max.y - 24.0,
                                            ),
                                            egui::Pos2::new(
                                                card_rect.max.x - 4.0,
                                                card_rect.max.y - 2.0,
                                            ),
                                        );
                                        let mut child_ui = ui.new_child(
                                            egui::UiBuilder::new().max_rect(label_rect).layout(
                                                Layout::centered_and_justified(
                                                    egui::Direction::LeftToRight,
                                                ),
                                            ),
                                        );
                                        child_ui.add(
                                            egui::Label::new(
                                                RichText::new(&entry.name)
                                                    .small()
                                                    .color(text_color),
                                            )
                                            .truncate(),
                                        );
                                        let toggle_click = resp
                                            .ctx
                                            .input(|i| i.modifiers.command || i.modifiers.ctrl);
                                        if resp.clicked() {
                                            if toggle_click {
                                                actions.push(Action::RowToggled {
                                                    panel: panel_idx,
                                                    idx,
                                                });
                                            } else {
                                                // 縮圖卡片不渲染行內文字編輯框，停用慢點就地改名避免隱形編輯。
                                                actions.push(Action::RowClicked {
                                                    panel: panel_idx,
                                                    idx,
                                                    on_name_col: false,
                                                });
                                            }
                                        }
                                        if resp.secondary_clicked() {
                                            if entry.is_parent() {
                                                actions.push(Action::ActivatePanel(panel_idx));
                                            } else {
                                                actions.push(Action::RowContextClicked {
                                                    panel: panel_idx,
                                                    idx,
                                                });
                                            }
                                        }
                                        if resp.double_clicked()
                                            && !prefs.single_click_open
                                            && !toggle_click
                                        {
                                            actions.push(Action::RowActivated {
                                                panel: panel_idx,
                                                idx,
                                            });
                                        }
                                        if !prefs.right_click_select || entry.is_parent() {
                                            resp.context_menu(|ui| {
                                                if entry.is_parent() {
                                                    if let Some(act) = render_background_menu(
                                                        ui, icons, keymap, bg_ctx,
                                                    ) {
                                                        menu_actions.push(act);
                                                    }
                                                } else {
                                                    let target_count =
                                                        if selected.contains(&entry.path) {
                                                            selected.len().max(1)
                                                        } else {
                                                            1
                                                        };
                                                    let entry_ctx = EntryMenuContext {
                                                        panel: panel_idx,
                                                        is_dir: entry.is_dir_like(),
                                                        is_zip: !in_archive
                                                            && !entry.is_dir_like()
                                                            && is_archive_file(&entry.path),
                                                        is_checksum: !in_archive
                                                            && !entry.is_dir_like()
                                                            && is_checksum_file(&entry.path),
                                                        is_combinable: !in_archive
                                                            && !entry.is_dir_like()
                                                            && is_combinable_file(&entry.path),
                                                        in_archive,
                                                        in_search_feed,
                                                        target_count,
                                                        has_extension: !entry.is_dir_like()
                                                            && !entry.extension.is_empty(),
                                                    };
                                                    if let Some(act) = render_entry_menu(
                                                        ui, icons, keymap, entry_ctx,
                                                    ) {
                                                        menu_actions.push(act);
                                                    }
                                                }
                                            });
                                        }
                                    }
                                });
                            }
                        });
                        latest_scroll_y = scroll_out.state.clamped_offset().y;
                        // 縮圖列下方的空白區域同樣支援右鍵背景選單（方便切回列表、排序或新建資料夾）。
                        let grid_rect = ui.max_rect();
                        let spacing = ui.spacing().item_spacing.y;
                        let content_bottom = grid_rect.min.y
                            + (num_rows as f32 * (cell_h + spacing))
                            - latest_scroll_y;
                        if content_bottom < grid_rect.max.y - 2.0 {
                            let bg_rect = egui::Rect::from_min_max(
                                egui::Pos2::new(
                                    grid_rect.min.x,
                                    content_bottom.max(grid_rect.min.y),
                                ),
                                grid_rect.max,
                            );
                            let bg_resp = ui.interact(
                                bg_rect,
                                ui.make_persistent_id((table_id, "thumbs_empty_bg")),
                                egui::Sense::click(),
                            );
                            if bg_resp.secondary_clicked() {
                                actions.push(Action::ActivatePanel(panel_idx));
                            }
                            bg_resp.context_menu(|ui| {
                                if let Some(act) = render_background_menu(ui, icons, keymap, bg_ctx)
                                {
                                    menu_actions.push(act);
                                }
                            });
                        }
                    } else {
                        // 完整（Full）或精簡（Brief）表格模式：Full 依自訂順序與欄寬建欄，Brief 僅顯示 Name。
                        let active_cols: Vec<ColumnKind> = if view_mode == ViewMode::Brief {
                            Vec::new()
                        } else {
                            prefs.visible_columns()
                        };
                        let col_widths_key: Vec<(ColumnKind, u32)> = active_cols
                            .iter()
                            .map(|&c| (c, prefs.col_width(c).round() as u32))
                            .collect();
                        // 表格畫在不向父層回報尺寸的子 Ui：欄寬加總超過面板時裁切，
                        // 避免可調整寬度的左面板被內容撐寬、把右面板擠掉。
                        let table_area = ui.available_rect_before_wrap();
                        let mut table_ui =
                            ui.new_child(egui::UiBuilder::new().max_rect(table_area));
                        table_ui.shrink_clip_rect(table_area);
                        let mut builder = TableBuilder::new(&mut table_ui)
                            .id_salt((table_id, view_mode, col_widths_key))
                            .striped(prefs.striped_rows)
                            .resizable(true)
                            .sense(egui::Sense::click())
                            .cell_layout(Layout::left_to_right(Align::Center))
                            .auto_shrink(egui::Vec2b::new(false, false))
                            // Name 欄不可拖曳：egui_extras 每幀會把非 resizable 的 remainder
                            // 欄重算為剩餘寬度，面板變窄時由 Name 欄吸收，其他欄不會被擠出面板。
                            .column(
                                Column::remainder()
                                    .at_least(120.0)
                                    .clip(true)
                                    .resizable(false),
                            );
                        for &col in &active_cols {
                            builder =
                                builder.column(Column::initial(prefs.col_width(col)).clip(true));
                        }
                        if let Some(offset_y) = pending_scroll {
                            builder = builder.vertical_scroll_offset(offset_y);
                        } else if need_scroll {
                            builder = builder.scroll_to_row(cursor, Some(Align::Center));
                        }
                        let scroll_out = builder
                            .header(20.0, |mut header| {
                                let mut header_cell =
                                    |ui: &mut egui::Ui, label: &str, col: SortColumn| {
                                        ui.painter().add(skin::header_shape(ui.max_rect()));
                                        let text =
                                            sort_header_label(label, col, sort_col, sort_order);
                                        if ui
                                            .add(
                                                egui::Button::new(RichText::new(text).strong())
                                                    .frame(false),
                                            )
                                            .on_hover_text(tr!("Click to sort"))
                                            .clicked()
                                        {
                                            actions.push(Action::Sort {
                                                panel: panel_idx,
                                                column: col,
                                            });
                                        }
                                    };
                                header.col(|ui| header_cell(ui, tr!("Name"), SortColumn::Name));
                                for &col in &active_cols {
                                    match col {
                                        ColumnKind::Ext => {
                                            header.col(|ui| {
                                                header_cell(ui, tr!("Ext"), SortColumn::Ext)
                                            });
                                        }
                                        ColumnKind::Size => {
                                            header.col(|ui| {
                                                header_cell(ui, tr!("Size"), SortColumn::Size)
                                            });
                                        }
                                        ColumnKind::Date => {
                                            header.col(|ui| {
                                                header_cell(ui, tr!("Date"), SortColumn::Date)
                                            });
                                        }
                                        ColumnKind::Attr => {
                                            header.col(|ui| {
                                                ui.painter().add(skin::header_shape(ui.max_rect()));
                                                ui.add(egui::Label::new(
                                                    RichText::new(tr!("Attr")).strong(),
                                                ));
                                            });
                                        }
                                    }
                                }
                            })
                            .body(|body| {
                                body.rows(row_height, entries.len(), |mut row| {
                                    let idx = row.index();
                                    let entry = &entries[idx];
                                    let is_cursor = idx == cursor;
                                    let is_selected = selected.contains(&entry.path);
                                    row.set_selected(is_cursor);
                                    let color = match (is_cursor, is_selected) {
                                        (true, true) => Color32::from_rgb(255, 196, 196),
                                        (true, false) => Color32::WHITE,
                                        (false, true) => marked_color,
                                        (false, false) => normal_color,
                                    };

                                    let mut name_col_rect = egui::Rect::NOTHING;
                                    let is_editing_this_row =
                                        inline_rename.as_ref().is_some_and(|st| {
                                            st.panel == panel_idx
                                                && st.tab_idx == active_index
                                                && st.path == entry.path
                                        });

                                    row.col(|ui| {
                                        name_col_rect = ui.max_rect();
                                        if is_cursor {
                                            ui.painter().add(skin::selection_shape(
                                                ui.max_rect().expand2(Vec2::new(3.0, 0.0)),
                                            ));
                                        }
                                        if prefs.show_file_icons {
                                            let (icon_rect, _) = ui.allocate_exact_size(
                                                Vec2::splat(ROW_ICON_SIZE),
                                                egui::Sense::hover(),
                                            );
                                            let icon = if entry.is_parent() {
                                                Icon::Parent
                                            } else if entry.is_dir_like() {
                                                Icon::Folder
                                            } else {
                                                icon_for_extension(&entry.extension)
                                            };
                                            icons.paint(
                                                ui.painter(),
                                                icon_rect,
                                                icon,
                                                entry.is_hidden(),
                                                entry.kind == EntryKind::Symlink,
                                            );
                                        }
                                        if is_editing_this_row
                                            && let Some(st) = inline_rename.as_mut()
                                        {
                                            inline_drawn = true;
                                            let edit_id = ui.make_persistent_id((
                                                "inline_rename_edit",
                                                panel_idx,
                                                active_index,
                                            ));
                                            let avail_w = ui.available_width().max(80.0);
                                            let mut output =
                                                egui::TextEdit::singleline(&mut st.buffer)
                                                    .id(edit_id)
                                                    .desired_width(avail_w)
                                                    .show(ui);
                                            let just_focused = st.needs_init_focus;
                                            if st.needs_init_focus {
                                                st.needs_init_focus = false;
                                                output.response.request_focus();
                                                let sel_len =
                                                    inline_rename_select_len(&st.buffer, st.is_dir);
                                                output.state.cursor.set_char_range(Some(
                                                    egui::text::CCursorRange::two(
                                                        egui::text::CCursor::new(0),
                                                        egui::text::CCursor::new(sel_len),
                                                    ),
                                                ));
                                                output.state.store(ui.ctx(), output.response.id);
                                            }
                                            let enter_pressed =
                                                ui.input(|i| i.key_pressed(Key::Enter));
                                            let esc_pressed =
                                                ui.input(|i| i.key_pressed(Key::Escape));
                                            if esc_pressed {
                                                inline_event = Some(InlineRenameEvent::Cancel);
                                            } else if enter_pressed {
                                                inline_event = Some(InlineRenameEvent::Commit {
                                                    keep_open_on_error: true,
                                                });
                                            } else if !just_focused && output.response.lost_focus()
                                            {
                                                inline_event = Some(InlineRenameEvent::Commit {
                                                    keep_open_on_error: false,
                                                });
                                            }
                                        } else {
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(&entry.name).color(color),
                                                )
                                                .truncate(),
                                            );
                                        }
                                    });
                                    for &col in &active_cols {
                                        match col {
                                            ColumnKind::Ext => {
                                                row.col(|ui| {
                                                    if is_cursor {
                                                        ui.painter().add(skin::selection_shape(
                                                            ui.max_rect()
                                                                .expand2(Vec2::new(3.0, 0.0)),
                                                        ));
                                                    }
                                                    let ext = if entry.is_dir() {
                                                        ""
                                                    } else {
                                                        entry.extension.as_str()
                                                    };
                                                    ui.add(egui::Label::new(
                                                        RichText::new(ext).color(color),
                                                    ));
                                                });
                                            }
                                            ColumnKind::Size => {
                                                row.col(|ui| {
                                                    if is_cursor {
                                                        ui.painter().add(skin::selection_shape(
                                                            ui.max_rect()
                                                                .expand2(Vec2::new(3.0, 0.0)),
                                                        ));
                                                    }
                                                    ui.with_layout(
                                                        Layout::right_to_left(Align::Center),
                                                        |ui| {
                                                            let text = if entry.is_dir() {
                                                                "<DIR>".to_string()
                                                            } else {
                                                                format_size_with(
                                                                    entry.size,
                                                                    prefs.size_format,
                                                                )
                                                            };
                                                            ui.add(egui::Label::new(
                                                                RichText::new(text)
                                                                    .color(color)
                                                                    .monospace(),
                                                            ));
                                                        },
                                                    );
                                                });
                                            }
                                            ColumnKind::Date => {
                                                row.col(|ui| {
                                                    if is_cursor {
                                                        ui.painter().add(skin::selection_shape(
                                                            ui.max_rect()
                                                                .expand2(Vec2::new(3.0, 0.0)),
                                                        ));
                                                    }
                                                    ui.add(egui::Label::new(
                                                        RichText::new(format_datetime_with(
                                                            entry.modified,
                                                            prefs.date_format,
                                                        ))
                                                        .color(color)
                                                        .monospace(),
                                                    ));
                                                });
                                            }
                                            ColumnKind::Attr => {
                                                row.col(|ui| {
                                                    if is_cursor {
                                                        ui.painter().add(skin::selection_shape(
                                                            ui.max_rect()
                                                                .expand2(Vec2::new(3.0, 0.0)),
                                                        ));
                                                    }
                                                    ui.add(egui::Label::new(
                                                        RichText::new(format_attributes(entry))
                                                            .color(color),
                                                    ));
                                                });
                                            }
                                        }
                                    }

                                    let response = row.response();
                                    if !is_editing_this_row {
                                        // Ctrl／Cmd 按住點擊：切換該列選取（非連續多選）。
                                        let toggle_click = response
                                            .ctx
                                            .input(|i| i.modifiers.command || i.modifiers.ctrl);
                                        if response.clicked() {
                                            if toggle_click {
                                                actions.push(Action::RowToggled {
                                                    panel: panel_idx,
                                                    idx,
                                                });
                                            } else {
                                                let on_name_col = response
                                                    .ctx
                                                    .pointer_interact_pos()
                                                    .is_some_and(|p| name_col_rect.contains(p));
                                                let no_modifiers =
                                                    !response.ctx.input(|i| i.modifiers.any());
                                                actions.push(Action::RowClicked {
                                                    panel: panel_idx,
                                                    idx,
                                                    on_name_col: on_name_col && no_modifiers,
                                                });
                                            }
                                        }
                                        if response.secondary_clicked() {
                                            if entry.is_parent() {
                                                actions.push(Action::ActivatePanel(panel_idx));
                                            } else {
                                                actions.push(Action::RowContextClicked {
                                                    panel: panel_idx,
                                                    idx,
                                                });
                                            }
                                        }
                                        if response.double_clicked()
                                            && !prefs.single_click_open
                                            && !toggle_click
                                        {
                                            actions.push(Action::RowActivated {
                                                panel: panel_idx,
                                                idx,
                                            });
                                        }
                                    }
                                    // Total Commander 滑鼠模式：檔案列右鍵改為標記選取，不彈出右鍵選單。
                                    if !prefs.right_click_select || entry.is_parent() {
                                        response.context_menu(|ui| {
                                            if entry.is_parent() {
                                                if let Some(act) = render_background_menu(
                                                    ui, icons, keymap, bg_ctx,
                                                ) {
                                                    menu_actions.push(act);
                                                }
                                            } else {
                                                let target_count = if selected.contains(&entry.path)
                                                {
                                                    selected.len().max(1)
                                                } else {
                                                    1
                                                };
                                                let entry_ctx = EntryMenuContext {
                                                    panel: panel_idx,
                                                    is_dir: entry.is_dir_like(),
                                                    is_zip: !in_archive
                                                        && !entry.is_dir_like()
                                                        && is_archive_file(&entry.path),
                                                    is_checksum: !in_archive
                                                        && !entry.is_dir_like()
                                                        && is_checksum_file(&entry.path),
                                                    is_combinable: !in_archive
                                                        && !entry.is_dir_like()
                                                        && is_combinable_file(&entry.path),
                                                    in_archive,
                                                    in_search_feed,
                                                    target_count,
                                                    has_extension: !entry.is_dir_like()
                                                        && !entry.extension.is_empty(),
                                                };
                                                if let Some(act) =
                                                    render_entry_menu(ui, icons, keymap, entry_ctx)
                                                {
                                                    menu_actions.push(act);
                                                }
                                            }
                                        });
                                    }
                                });
                            });
                        ui.advance_cursor_after_rect(table_area);
                        latest_scroll_y = scroll_out.state.clamped_offset().y;
                        // 列表資料列下方的空白區域支援右鍵背景選單，不遮擋任何檔案列。
                        let table_rect = ui.max_rect();
                        // TableBuilder 在表頭與每列之間都會加上 item_spacing.y。
                        let spacing = ui.spacing().item_spacing.y;
                        let content_bottom = table_rect.min.y
                            + 20.0
                            + spacing
                            + (entries.len() as f32 * (row_height + spacing))
                            - latest_scroll_y;
                        if content_bottom < table_rect.max.y - 2.0 {
                            let bg_rect = egui::Rect::from_min_max(
                                egui::Pos2::new(
                                    table_rect.min.x,
                                    content_bottom.max(table_rect.min.y + 20.0),
                                ),
                                table_rect.max,
                            );
                            let bg_resp = ui.interact(
                                bg_rect,
                                ui.make_persistent_id((table_id, "empty_bg")),
                                egui::Sense::click(),
                            );
                            if bg_resp.secondary_clicked() {
                                actions.push(Action::ActivatePanel(panel_idx));
                            }
                            bg_resp.context_menu(|ui| {
                                if let Some(act) = render_background_menu(ui, icons, keymap, bg_ctx)
                                {
                                    menu_actions.push(act);
                                }
                            });
                        }
                    }
                },
            );
            tab.scroll_offset_y = latest_scroll_y;
            if need_scroll {
                tab.scroll_to_cursor = false;
            }

            // Status strip
            ui.separator();
            ui.horizontal(|ui| {
                ui.set_min_height(16.0);
                if let Some(err) = &tab.error {
                    ui.colored_label(error_red(), RichText::new(tr!("Error: {}", err)).small());
                } else {
                    let item_count = tab.entries.iter().filter(|e| e.is_selectable()).count();
                    let selected_count = tab.selected.len();
                    let mut text = tr!("{} item(s)", item_count);
                    if selected_count > 0 {
                        text.push_str(&tr!(
                            ", {} selected ({})",
                            selected_count,
                            format_size(tab.selected_bytes())
                        ));
                    }
                    if !tab.filter.is_empty() {
                        text.push_str(&tr!(", filter: {}", tab.filter));
                    }
                    ui.add(egui::Label::new(
                        RichText::new(text).small().color(text_gray()),
                    ));
                }
                if quick_search_active {
                    ui.add(egui::Label::new(
                        RichText::new(tr!("Quick search: {}", quick_search))
                            .small()
                            .color(accent_blue()),
                    ));
                }
                if let Some(free) = tab.free_bytes {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.add(egui::Label::new(
                            RichText::new(tr!("{} free", format_size_short(free)))
                                .small()
                                .color(text_gray()),
                        ));
                    });
                }
            });
        }

        // 編輯列未被繪製（例如捲出可視範圍）時輸入框收不到 Enter／Esc／失焦，
        // 而鍵盤又被編輯狀態擋下；連續兩幀未繪製即視同失焦提交，避免卡死。
        // （容許一幀是因為剛觸發時列可能尚未完成版面配置。）
        if inline_event.is_none()
            && let Some(st) = self.inline_rename.as_mut()
            && st.panel == panel_idx
        {
            if inline_drawn {
                st.undrawn_frames = 0;
            } else {
                st.undrawn_frames += 1;
                if st.undrawn_frames >= 2 {
                    inline_event = Some(InlineRenameEvent::Commit {
                        keep_open_on_error: false,
                    });
                } else {
                    ui.ctx().request_repaint();
                }
            }
        }
        // 先套用本幀的列點擊（索引以改名前的列表計算），再提交改名並重新整理，
        // 避免重新排序後套用到錯誤的項目；右鍵選單動作則在改名後依最新狀態執行。
        for action in actions {
            self.apply_action(action);
        }
        if let Some(event) = inline_event {
            self.handle_inline_rename_event(event);
        }
        for action in menu_actions {
            self.apply_context_menu_action(ui.ctx(), action);
        }
    }

    fn bottom_ui(&mut self, ui: &mut egui::Ui) {
        skin::with_toolbar_background(ui, 4.0, true, |ui| self.bottom_bar_contents(ui));
    }

    fn bottom_bar_contents(&mut self, ui: &mut egui::Ui) {
        let show_function_bar = self.effective_prefs().show_function_bar;
        let show_command_line = self.effective_prefs().show_command_line;

        // Function key bar
        if show_function_bar {
            let mut clicked: Option<Icon> = None;
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 3.0;
                let icons = &self.icons;
                // (圖示, 文字, 色調)；文字同時作為無障礙標籤。
                let keymap = &self.keymap;
                // 功能鍵列：按鍵 + 名稱（例如「F5 Copy」），按鍵取自對照表。
                let keys = [
                    (Icon::Refresh, Command::Refresh, Tone::Silver),
                    (Icon::View, Command::View, Tone::Silver),
                    (Icon::Edit, Command::Edit, Tone::Silver),
                    (Icon::Copy, Command::Copy, Tone::Silver),
                    (Icon::Move, Command::Move, Tone::Silver),
                    (Icon::NewFolder, Command::NewFolder, Tone::Silver),
                    (Icon::Delete, Command::Delete, Tone::Red),
                ];
                for (icon, command, tone) in keys {
                    let label = format!("{} {}", keymap.label(command), command.name());
                    if skin::bar_button(ui, icons, Some(icon), &label, tone, &label).clicked() {
                        clicked = Some(icon);
                    }
                }
                skin::separator(ui, 22.0);
                // (圖示, 顯示文字, 無障礙標籤 / 提示)；選取與剪貼簿類只顯示圖示，讓整列放得下。
                let extras = [
                    (Icon::SelectAll, "", keymap.hint(Command::SelectAll)),
                    (Icon::SelectNone, "", tr!("Select None").to_string()),
                    (Icon::Invert, "", tr!("Invert selection").to_string()),
                    (Icon::Cut, "", keymap.hint(Command::CutFiles)),
                    (Icon::CopyClip, "", keymap.hint(Command::CopyFiles)),
                    (Icon::Paste, "", keymap.hint(Command::PasteFiles)),
                    (
                        Icon::Rename,
                        tr!("Rename"),
                        keymap.hint(Command::MultiRename),
                    ),
                    (Icon::Archive, tr!("Pack"), keymap.hint(Command::Pack)),
                ];
                for (idx, (icon, label, tip)) in extras.into_iter().enumerate() {
                    if idx == 3 || idx == 6 {
                        skin::separator(ui, 22.0);
                    }
                    if skin::bar_button(ui, icons, Some(icon), label, Tone::Silver, &tip)
                        .on_hover_text(tip)
                        .clicked()
                    {
                        clicked = Some(icon);
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if skin::checkbox(ui, &mut self.dirs_first, tr!("Folders first")).changed() {
                        self.refresh_both_active_panels();
                    }
                    if skin::checkbox(ui, &mut self.show_hidden, tr!("Hidden")).changed() {
                        self.refresh_both_active_panels();
                    }
                });
            });
            match clicked {
                Some(Icon::Refresh) => self.refresh_active_panel(),
                Some(Icon::View) => self.view_cursor(),
                Some(Icon::Edit) => self.edit_cursor(),
                Some(Icon::Copy) => self.start_copy(),
                Some(Icon::Move) => self.start_move(false),
                Some(Icon::NewFolder) => self.start_mkdir(false),
                Some(Icon::Delete) => self.start_delete(false),
                Some(Icon::SelectAll) => self.panels[self.active].active_tab_mut().select_all(),
                Some(Icon::SelectNone) => self.panels[self.active].active_tab_mut().deselect_all(),
                Some(Icon::Invert) => self.panels[self.active].active_tab_mut().invert_selection(),
                Some(Icon::Rename) => self.start_multi_rename(),
                Some(Icon::Cut) => self.copy_selection_to_clipboard(true),
                Some(Icon::CopyClip) => self.copy_selection_to_clipboard(false),
                Some(Icon::Paste) => self.paste_clipboard(),
                Some(Icon::Archive) => self.start_pack(),
                _ => {}
            }
        }

        // Command line
        if show_command_line {
            ui.horizontal(|ui| {
                ui.add(egui::Label::new(RichText::new(">").monospace().strong()));
                let width = (ui.available_width() - 180.0).max(100.0);
                let resp = skin::field_sized(
                    ui,
                    [width, 22.0],
                    egui::TextEdit::singleline(&mut self.cmdline)
                        .font(TextStyle::Monospace)
                        .hint_text(tr!(
                            "Command line: cd <dir>, md <name>, rd <empty dir>, or a program to run"
                        )),
                );
                let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                if resp.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
                    self.cmdline.clear();
                    resp.surrender_focus();
                }
                if skin::bar_button(
                    ui,
                    &self.icons,
                    Some(Icon::Run),
                    tr!("Run"),
                    Tone::Green,
                    tr!("Run"),
                )
                .clicked()
                    || enter
                {
                    self.execute_command_line();
                }
                if skin::bar_button(
                    ui,
                    &self.icons,
                    Some(Icon::History),
                    tr!("History"),
                    Tone::Silver,
                    tr!("History"),
                )
                .clicked()
                {
                    self.show_command_history();
                }
            });
        }

        // Status line：先在右側配置背景佇列徽章，剩餘寬度再由 status_bar 填滿。
        let mut toggle_queue = false;
        let remaining = self.transfer_queue.remaining_count();
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if remaining > 0 {
                let badge = if self.transfer_queue.is_paused() {
                    tr!("Queue: Paused ({})", remaining)
                } else if let Some(active) = self.transfer_queue.active.as_ref() {
                    let pct = if active.progress.bytes_total > 0 {
                        (active.progress.bytes_ratio() * 100.0).round() as u32
                    } else {
                        (active.progress.items_ratio() * 100.0).round() as u32
                    };
                    tr!("Queue: {} ({}%)", remaining, pct)
                } else {
                    tr!("Queue: {}", remaining)
                };
                let tone = if self.transfer_queue.is_paused() {
                    Tone::Silver
                } else {
                    Tone::Blue
                };
                if skin::bar_button(
                    ui,
                    &self.icons,
                    Some(Icon::Queue),
                    &badge,
                    tone,
                    tr!("Background Transfer Manager"),
                )
                .clicked()
                {
                    toggle_queue = true;
                }
            }
            let color = if self.status_is_error {
                error_red()
            } else {
                text_gray()
            };
            skin::status_bar(ui, &self.status, color);
        });
        if toggle_queue {
            self.toggle_transfer_manager();
        }
    }

    fn modal_ui(&mut self, ctx: &egui::Context) {
        let outcome = if let Some(pending) = self.pending_outcome.take() {
            pending
        } else {
            let Some(mut modal) = self.modal.take() else {
                return;
            };
            let default_conflict = self.prefs.default_conflict_policy;
            let outcome = render_modal(ctx, &mut modal, &mut self.icons, default_conflict);
            if let Modal::Hotlist(dialog) = &mut modal
                && dialog.needs_save
            {
                dialog.needs_save = false;
                self.hotlist = dialog.items.clone();
                if let Err(err) = self.save_config() {
                    self.set_error(tr!("Failed to save hotlist: {}", err));
                }
            }
            if let Modal::RemoteManager(dialog) = &mut modal
                && dialog.needs_save
            {
                dialog.needs_save = false;
                self.remote_profiles = dialog.profiles.clone();
                if let Err(err) = self.save_config() {
                    self.set_error(tr!("Failed to save remote profiles: {}", err));
                } else {
                    self.set_status(tr!("Remote connection profile saved."));
                }
            }
            if matches!(outcome, Outcome::Keep) {
                self.modal = Some(modal);
                return;
            }
            // 遠端連線中保留連線管理員對話框以顯示進度與錯誤；連上後由 poll_remote_task 自動關閉。
            // 從 Find Files 開啟獨立 Lister 視窗時也保留搜尋結果視窗，方便連續檢視多筆結果。
            if matches!(outcome, Outcome::RemoteConnect { .. }) {
                if let Modal::RemoteManager(dialog) = &mut modal {
                    dialog.connecting = true;
                    dialog.error = None;
                }
                self.modal = Some(modal);
            } else if matches!(outcome, Outcome::SearchView { .. }) {
                self.modal = Some(modal);
            }
            outcome
        };
        match outcome {
            Outcome::Keep => {}
            Outcome::Close => {}
            Outcome::Transfer {
                kind,
                panel,
                sources,
                dest_dir,
                policy,
                cut_after_success,
                rename_to,
                enqueue,
            } => {
                let spec = match kind {
                    TransferKind::Copy => TransferSpec::Copy {
                        sources,
                        dest_dir,
                        policy,
                        clear_cut: cut_after_success,
                        rename_to,
                    },
                    TransferKind::Move => TransferSpec::MoveToDir {
                        sources,
                        dest_dir,
                        policy,
                        clear_cut: cut_after_success,
                    },
                };
                if enqueue {
                    self.enqueue_transfer(ctx, panel, spec);
                } else {
                    self.spawn_transfer_foreground(ctx, panel, spec);
                }
            }
            Outcome::Move {
                panel,
                source,
                target,
                base_dir,
                overwrite,
                enqueue,
            } => {
                let target = resolve_typed_path(&base_dir, &target.to_string_lossy());
                let spec = TransferSpec::MoveSingle {
                    source,
                    target,
                    overwrite,
                };
                if enqueue {
                    self.enqueue_transfer(ctx, panel, spec);
                } else {
                    self.spawn_transfer_foreground(ctx, panel, spec);
                }
            }
            Outcome::MoveIntoFolder {
                panel,
                source,
                base_dir,
                dest_dir,
                enqueue,
            } => {
                self.active = panel;
                let conflicts = ops::collect_conflicts(std::slice::from_ref(&source), &dest_dir);
                if enqueue && conflicts.is_empty() {
                    self.enqueue_transfer(
                        ctx,
                        panel,
                        TransferSpec::MoveToDir {
                            sources: vec![source],
                            dest_dir,
                            policy: ConflictPolicy::Overwrite,
                            clear_cut: false,
                        },
                    );
                } else {
                    self.modal = Some(Modal::Transfer(TransferDialog {
                        kind: TransferKind::Move,
                        panel,
                        sources: vec![source],
                        base_dir,
                        dest_dir: display_path(&dest_dir),
                        conflicts: (!conflicts.is_empty()).then_some(conflicts),
                        overwrite_flags: Vec::new(),
                        error: None,
                        cut_after_success: false,
                        rename_to: None,
                        queue_in_background: enqueue,
                    }));
                }
            }
            Outcome::CreateDir {
                panel,
                parent,
                name,
                remote,
            } => {
                self.active = panel;
                if let Some(rem) = remote {
                    self.spawn_remote_mkdir(panel, rem, name);
                } else {
                    match ops::create_directory(&parent, &name) {
                        Ok(path) => {
                            self.refresh_both_active_panels();
                            self.set_status(tr!("Created folder: {}", display_path(&path)));
                        }
                        Err(err) => self.fail(tr!("Create folder failed"), err),
                    }
                }
            }
            Outcome::CreateFile {
                panel,
                parent,
                name,
            } => {
                self.active = panel;
                match ops::create_empty_file(&parent, &name) {
                    Ok(path) => {
                        self.refresh_both_active_panels();
                        self.set_status(tr!("Created file: {}", display_path(&path)));
                        if let Err(err) = platform::edit_file(&path) {
                            self.set_error(tr!("Cannot start the text editor: {}", err));
                        }
                    }
                    Err(err) => self.fail(tr!("Create file failed"), err),
                }
            }
            Outcome::Delete {
                targets,
                permanent,
                remote,
            } => {
                if let Some((spec, items)) = remote {
                    self.spawn_remote_delete_job(ctx, spec, items);
                } else {
                    self.spawn_delete_job(ctx, targets, permanent);
                }
            }
            Outcome::ArchivePasswordAccepted { zip_path, next } => {
                // Quick View 先前顯示「需要密碼」，現在可以重新載入。
                if let Some(qv) = &mut self.quick_view {
                    qv.identity.clear();
                }
                for window in self.lister_windows.iter_mut().filter(|w| w.follow_cursor) {
                    window.request_reload();
                }
                match next {
                    AfterPassword::View {
                        inner_path,
                        display_name,
                    } => self.open_lister_archive_entry(zip_path, inner_path, display_name),
                    AfterPassword::Open {
                        panel,
                        inner_dir,
                        new_tab: Some(activate),
                    } => self.new_archive_tab_panel(panel, &zip_path, &inner_dir, activate),
                    AfterPassword::Open {
                        panel, inner_dir, ..
                    } => self.open_archive_panel(panel, &zip_path, &inner_dir),
                    AfterPassword::Extract { into_subfolder } => {
                        self.start_extract_zip_file(into_subfolder);
                    }
                }
            }
            Outcome::RemoteConnect { panel, spec } => {
                self.spawn_remote_connect(panel, spec);
            }
            Outcome::RemoteTransfer {
                panel,
                spec,
                enqueue,
            } => {
                if enqueue {
                    self.enqueue_transfer(ctx, panel, spec);
                } else {
                    self.spawn_transfer_foreground(ctx, panel, spec);
                }
            }
            Outcome::RemoteRename {
                panel,
                location,
                old_name,
                new_name,
            } => {
                self.spawn_remote_rename(panel, location, old_name, new_name);
            }
            Outcome::Navigate { panel, path } => {
                self.active = panel;
                self.navigate_panel(panel, &path);
            }
            Outcome::SelectMask {
                panel,
                mask,
                select,
            } => {
                self.active = panel;
                self.panels[panel]
                    .active_tab_mut()
                    .select_by_mask(&mask, select);
                self.set_status(tr!(
                    "Selected {} item(s)",
                    self.panels[panel].active_tab().selected_count()
                ));
            }
            Outcome::QuickFilter { panel, mask } => {
                self.active = panel;
                let show_hidden = self.show_hidden;
                let dirs_first = self.dirs_first;
                match mask {
                    Some(mask) => {
                        self.panels[panel].active_tab_mut().set_filter(
                            mask.clone(),
                            show_hidden,
                            dirs_first,
                        );
                        self.set_status(if mask.is_empty() {
                            tr!("Filter cleared").to_string()
                        } else {
                            tr!("Filter: {}", mask)
                        });
                    }
                    None => {
                        self.panels[panel].active_tab_mut().set_filter(
                            String::new(),
                            show_hidden,
                            dirs_first,
                        );
                        self.set_status(tr!("Filter cleared"));
                    }
                }
            }
            Outcome::MultiRename { panel, plan } => {
                self.active = panel;
                match execute_rename_plan(&plan) {
                    Ok(report) => {
                        self.refresh_both_active_panels();
                        if report.moved == 0 {
                            self.set_status(tr!("No items needed renaming."));
                        } else {
                            self.set_status(tr!("Renamed {} item(s)", report.moved));
                        }
                    }
                    Err(err) => self.fail(tr!("Multi-rename failed"), err),
                }
            }
            Outcome::SetCommandLine(command) => {
                self.cmdline = command;
                self.set_status(tr!("Command loaded from history."));
            }
            Outcome::HotlistJump {
                panel,
                path,
                target_path,
            } => {
                self.active = panel;
                self.navigate_panel(panel, &path);
                if let Some(target) = target_path {
                    self.navigate_panel(1 - panel, &target);
                }
            }
            Outcome::Extract {
                panel,
                zip_path,
                selections,
                dest_dir,
                policy,
                enqueue,
            } => {
                let spec = TransferSpec::Extract {
                    archive_path: zip_path,
                    selections,
                    dest_dir,
                    policy,
                };
                if enqueue {
                    self.enqueue_transfer(ctx, panel, spec);
                } else {
                    self.spawn_transfer_foreground(ctx, panel, spec);
                }
            }
            Outcome::Pack {
                panel,
                zip_path,
                sources,
                format,
                compress,
                password,
                enqueue,
            } => {
                let options = PackOptions {
                    format,
                    compress,
                    password,
                    rar_path: self.prefs.rar_path.clone(),
                };
                let spec = TransferSpec::Compress {
                    archive_path: zip_path,
                    sources,
                    options,
                };
                if enqueue {
                    self.enqueue_transfer(ctx, panel, spec);
                } else {
                    self.spawn_transfer_foreground(ctx, panel, spec);
                }
            }
            Outcome::CreateChecksum {
                panel,
                sources,
                base_dir,
                algo,
                output,
            } => {
                self.spawn_create_checksum_job(ctx, panel, sources, base_dir, algo, output);
            }
            Outcome::SplitFile {
                panel,
                source,
                dest_dir,
                mode,
                overwrite,
            } => {
                self.spawn_split_job(ctx, panel, source, dest_dir, mode, overwrite);
            }
            Outcome::CombineFiles {
                panel,
                plan,
                dest_file,
                overwrite,
            } => {
                self.spawn_combine_job(ctx, panel, plan, dest_file, overwrite);
            }
            Outcome::SearchGoTo {
                panel,
                path,
                is_dir,
            } => {
                self.goto_search_result(panel, &path, is_dir);
            }
            Outcome::SearchView { path } => {
                self.open_lister_file(path);
            }
            Outcome::SearchFeed {
                panel,
                root,
                query_label,
                results,
            } => {
                self.feed_search_results(panel, root, query_label, results);
            }
            Outcome::Sync {
                left_root,
                right_root,
                tasks,
                use_trash,
            } => {
                let tasks: Vec<SyncTask> = tasks
                    .into_iter()
                    .filter(|task| task.action != SyncAction::Skip)
                    .collect();
                if tasks.is_empty() {
                    self.set_status(tr!("No synchronization actions selected."));
                } else {
                    self.spawn_sync_job(ctx, left_root, right_root, tasks, use_trash);
                }
            }
            Outcome::Settings(save) => {
                let SettingsSave {
                    settings,
                    keymap,
                    clear_history,
                } = *save;
                let listing_changed = self.show_hidden != settings.show_hidden
                    || self.dirs_first != settings.dirs_first
                    || self.prefs.dirs_sort_by_name != settings.prefs.dirs_sort_by_name
                    || self.prefs.natural_sort != settings.prefs.natural_sort;
                self.keymap = keymap;
                self.font_family = settings.family.trim().to_string();
                self.font_size = settings.size;
                self.font_bold = settings.bold;
                self.font_italic = settings.italic;
                self.theme = settings.theme;
                self.dark_theme = settings.dark_theme;
                self.theme_mode = settings.theme_mode;
                self.icon_theme = settings.icon_theme;
                self.app_icon = settings.app_icon;
                self.language = settings.language;
                self.show_hidden = settings.show_hidden;
                self.dirs_first = settings.dirs_first;
                self.panel_view_modes[LEFT] = settings.prefs.left_view_mode;
                self.panel_view_modes[RIGHT] = settings.prefs.right_view_mode;
                self.prefs = settings.prefs;
                set_external_archive_tools(ExternalArchiveTools {
                    rar_path: self.prefs.rar_path.clone(),
                    unrar_path: self.prefs.unrar_path.clone(),
                });
                if clear_history {
                    self.cmd_history.clear();
                } else {
                    let limit = self.prefs.command_history_limit.max(1);
                    if self.cmd_history.len() > limit {
                        let drain = self.cmd_history.len() - limit;
                        self.cmd_history.drain(0..drain);
                    }
                }
                self.sync_tab_sort_prefs();
                if listing_changed {
                    self.refresh_both_active_panels();
                }
                match self.save_config() {
                    Ok(path) => {
                        let label = if settings.family.trim().is_empty() {
                            tr!("built-in font").to_string()
                        } else {
                            settings.family.trim().to_string()
                        };
                        self.set_status(tr!(
                            "Settings saved (font: {}, size: {} pt) -> {}",
                            label,
                            format!("{:.0}", settings.size),
                            display_path(&path)
                        ));
                    }
                    Err(err) => self.fail(tr!("Save settings failed"), err),
                }
            }
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        #[cfg(target_os = "linux")]
        self.register_global_menu(frame);
        #[cfg(not(target_os = "linux"))]
        let _ = frame;
        self.repaint_ctx = Some(ui.ctx().clone());
        self.last_window_size = ui.max_rect().size();
        self.follow_system_theme(ui.ctx());
        self.poll_job();
        self.poll_transfer_queue(ui.ctx());
        self.poll_remote_task(ui.ctx());
        self.poll_space_calc(ui.ctx());
        self.poll_inline_rename(ui.ctx());
        self.thumbnails.poll(ui.ctx());
        self.handle_close_request(ui.ctx());
        self.handle_keyboard(ui.ctx());
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        self.poll_native_menu(ui.ctx());
        if self.job.is_none() {
            self.modal_ui(ui.ctx());
        }
        self.job_ui(ui.ctx());
        self.transfer_queue_ui(ui.ctx());
        self.close_confirm_ui(ui.ctx());
        self.refresh_quick_view(ui.ctx());

        let total_width = ui.available_width();
        let ratio = self.effective_prefs().panel_split_ratio;
        let max_left = (total_width - 240.0).max(240.0);
        let half = (total_width * ratio).clamp(240.0, max_left);

        egui::Panel::bottom("rscommander_bottom")
            .resizable(false)
            .frame(egui::Frame::new().inner_margin(egui::Margin::same(4)))
            .show(ui, |ui| self.bottom_ui(ui));

        if self.show_menubar() {
            egui::Panel::top("rscommander_menubar")
                .resizable(false)
                .frame(egui::Frame::new().inner_margin(egui::Margin::same(2)))
                .show(ui, |ui| self.menubar_ui(ui));
        }

        if self.effective_prefs().show_toolbar {
            egui::Panel::top("rscommander_top")
                .resizable(false)
                .frame(egui::Frame::new().inner_margin(egui::Margin::same(4)))
                .show(ui, |ui| self.top_summary_ui(ui));
        }

        let left_active = self.active == LEFT;
        let left_quick_view = matches!(
            self.quick_view.as_ref(),
            Some(qv) if qv.target_panel == LEFT
        );
        let mut left_panel = egui::Panel::left(format!(
            "rscommander_left_{}",
            (ratio * 100.0).round() as u32
        ))
        .resizable(true)
        .default_size(half)
        .size_range(240.0..=(total_width - 240.0).max(280.0));
        // 視窗寬度改變時依目前比例重設左面板寬度，避免縮小後再放大仍卡在最小寬度。
        // 設定中的分割比例改變時捨棄舊比例，改用新設定。
        let prev_split = self
            .split_layout
            .filter(|&(_, _, prefs_ratio)| prefs_ratio == ratio);
        if let Some((prev_total, live_ratio, _)) = prev_split
            && (prev_total - total_width).abs() > 0.5
        {
            left_panel = left_panel.exact_size(
                (total_width * live_ratio).clamp(240.0, (total_width - 240.0).max(280.0)),
            );
        }
        let left_response = left_panel
            .frame(
                egui::Frame::new()
                    .fill(panel_bg(
                        left_active || left_quick_view,
                        ui.visuals().panel_fill,
                    ))
                    .stroke(panel_border(left_active, ui.visuals()))
                    .corner_radius(4)
                    .inner_margin(egui::Margin::same(4)),
            )
            .show(ui, |ui| {
                if left_quick_view {
                    self.quick_view_ui(ui, LEFT);
                } else {
                    self.panel_ui(ui, LEFT);
                }
            });
        // 只在使用者按住滑鼠（拖曳分隔線）時更新比例；
        // 被上下限或內容最小寬度暫時撐開的寬度不會覆寫比例。
        let live_ratio = match prev_split {
            Some((_, live_ratio, _)) if !ui.input(|i| i.pointer.primary_down()) => live_ratio,
            Some(_) => left_response.response.rect.width() / total_width.max(1.0),
            None => ratio,
        };
        self.split_layout = Some((total_width, live_ratio, ratio));

        let right_active = self.active == RIGHT;
        let right_quick_view = matches!(
            self.quick_view.as_ref(),
            Some(qv) if qv.target_panel == RIGHT
        );
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(panel_bg(
                        right_active || right_quick_view,
                        ui.visuals().panel_fill,
                    ))
                    .stroke(panel_border(right_active, ui.visuals()))
                    .corner_radius(4)
                    .inner_margin(egui::Margin::same(4)),
            )
            .show(ui, |ui| {
                if right_quick_view {
                    self.quick_view_ui(ui, RIGHT);
                } else {
                    self.panel_ui(ui, RIGHT);
                }
            });

        // 在主視窗所有面板繪製完成後渲染獨立 Lister／Quick View 視窗。
        self.render_lister_windows(ui.ctx());
    }
}

impl Drop for App {
    fn drop(&mut self) {
        // 通知所有背景工作停止，並短暫等待檔案操作收尾（清掉半成品）後才結束。
        match &self.modal {
            Some(Modal::Finder(dialog)) => {
                if let Some(running) = &dialog.running {
                    running.cancel.store(true, Ordering::Relaxed);
                }
            }
            Some(Modal::Sync(dialog)) => {
                if let Some(running) = &dialog.running {
                    running.cancel.store(true, Ordering::Relaxed);
                }
            }
            _ => {}
        }
        // 先同時通知前景與背景佇列取消（含喚醒暫停中的執行緒），再共用單一 5 秒上限並行等待收尾。
        if let Some(job) = &self.job {
            job.cancel_and_wake();
        }
        self.transfer_queue.cancel_all();
        let deadline = Instant::now() + Duration::from_secs(5);
        if let Some(job) = &self.job {
            job.wait_until(deadline);
        }
        self.transfer_queue.wait_active_until(deadline);
        // 優雅關閉所有尚在連線中的遠端工作階段。
        for (_, session) in self.remote_sessions.drain() {
            session.disconnect();
        }
        if !self.config_load_failed && self.prefs.save_on_exit {
            let _ = self.save_config();
        }
    }
}

fn configure_style(ctx: &egui::Context) {
    ctx.all_styles_mut(|style| {
        style.spacing.item_spacing = Vec2::new(4.0, 3.0);
        style.spacing.button_padding = Vec2::new(5.0, 2.0);
        style
            .text_styles
            .insert(TextStyle::Body, FontId::proportional(13.0));
        style
            .text_styles
            .insert(TextStyle::Button, FontId::proportional(12.5));
        style
            .text_styles
            .insert(TextStyle::Small, FontId::proportional(11.0));
        style
            .text_styles
            .insert(TextStyle::Monospace, FontId::monospace(12.5));
    });
    skin::apply_chrome_style(ctx);
}

/// 套用字型設定（字型名稱 + 字型大小 + 粗體 + 斜體）。
///
/// `family` 為空字串時使用 egui 內建字型；找不到對應的字型檔時回傳錯誤
/// 訊息，呼叫端自行決定是否退回內建字型。粗體／斜體找不到對應字型檔時依序退回最接近字重。
fn apply_font_settings(
    ctx: &egui::Context,
    installed: &[FontEntry],
    family: &str,
    size: f32,
    bold: bool,
    italic: bool,
) -> Result<(), String> {
    let family = family.trim();
    let size = size.clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
    if family.is_empty() {
        install_builtin_font(ctx, size);
        return Ok(());
    }
    let entry = fonts::find_style_variant(installed, family, bold, italic)
        .or_else(|| {
            if bold && italic {
                fonts::find_style_variant(installed, family, true, false)
                    .or_else(|| fonts::find_style_variant(installed, family, false, true))
            } else {
                None
            }
        })
        .or_else(|| fonts::find_font_file(installed, family));
    let Some(entry) = entry else {
        return Err(tr!("Font not found: {}", family));
    };
    let bytes = fonts::read_font_file(&entry.path).map_err(|err| err.to_string())?;
    install_user_font(ctx, size, Arc::new(egui::FontData::from_owned(bytes)));
    Ok(())
}

/// 套用配色：面板背景、選取高亮與一般文字色。
/// 外觀模式實際上是否為深色；「跟隨系統」時依作業系統回報（未知時視為淺色）。
fn resolve_dark(ctx: &egui::Context, mode: ThemeMode) -> bool {
    match mode {
        ThemeMode::System => ctx.system_theme() == Some(egui::Theme::Dark),
        ThemeMode::Light => false,
        ThemeMode::Dark => true,
    }
}

/// 套用外觀：決定深淺色、設定基礎 visuals 與擬物化外觀，再套上使用者配色。
fn apply_appearance(
    ctx: &egui::Context,
    mode: ThemeMode,
    light: &ThemeSettings,
    dark: &ThemeSettings,
) {
    let is_dark = resolve_dark(ctx, mode);
    skin::set_dark(is_dark);
    let (theme, colors) = if is_dark {
        (egui::Theme::Dark, dark)
    } else {
        (egui::Theme::Light, light)
    };
    ctx.set_theme(theme);
    ctx.set_visuals(base_visuals(is_dark));
    apply_theme(ctx, colors);
}

/// 深 / 淺色的基礎 visuals（面板背景、文字與選取色之後由使用者配色覆蓋）。
fn base_visuals(dark: bool) -> egui::Visuals {
    if dark {
        let mut visuals = egui::Visuals::dark();
        visuals.window_fill = Color32::from_rgb(40, 41, 44);
        visuals.extreme_bg_color = Color32::from_rgb(24, 25, 27);
        visuals.selection.stroke = Stroke::new(1.0, Color32::WHITE);
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, Color32::from_gray(70));
        visuals.widgets.inactive.bg_fill = Color32::from_gray(60);
        visuals
    } else {
        let mut visuals = egui::Visuals::light();
        visuals.window_fill = Color32::from_rgb(246, 246, 246);
        visuals.extreme_bg_color = Color32::WHITE;
        visuals.selection.stroke = Stroke::new(1.0, Color32::WHITE);
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, Color32::from_gray(180));
        visuals.widgets.inactive.bg_fill = Color32::from_rgb(232, 232, 232);
        visuals
    }
}

fn apply_theme(ctx: &egui::Context, theme: &ThemeSettings) {
    let mut visuals = ctx.style_of(ctx.theme()).visuals.clone();
    skin::apply_chrome_visuals(&mut visuals);
    visuals.panel_fill = theme.panel_bg;
    visuals.selection.bg_fill = theme.selection;
    visuals.override_text_color = Some(theme.text);
    ctx.set_visuals(visuals);
}

/// 使用內建字型（egui 預設字型集），只用來調整字型大小。
fn install_builtin_font(ctx: &egui::Context, size: f32) {
    ctx.set_fonts(egui::FontDefinitions::default());
    set_text_styles(ctx, size);
}

/// 使用者選定的字型：把它排在比例字型家族的最前面。
///
/// 後面仍保留內建字型，萬一使用者選的字型缺字（例如中文）還能顯示。
fn install_user_font(ctx: &egui::Context, size: f32, data: Arc<egui::FontData>) {
    let mut defs = egui::FontDefinitions::default();
    defs.font_data.insert(USER_FONT_DATA_KEY.to_string(), data);
    let mut proportional = vec![USER_FONT_DATA_KEY.to_string()];
    if let Some(defaults) = defs.families.get(&egui::FontFamily::Proportional) {
        proportional.extend(defaults.iter().cloned());
    }
    defs.families
        .insert(egui::FontFamily::Proportional, proportional);
    ctx.set_fonts(defs);
    set_text_styles(ctx, size);
}

/// 依字型大小更新文字樣式；等寬字型維持 egui 內建的等寬家族。
fn set_text_styles(ctx: &egui::Context, size: f32) {
    ctx.all_styles_mut(|style| {
        style
            .text_styles
            .insert(TextStyle::Body, FontId::proportional(size));
        style
            .text_styles
            .insert(TextStyle::Button, FontId::proportional(size * 0.96));
        style
            .text_styles
            .insert(TextStyle::Small, FontId::proportional(size * 0.85));
        style
            .text_styles
            .insert(TextStyle::Heading, FontId::proportional(size * 1.3));
        style
            .text_styles
            .insert(TextStyle::Monospace, FontId::monospace(size * 0.96));
    });
}

/// 檔案列表的圖示大小（列高改由 `RowDensity::row_height` 控制）。
const ROW_ICON_SIZE: f32 = 20.0;

fn sort_header_label(
    label: &str,
    column: SortColumn,
    current: SortColumn,
    order: SortOrder,
) -> String {
    if column == current {
        match order {
            SortOrder::Ascending => format!("{label} ^"),
            SortOrder::Descending => format!("{label} v"),
        }
    } else {
        label.to_string()
    }
}

fn archive_selection_names(archive: &ArchiveLocation, targets: &[FileEntry]) -> Vec<String> {
    targets
        .iter()
        .filter_map(|entry| {
            let inner = inner_path_from_entry(&archive.zip_path, &entry.path)?;
            if inner.is_empty() {
                return None;
            }
            if entry.is_dir_like() {
                Some(format!("{}/", inner.trim_matches('/')))
            } else {
                Some(inner)
            }
        })
        .collect()
}

fn resolve_typed_path(base: &Path, text: &str) -> PathBuf {
    let trimmed = text.trim().trim_matches('"');
    // `~` 或 `~/...` 展開為使用者家目錄。
    let home_rest = if trimmed == "~" {
        Some("")
    } else {
        trimmed
            .strip_prefix("~/")
            .or_else(|| cfg!(windows).then(|| trimmed.strip_prefix("~\\")).flatten())
    };
    if let Some(rest) = home_rest
        && let Some(home) = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
    {
        return PathBuf::from(home).join(rest);
    }
    let path = PathBuf::from(trimmed);
    if path.is_absolute() {
        path
    } else {
        base.join(path)
    }
}

/// Shift+F5 同目錄複製改名的預設新名稱：`<name> - Copy`（檔名保留副檔名，
/// 例如 `report.txt` -> `report - Copy.txt`；資料夾與沒有副檔名的檔名
/// 則為 `<name> - Copy`）。
fn default_copy_name(source: &Path) -> String {
    let full = source
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| tr!("Item").to_string());
    if source.is_dir() {
        return format!("{} - Copy", full);
    }
    match (source.file_stem(), source.extension()) {
        (Some(stem), Some(ext)) => {
            format!(
                "{} - Copy.{}",
                stem.to_string_lossy(),
                ext.to_string_lossy()
            )
        }
        _ => format!("{} - Copy", full),
    }
}

// ----------------------------------------------------------------------
// Actions, dialogs and modal renderer
// ----------------------------------------------------------------------

/// 拖曳中的分頁（egui drag-and-drop payload）。
#[derive(Clone, Copy)]
struct TabDragPayload {
    panel: usize,
    idx: usize,
}

enum Action {
    ActivatePanel(usize),
    ActivateTab {
        panel: usize,
        idx: usize,
    },
    CloseTab {
        panel: usize,
        idx: usize,
    },
    /// 拖放分頁：`to_idx` 是目標面板中的插入位置（以移動前的索引計）。
    MoveTab {
        from: TabDragPayload,
        to_panel: usize,
        to_idx: usize,
    },
    NewTab {
        panel: usize,
        activate: bool,
    },
    GoUp {
        panel: usize,
    },
    Back {
        panel: usize,
    },
    Forward {
        panel: usize,
    },
    NavigatePath {
        panel: usize,
        path: PathBuf,
    },
    OpenHotlist(usize),
    DisconnectRemote(usize),
    CycleViewMode(usize),
    NavigateText {
        panel: usize,
        text: String,
    },
    Sort {
        panel: usize,
        column: SortColumn,
    },
    RowClicked {
        panel: usize,
        idx: usize,
        on_name_col: bool,
    },
    RowToggled {
        panel: usize,
        idx: usize,
    },
    RowContextClicked {
        panel: usize,
        idx: usize,
    },
    RowActivated {
        panel: usize,
        idx: usize,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TransferKind {
    Copy,
    Move,
}

impl TransferKind {
    fn title(self) -> &'static str {
        match self {
            TransferKind::Copy => tr!("Copy"),
            TransferKind::Move => tr!("Move"),
        }
    }
}

struct TransferDialog {
    kind: TransferKind,
    panel: usize,
    sources: Vec<PathBuf>,
    base_dir: PathBuf,
    dest_dir: String,
    conflicts: Option<Vec<PathBuf>>,
    overwrite_flags: Vec<bool>,
    error: Option<String>,
    cut_after_success: bool,
    /// Some(name)：同目錄複製改名模式（Shift+F5 單選），`base_dir` 下的新檔名；
    /// `dest_dir` 在此模式下不顯示也不使用。None：一般複製/移動到 `dest_dir`。
    rename_to: Option<String>,
    /// 衝突確認後是否送入背景作業佇列而非前景執行。
    queue_in_background: bool,
}

struct ExtractDialog {
    panel: usize,
    zip_path: PathBuf,
    selections: Vec<String>,
    base_dir: PathBuf,
    dest_dir: String,
    conflicts: Option<Vec<PathBuf>>,
    overwrite_flags: Vec<bool>,
    error: Option<String>,
    /// 衝突確認後是否送入背景作業佇列而非前景執行。
    queue_in_background: bool,
    /// 選取含加密項目，需要顯示密碼欄位。
    ask_password: bool,
    password: String,
}

/// 封存檔密碼驗證成功後要繼續的動作。
#[derive(Clone)]
enum AfterPassword {
    /// 檢視加密項目。
    View {
        inner_path: String,
        display_name: String,
    },
    /// 瀏覽檔名清單已加密的封存檔；`new_tab` 為 `Some(是否切換過去)` 時開新分頁。
    Open {
        panel: usize,
        inner_dir: String,
        new_tab: Option<bool>,
    },
    /// 對游標所在、檔名清單已加密的封存檔開啟解壓對話框。
    Extract { into_subfolder: bool },
}

/// 詢問加密封存檔密碼的對話框狀態。
struct ArchivePasswordDialog {
    zip_path: PathBuf,
    next: AfterPassword,
    password: String,
    error: Option<String>,
    /// 首次顯示時讓密碼欄位取得焦點。
    focus: bool,
}

struct PackDialog {
    panel: usize,
    sources: Vec<PathBuf>,
    base_dir: PathBuf,
    zip_path: String,
    format: PackFormat,
    compress: bool,
    password: String,
    error: Option<String>,
}

/// 建立校驗檔（SHA-256 / MD5）對話框狀態。
struct CreateChecksumDialog {
    panel: usize,
    sources: Vec<PathBuf>,
    base_dir: PathBuf,
    algo: ChecksumAlgo,
    output_path: String,
    separate_per_file: bool,
    error: Option<String>,
}

/// 驗證校驗檔結果視窗狀態。
struct VerifyChecksumDialog {
    report: ChecksumVerifyReport,
    only_errors: bool,
    copied_notice: bool,
}

/// 分割檔案對話框狀態。
struct SplitDialog {
    panel: usize,
    source: PathBuf,
    file_size: u64,
    base_dir: PathBuf,
    dest_dir: String,
    /// `false` 為依每片大小分割，`true` 為依份數平均分割。
    by_parts: bool,
    size_input: String,
    size_unit: SplitSizeUnit,
    /// 點選精確預設（如 1.44 MB 軟碟或 4.7 GB DVD）時保留精確位元組數，使用者手動修改輸入後歸零。
    exact_preset_bytes: Option<u64>,
    parts_input: String,
    overwrite: bool,
    error: Option<String>,
}

/// 合併檔案對話框狀態。
struct CombineDialog {
    panel: usize,
    plan: CombinePlan,
    base_dir: PathBuf,
    dest_file: String,
    /// 輸出檔是否已存在（僅在路徑變更時重新檢查，避免每幀存取檔案系統）。
    target_exists: bool,
    overwrite: bool,
    error: Option<String>,
}

struct MultiRenameDialog {
    panel: usize,
    sources: Vec<PathBuf>,
    rules: RenameRules,
    preview: Result<Vec<crate::core::rename::RenamePlanItem>, Vec<String>>,
    dirty: bool,
}

struct CommandHistoryDialog {
    history: Vec<String>,
}

/// Find Files 對話框分頁。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FinderTab {
    General,
    Advanced,
}

/// Find Files 進階篩選條件狀態（大小 / 日期 / 屬性）。
#[derive(Clone, Debug)]
struct FinderAdvanced {
    /// 啟用修改日期區間篩選（YYYY-MM-DD）。
    use_date_range: bool,
    date_from: String,
    date_to: String,
    /// 啟用「不早於」相對時間篩選。
    use_not_older: bool,
    not_older_value: String,
    not_older_unit: AgeUnit,
    /// 啟用檔案大小上下限篩選。
    use_size: bool,
    min_size: String,
    min_size_unit: SizeUnit,
    max_size: String,
    max_size_unit: SizeUnit,
    /// 啟用檔案屬性三態篩選。
    use_attributes: bool,
    attributes: AttrFilter,
}

impl Default for FinderAdvanced {
    fn default() -> Self {
        Self {
            use_date_range: false,
            date_from: String::new(),
            date_to: String::new(),
            use_not_older: false,
            not_older_value: "7".to_string(),
            not_older_unit: AgeUnit::Days,
            use_size: false,
            min_size: String::new(),
            min_size_unit: SizeUnit::Kilobytes,
            max_size: String::new(),
            max_size_unit: SizeUnit::Megabytes,
            use_attributes: false,
            attributes: AttrFilter::default(),
        }
    }
}

impl FinderAdvanced {
    /// 是否有任一進階條件處於啟用狀態。
    fn is_active(&self) -> bool {
        self.use_date_range || self.use_not_older || self.use_size || self.use_attributes
    }
}

struct FinderDialog {
    panel: usize,
    base_dir: PathBuf,
    tab: FinderTab,
    root: String,
    mask: String,
    contains: String,
    case_sensitive: bool,
    include_subdirs: bool,
    advanced: FinderAdvanced,
    running: Option<FinderRunning>,
    results: Vec<SearchMatch>,
    selected: Option<usize>,
    stats: SearchProgress,
    error: Option<String>,
    finished: bool,
    truncated: bool,
    cancelled: bool,
}

struct FinderRunning {
    receiver: Receiver<FinderEvent>,
    cancel: Arc<AtomicBool>,
}

enum FinderEvent {
    Progress(SearchProgress),
    Finished(Result<SearchResult, String>),
}

struct CompareDialog {
    left_path: PathBuf,
    right_path: PathBuf,
    left_source: CompareSource,
    right_source: CompareSource,
    ignore_whitespace: bool,
    /// 切換選項後重新比較失敗的訊息（保留上一次結果）。
    error: Option<String>,
    result: CompareResult,
    diff_rows: Vec<usize>,
    current_diff: usize,
    scroll_to: Option<usize>,
}

impl CompareDialog {
    /// 依目前選項重新讀取並比較兩側內容。
    fn recompare(&mut self) {
        match compare_sources(
            &self.left_source,
            &self.right_source,
            self.ignore_whitespace,
        ) {
            Ok(result) => {
                self.result = result;
                self.error = None;
                self.refresh_diff_rows();
            }
            Err(err) => self.error = Some(tr!("Compare failed: {}", err)),
        }
    }

    /// 由比較結果重建差異列索引，並捲動到第一個差異。
    fn refresh_diff_rows(&mut self) {
        self.diff_rows = match &self.result.kind {
            CompareKind::Text { rows, .. } => rows
                .iter()
                .enumerate()
                .filter(|(_, row)| row.kind != RowKind::Equal)
                .map(|(idx, _)| idx)
                .collect(),
            _ => Vec::new(),
        };
        self.current_diff = 0;
        self.scroll_to = self.diff_rows.first().copied();
    }

    fn current_diff_row(&self) -> Option<usize> {
        self.diff_rows.get(self.current_diff).copied()
    }

    fn move_diff(&mut self, delta: isize) {
        if self.diff_rows.is_empty() {
            return;
        }
        let len = self.diff_rows.len() as isize;
        let next = (self.current_diff as isize + delta).rem_euclid(len) as usize;
        self.current_diff = next;
        self.scroll_to = Some(self.diff_rows[next]);
    }
}

struct SyncDialog {
    left_root: PathBuf,
    right_root: PathBuf,
    include_subdirs: bool,
    compare_content: bool,
    /// 刪除動作移至資源回收筒／垃圾桶（預設值沿用一般刪除設定）。
    use_trash: bool,
    running: Option<SyncScanRunning>,
    items: Vec<SyncItem>,
    actions: Vec<SyncAction>,
    progress: SyncProgress,
    scanned_files: u64,
    scanned_dirs: u64,
    same_files: u64,
    error: Option<String>,
    finished: bool,
    cancelled: bool,
}

struct SyncScanRunning {
    receiver: Receiver<SyncScanEvent>,
    cancel: Arc<AtomicBool>,
}

enum SyncScanEvent {
    Progress(SyncProgress),
    Finished(Result<SyncPlan, String>),
}

struct MoveDialog {
    panel: usize,
    source: PathBuf,
    base_dir: PathBuf,
    target: String,
    error: Option<String>,
    rename_in_place: bool,
    /// 目標是已存在的檔案、等待使用者確認覆寫時為 Some（內容為解析後的目標）。
    confirm_overwrite: Option<PathBuf>,
}

struct MkdirDialog {
    panel: usize,
    parent: PathBuf,
    name: String,
    error: Option<String>,
    /// 若在遠端面板建資料夾，保存遠端位置。
    remote: Option<RemoteLocation>,
}

struct NewFileDialog {
    panel: usize,
    parent: PathBuf,
    name: String,
    error: Option<String>,
}

struct DeleteDialog {
    targets: Vec<PathBuf>,
    permanent: bool,
    /// 若在遠端面板刪除，保存連線規格與遠端項目清單。
    remote: Option<(RemoteConnectionSpec, Vec<RemoteItem>)>,
}

/// 遠端連線管理員對話框狀態（FTP / FTPS / SFTP）。
struct RemoteManagerDialog {
    panel: usize,
    profiles: Vec<RemoteProfile>,
    selected: Option<usize>,
    draft: RemoteProfile,
    /// 埠號輸入緩衝（避免清空再輸入時被強制補 0）。
    port_input: String,
    /// 僅存於記憶體的密碼／私鑰口令，絕不寫入設定檔。
    password: String,
    connecting: bool,
    /// 等待使用者確認的主機金鑰；確認前鎖定其他欄位。
    host_key: Option<Box<PendingHostKey>>,
    error: Option<String>,
    needs_save: bool,
}

impl RemoteManagerDialog {
    fn busy(&self) -> bool {
        self.connecting || self.host_key.is_some()
    }
}

/// 顯示未知主機的指紋，回傳使用者同意後要重試的連線。預設（Enter）不會信任。
fn render_host_key_prompt(ui: &mut egui::Ui, dialog: &mut RemoteManagerDialog) -> Outcome {
    let Some(pending) = &dialog.host_key else {
        return Outcome::Keep;
    };
    ui.label(tr!(
        "First connection to {}. Check that this fingerprint matches the server:",
        pending.spec.profile.endpoint_label()
    ));
    ui.label(
        RichText::new(format!(
            "{} {}",
            pending.key.algorithm(),
            pending.key.fingerprint()
        ))
        .monospace(),
    );
    if pending.key.other_key_recorded {
        ui.colored_label(
            error_red(),
            tr!(
                "WARNING: a different type of key is recorded for this host. Continue only if you know the server changed."
            ),
        );
    }
    ui.add_space(8.0);
    let (trust, cancel) = ui
        .horizontal(|ui| {
            (
                skin::button_tone(ui, tr!("Trust and Connect"), Tone::Blue).clicked(),
                skin::button(ui, tr!("Cancel")).clicked(),
            )
        })
        .inner;
    if cancel {
        dialog.host_key = None;
    } else if trust {
        match remote::trust_host_key(&pending.key) {
            Ok(()) => {
                let spec = pending.spec.clone();
                dialog.host_key = None;
                return Outcome::RemoteConnect {
                    panel: dialog.panel,
                    spec,
                };
            }
            Err(err) => {
                dialog.error = Some(tr!("Cannot save the host key: {}", err));
                dialog.host_key = None;
            }
        }
    }
    Outcome::Keep
}

/// 遠端傳輸方向與必要規格。
enum RemoteTransferDirection {
    Download {
        spec: RemoteConnectionSpec,
        items: Vec<RemoteItem>,
        base_local_dir: PathBuf,
    },
    Upload {
        spec: RemoteConnectionSpec,
        sources: Vec<PathBuf>,
        endpoint: String,
    },
}

/// 遠端上傳／下載確認對話框（支援前景執行與 `Queue (F2)` 背景排隊）。
struct RemoteTransferDialog {
    panel: usize,
    direction: RemoteTransferDirection,
    target_input: String,
    overwrite_existing: bool,
    error: Option<String>,
}

/// 遠端單項改名對話框（Shift+F6）。
struct RemoteRenameDialog {
    panel: usize,
    location: RemoteLocation,
    original_name: String,
    new_name: String,
    error: Option<String>,
}

struct SelectMaskDialog {
    panel: usize,
    /// 由「選取」或「取消選取」指令開啟：決定主要按鈕與 Enter 的動作。
    select: bool,
    mask: String,
}

struct QuickFilterDialog {
    panel: usize,
    mask: String,
}

struct DrivesDialog {
    panel: usize,
    drives: Vec<DriveInfo>,
}

struct MessageDialog {
    title: String,
    text: String,
}

/// 目錄熱清單（Directory Hotlist）對話框狀態。
struct HotlistDialog {
    /// 觸發熱清單的面板索引（跳轉目標）。
    panel: usize,
    /// 作用中面板目前的實體路徑（封存內為空字串）。
    current_path: String,
    /// 對面面板目前的實體路徑（封存內為空字串）。
    other_path: String,
    /// 書籤清單複本。
    items: Vec<HotlistItem>,
    /// 各書籤路徑是否遺失的快取（避免每幀繪製對磁碟執行 stat）。
    missing_flags: Vec<bool>,
    /// 即時過濾關鍵字。
    filter: String,
    /// 過濾後清單中的目前選中索引。
    selected: usize,
    /// 是否展開書籤管理編輯面板。
    managing: bool,
    /// 管理模式中目前正在編輯的原始清單索引。
    edit_index: Option<usize>,
    edit_title: String,
    edit_path: String,
    edit_target: String,
    /// 要匯入的 `wincmd.ini` 路徑。
    import_path: String,
    /// 匯入結果摘要。
    notice: Option<String>,
    error: Option<String>,
    /// 開啟對話框的首幀將焦點移至篩選輸入欄。
    focus_filter: bool,
    /// 清單有異動，須於本幀結束前寫入 `rscommander.ini`。
    needs_save: bool,
}

enum Modal {
    Transfer(TransferDialog),
    Move(MoveDialog),
    Mkdir(MkdirDialog),
    NewFile(NewFileDialog),
    Delete(DeleteDialog),
    SelectMask(SelectMaskDialog),
    QuickFilter(QuickFilterDialog),
    Drives(DrivesDialog),
    Message(MessageDialog),
    MultiRename(MultiRenameDialog),
    CommandHistory(CommandHistoryDialog),
    Hotlist(HotlistDialog),
    Extract(ExtractDialog),
    ArchivePassword(ArchivePasswordDialog),
    Pack(PackDialog),
    CreateChecksum(CreateChecksumDialog),
    VerifyChecksum(VerifyChecksumDialog),
    Split(SplitDialog),
    Combine(CombineDialog),
    Finder(FinderDialog),
    Compare(CompareDialog),
    Sync(SyncDialog),
    Settings(Box<SettingsDialog>),
    RemoteManager(RemoteManagerDialog),
    RemoteTransfer(RemoteTransferDialog),
    RemoteRename(RemoteRenameDialog),
}

enum Outcome {
    Keep,
    Close,
    /// 密碼已驗證並記住，接著執行 `next`。
    ArchivePasswordAccepted {
        zip_path: PathBuf,
        next: AfterPassword,
    },
    Transfer {
        kind: TransferKind,
        panel: usize,
        sources: Vec<PathBuf>,
        dest_dir: PathBuf,
        policy: ConflictPolicy,
        cut_after_success: bool,
        /// 僅用於同目錄複製改名（Shift+F5）：單一來源的新檔名；None 表示一般複製/移動。
        rename_to: Option<String>,
        /// 是否送入背景作業佇列（Queue F2）。
        enqueue: bool,
    },
    Move {
        panel: usize,
        source: PathBuf,
        target: PathBuf,
        base_dir: PathBuf,
        /// 使用者已確認覆寫既有的目標檔。
        overwrite: bool,
        /// 是否送入背景作業佇列（Queue F2）。
        enqueue: bool,
    },
    /// 單項搬移的目標是既有資料夾：改用多項搬移的對話框處理衝突（逐項覆寫／略過、合併）。
    MoveIntoFolder {
        panel: usize,
        source: PathBuf,
        base_dir: PathBuf,
        dest_dir: PathBuf,
        enqueue: bool,
    },
    CreateDir {
        panel: usize,
        parent: PathBuf,
        name: String,
        remote: Option<RemoteLocation>,
    },
    CreateFile {
        panel: usize,
        parent: PathBuf,
        name: String,
    },
    Delete {
        targets: Vec<PathBuf>,
        permanent: bool,
        remote: Option<(RemoteConnectionSpec, Vec<RemoteItem>)>,
    },
    RemoteConnect {
        panel: usize,
        spec: RemoteConnectionSpec,
    },
    RemoteTransfer {
        panel: usize,
        spec: TransferSpec,
        enqueue: bool,
    },
    RemoteRename {
        panel: usize,
        location: RemoteLocation,
        old_name: String,
        new_name: String,
    },
    Navigate {
        panel: usize,
        path: PathBuf,
    },
    SelectMask {
        panel: usize,
        mask: String,
        select: bool,
    },
    QuickFilter {
        panel: usize,
        mask: Option<String>,
    },
    MultiRename {
        panel: usize,
        plan: Vec<crate::core::rename::RenamePlanItem>,
    },
    SetCommandLine(String),
    HotlistJump {
        panel: usize,
        path: PathBuf,
        target_path: Option<PathBuf>,
    },
    Extract {
        panel: usize,
        zip_path: PathBuf,
        selections: Vec<String>,
        dest_dir: PathBuf,
        policy: ConflictPolicy,
        enqueue: bool,
    },
    Pack {
        panel: usize,
        zip_path: PathBuf,
        sources: Vec<PathBuf>,
        format: PackFormat,
        compress: bool,
        password: String,
        enqueue: bool,
    },
    CreateChecksum {
        panel: usize,
        sources: Vec<PathBuf>,
        base_dir: PathBuf,
        algo: ChecksumAlgo,
        output: ChecksumOutput,
    },
    SplitFile {
        panel: usize,
        source: PathBuf,
        dest_dir: PathBuf,
        mode: SplitMode,
        overwrite: bool,
    },
    CombineFiles {
        panel: usize,
        plan: CombinePlan,
        dest_file: PathBuf,
        overwrite: bool,
    },
    SearchGoTo {
        panel: usize,
        path: PathBuf,
        is_dir: bool,
    },
    SearchView {
        path: PathBuf,
    },
    SearchFeed {
        panel: usize,
        root: PathBuf,
        query_label: String,
        results: Vec<SearchMatch>,
    },
    Sync {
        left_root: PathBuf,
        right_root: PathBuf,
        tasks: Vec<SyncTask>,
        use_trash: bool,
    },
    /// 設定畫面確定：字型（家族 / 大小 / 粗體）與配色。
    Settings(Box<SettingsSave>),
}

fn build_quick_preview(
    ctx: &egui::Context,
    tab: &Tab,
    entry: Option<&FileEntry>,
    render_markdown: bool,
    max_text_bytes: usize,
) -> (String, QuickPreview) {
    let key = quick_view_identity(tab, entry);
    let Some(entry) = entry else {
        return (
            key,
            QuickPreview::Empty(tr!("No item under the cursor.").to_string()),
        );
    };
    if entry.is_parent() {
        return (
            key,
            QuickPreview::Folder(
                tr!("Parent folder\nPress Enter or Backspace to go up.").to_string(),
            ),
        );
    }
    if let Some(rem) = &tab.remote {
        let url = format!("{}{}", rem.endpoint, entry.path.to_string_lossy());
        return (
            key,
            QuickPreview::Folder(tr!("Remote item\n{}\nPress F3 to view.", url)),
        );
    }
    if entry.is_dir_like() {
        let text = if let Some(arch) = &tab.archive {
            let inner = inner_path_from_entry(&arch.zip_path, &entry.path).unwrap_or_default();
            tr!(
                "Folder inside archive\nArchive: {}\nPath: {}/",
                display_path(&arch.zip_path),
                inner.trim_matches('/')
            )
        } else {
            tr!("Folder\n{}", display_path(&entry.path))
        };
        return (key, QuickPreview::Folder(text));
    }
    if !tab.is_archive()
        && let Some(format) = detect_archive_format(&entry.path)
    {
        let format_title = match format {
            ArchiveFormat::Zip => tr!("ZIP archive"),
            ArchiveFormat::SevenZ => tr!("7z archive"),
            ArchiveFormat::TarZst => tr!("tar.zst archive"),
            ArchiveFormat::Zst => tr!("zstd archive"),
            ArchiveFormat::Rar => tr!("RAR archive"),
        };
        let summary = match crate::core::archive::list_archive_directory(&entry.path, "") {
            Ok(entries) => {
                let count = entries.iter().filter(|e| e.is_selectable()).count();
                let mut lines = vec![
                    format_title.to_string(),
                    display_path(&entry.path),
                    tr!("{} item(s) at archive root", count),
                    String::new(),
                ];
                for item in entries.iter().filter(|e| e.is_selectable()).take(50) {
                    if item.is_dir() {
                        lines.push(tr!("[DIR] {}", item.name));
                    } else {
                        lines.push(format!("{:>12}  {}", format_size(item.size), item.name));
                    }
                }
                if count > 50 {
                    lines.push(tr!("... and {} more", count - 50));
                }
                lines.join("\n")
            }
            Err(err) => tr!("Cannot read archive: {}", err),
        };
        return (key, QuickPreview::Folder(summary));
    }

    if is_image_extension(&entry.name) {
        if entry.size > MAX_IMAGE_BYTES {
            return (
                key,
                QuickPreview::Empty(tr!(
                    "Image too large for preview ({} bytes)",
                    format_size(entry.size)
                )),
            );
        }
        let bytes_result: Result<Vec<u8>, String> = if let Some(arch) = &tab.archive {
            match inner_path_from_entry(&arch.zip_path, &entry.path) {
                Some(inner) => {
                    match read_archive_entry(&arch.zip_path, &inner, Some(MAX_IMAGE_BYTES + 1)) {
                        Ok(data)
                            if data.size > MAX_IMAGE_BYTES
                                || data.bytes.len() as u64 > MAX_IMAGE_BYTES =>
                        {
                            Err(tr!(
                                "Image too large for preview ({} bytes)",
                                format_size(data.size)
                            ))
                        }
                        Ok(data) => Ok(data.bytes),
                        Err(err) => Err(err.to_string()),
                    }
                }
                None => Err(tr!("Cannot resolve archive entry").to_string()),
            }
        } else {
            read_image_file_bytes(&entry.path).map(|(bytes, _)| bytes)
        };
        return match bytes_result {
            Ok(bytes) => match load_image_texture(ctx, &bytes, "quick_view") {
                Ok((texture, width, height)) => (
                    key,
                    QuickPreview::Image {
                        texture,
                        width,
                        height,
                    },
                ),
                Err(err) => (key, QuickPreview::Empty(err)),
            },
            Err(err) => (key, QuickPreview::Empty(err)),
        };
    }

    let content = if let Some(arch) = &tab.archive {
        match inner_path_from_entry(&arch.zip_path, &entry.path) {
            Some(inner) => match read_archive_entry(
                &arch.zip_path,
                &inner,
                Some(max_text_bytes.max(64 * 1024) as u64),
            ) {
                Ok(data) => content_from_bytes(data.bytes, data.size),
                Err(err) => ViewerContent::Message(tr!("Cannot read archive entry: {}", err)),
            },
            None => ViewerContent::Message(tr!("Cannot resolve archive entry.").to_string()),
        }
    } else {
        load_viewer_with_limit(&entry.path, max_text_bytes)
    };
    if render_markdown
        && let ViewerContent::Text { text, .. } = &content
        && crate::mdview::is_markdown_extension(&entry.name)
    {
        return (
            key,
            QuickPreview::Markdown(crate::mdview::MarkdownView::build(ctx, text)),
        );
    }
    (key, QuickPreview::Content(content))
}

fn render_quick_preview_ui(
    ui: &mut egui::Ui,
    preview: &mut QuickPreview,
    max_height: f32,
    viewer_opts: ViewerRenderOpts,
) {
    let height = (max_height - 6.0).max(60.0);
    match preview {
        QuickPreview::Empty(text) | QuickPreview::Folder(text) => {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .max_height(height)
                .show(ui, |ui| {
                    ui.add(egui::Label::new(
                        RichText::new(text.as_str())
                            .monospace()
                            .size(viewer_opts.effective_font_size()),
                    ));
                });
        }
        QuickPreview::Content(content) => {
            render_viewer_content_ui(ui, content, height, viewer_opts);
        }
        QuickPreview::Markdown(view) => view.ui(ui, height),
        QuickPreview::Image {
            texture,
            width,
            height: img_height,
        } => {
            let avail_w = ui.available_width().max(80.0);
            let avail_h = height.max(80.0);
            let scale = (avail_w / *width as f32)
                .min(avail_h / *img_height as f32)
                .clamp(0.01, 1.0);
            let size = Vec2::new(
                (*width as f32 * scale).max(1.0),
                (*img_height as f32 * scale).max(1.0),
            );
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new(tr!("Image: {} x {}", width, img_height))
                        .small()
                        .color(text_gray()),
                );
                ui.add(egui::Image::from_texture(egui::load::SizedTexture::new(
                    texture.id(),
                    size,
                )));
            });
        }
    }
}

fn map_op_error(err: OpError) -> JobFailure {
    match err {
        OpError::Cancelled(report) => JobFailure::Cancelled(report),
        OpError::Io(io_err) => JobFailure::Message(io_err.to_string()),
    }
}

fn format_job_cancelled(kind: JobKind, report: &OpReport) -> String {
    match kind {
        JobKind::Recycle if report.removed > 0 => tr!(
            "{} cancelled ({} item(s) already moved)",
            kind.title(),
            report.removed
        ),
        JobKind::Delete if report.removed > 0 => tr!(
            "{} cancelled ({} item(s) already removed)",
            kind.title(),
            report.removed
        ),
        _ => tr!("{} cancelled", kind.title()),
    }
}

fn format_job_success(kind: JobKind, report: &OpReport) -> String {
    let skipped = if report.skipped > 0 {
        tr!(", skipped {}", report.skipped)
    } else {
        String::new()
    };
    match kind {
        JobKind::Copy => tr!(
            "Copied {} file(s), {} bytes{}",
            report.copied_files,
            format_size(report.copied_bytes),
            skipped
        ),
        JobKind::Move => {
            let moved = if report.moved == 0 && report.skipped == 0 {
                1
            } else {
                report.moved
            };
            tr!("Moved {} item(s){}", moved, skipped)
        }
        JobKind::Delete => tr!("Permanently deleted {} item(s)", report.removed),
        JobKind::Recycle => tr!("Moved {} item(s) to the Recycle Bin", report.removed),
        JobKind::Extract => tr!(
            "Extracted {} file(s), {} bytes{}",
            report.copied_files,
            format_size(report.copied_bytes),
            skipped
        ),
        JobKind::Compress => tr!(
            "Created ZIP with {} file(s), {} bytes{}",
            report.copied_files,
            format_size(report.copied_bytes),
            skipped
        ),
        JobKind::Download => tr!(
            "Downloaded {} file(s), {} bytes{}",
            report.copied_files,
            format_size(report.copied_bytes),
            skipped
        ),
        JobKind::Upload => tr!(
            "Uploaded {} file(s), {} bytes{}",
            report.copied_files,
            format_size(report.copied_bytes),
            skipped
        ),
        JobKind::Sync => tr!(
            "Synchronized: {} copied, {} deleted{}",
            report.copied_files,
            report.removed,
            skipped
        ),
        JobKind::CompareLists
        | JobKind::CreateChecksum
        | JobKind::VerifyChecksum
        | JobKind::Split
        | JobKind::Combine => String::new(),
    }
}

fn render_modal(
    ctx: &egui::Context,
    modal: &mut Modal,
    icons: &mut IconSet,
    default_conflict: DefaultConflictPolicy,
) -> Outcome {
    if ctx.input(|i| i.key_pressed(Key::Escape)) {
        match modal {
            Modal::Finder(dialog) => {
                if let Some(running) = &dialog.running {
                    running.cancel.store(true, Ordering::Relaxed);
                }
            }
            Modal::Sync(dialog) => {
                if let Some(running) = &dialog.running {
                    running.cancel.store(true, Ordering::Relaxed);
                }
            }
            // 等待按鍵時 Esc 只取消這次輸入（由快速鍵分頁處理）。
            Modal::Settings(dialog) if dialog.capturing.is_some() => {
                return render_settings_dialog(ctx, dialog, icons);
            }
            // Esc 視同 Cancel：還原開啟對話框前的設定。
            Modal::Settings(dialog) => restore_original_settings(ctx, dialog, icons),
            _ => {}
        }
        return Outcome::Close;
    }
    match modal {
        Modal::Transfer(dialog) => render_transfer_dialog(ctx, dialog, default_conflict),
        Modal::Move(dialog) => render_move_dialog(ctx, dialog),
        Modal::Mkdir(dialog) => render_mkdir_dialog(ctx, dialog),
        Modal::NewFile(dialog) => render_new_file_dialog(ctx, dialog),
        Modal::Delete(dialog) => render_delete_dialog(ctx, dialog),
        Modal::SelectMask(dialog) => render_select_mask_dialog(ctx, dialog),
        Modal::QuickFilter(dialog) => render_quick_filter_dialog(ctx, dialog),
        Modal::Drives(dialog) => render_drives_dialog(ctx, dialog),
        Modal::Message(dialog) => render_message_dialog(ctx, dialog),
        Modal::MultiRename(dialog) => render_multi_rename_dialog(ctx, dialog),
        Modal::CommandHistory(dialog) => render_command_history_dialog(ctx, dialog),
        Modal::Hotlist(dialog) => render_hotlist_dialog(ctx, dialog),
        Modal::Extract(dialog) => render_extract_dialog(ctx, dialog),
        Modal::ArchivePassword(dialog) => render_archive_password_dialog(ctx, dialog),
        Modal::Pack(dialog) => render_pack_dialog(ctx, dialog),
        Modal::CreateChecksum(dialog) => render_create_checksum_dialog(ctx, dialog),
        Modal::VerifyChecksum(dialog) => render_verify_checksum_dialog(ctx, dialog),
        Modal::Split(dialog) => render_split_dialog(ctx, dialog),
        Modal::Combine(dialog) => render_combine_dialog(ctx, dialog),
        Modal::Finder(dialog) => render_finder_dialog(ctx, dialog),
        Modal::Compare(dialog) => render_compare_dialog(ctx, dialog),
        Modal::Sync(dialog) => render_sync_dialog(ctx, dialog),
        Modal::Settings(dialog) => render_settings_dialog(ctx, dialog, icons),
        Modal::RemoteManager(dialog) => render_remote_manager_dialog(ctx, dialog),
        Modal::RemoteTransfer(dialog) => render_remote_transfer_dialog(ctx, dialog),
        Modal::RemoteRename(dialog) => render_remote_rename_dialog(ctx, dialog),
    }
}

/// 僅於無任何修飾鍵時偵測 `F2`（避免 Shift+F2 / Ctrl+F2 / Alt+F2 誤觸發加入佇列）。
fn is_plain_f2_pressed(ctx: &egui::Context) -> bool {
    ctx.input(|i| i.key_pressed(Key::F2) && i.modifiers.is_none())
}

fn render_transfer_dialog(
    ctx: &egui::Context,
    dialog: &mut TransferDialog,
    default_conflict: DefaultConflictPolicy,
) -> Outcome {
    let mut outcome = Outcome::Keep;
    let title = dialog.kind.title();
    let same_dir_rename = dialog.rename_to.is_some();
    let window_title = if dialog.kind == TransferKind::Move && dialog.cut_after_success {
        tr!("Move (cut from clipboard)")
    } else if same_dir_rename {
        tr!("Copy (same folder)")
    } else {
        title
    };
    egui::Window::new(window_title)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(500.0)
        .show(ctx, |ui| {
            if same_dir_rename {
                ui.label(tr!("Copy 1 item in the same folder with a new name:"));
            } else {
                ui.label(tr!("{} {} item(s) to folder:", title, dialog.sources.len()));
            }
            for source in dialog.sources.iter().take(4) {
                let name = source
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| display_path(source));
                ui.label(format!("  - {name}"));
            }
            if dialog.sources.len() > 4 {
                ui.label(tr!("  ... and {} more", dialog.sources.len() - 4));
            }
            ui.add_space(6.0);
            let dest_before = dialog.dest_dir.clone();
            let rename_before = dialog.rename_to.clone();
            if dialog.rename_to.is_some() {
                // 同目錄複製改名模式：顯示可編輯的新檔名與固定所在資料夾。
                if let Some(name) = dialog.rename_to.as_mut() {
                    ui.horizontal(|ui| {
                        ui.label(tr!("New name:"));
                        skin::field(
                            ui,
                            egui::TextEdit::singleline(name)
                                .desired_width(360.0)
                                .font(TextStyle::Monospace),
                        );
                    });
                }
                ui.label(
                    RichText::new(tr!("Folder: {}", display_path(&dialog.base_dir)))
                        .small()
                        .color(text_gray()),
                );
            } else {
                ui.horizontal(|ui| {
                    ui.label(tr!("Target folder:"));
                    skin::field(
                        ui,
                        egui::TextEdit::singleline(&mut dialog.dest_dir)
                            .desired_width(360.0)
                            .font(TextStyle::Monospace),
                    );
                });
            }
            if dialog.dest_dir != dest_before || dialog.rename_to != rename_before {
                dialog.conflicts = None;
                dialog.error = None;
            }

            if let Some(err) = &dialog.error {
                ui.colored_label(error_red(), err);
            }

            if let Some(conflicts) = dialog.conflicts.clone() {
                if dialog.overwrite_flags.len() != conflicts.len() {
                    dialog.overwrite_flags = vec![true; conflicts.len()];
                }
                ui.add_space(4.0);
                ui.colored_label(
                    error_red(),
                    tr!(
                        "{} destination item(s) already exist - check items to overwrite:",
                        conflicts.len()
                    ),
                );
                egui::ScrollArea::vertical()
                    .max_height(160.0)
                    .show(ui, |ui| {
                        for (idx, conflict) in conflicts.iter().enumerate() {
                            if let Some(flag) = dialog.overwrite_flags.get_mut(idx) {
                                skin::checkbox(ui, flag, display_path(conflict));
                            }
                        }
                    });
                ui.add_space(4.0);
                skin::checkbox(
                    ui,
                    &mut dialog.queue_in_background,
                    tr!("Add to background queue (F2)"),
                );
                if is_plain_f2_pressed(ctx) {
                    dialog.queue_in_background = !dialog.queue_in_background;
                }
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    if skin::button_tone(ui, tr!("Apply choices"), Tone::Blue).clicked() {
                        match validate_transfer_target(dialog) {
                            Err(err) => dialog.error = Some(err),
                            Ok((dest, rename_to)) => {
                                let policy = policy_from_flags(&conflicts, &dialog.overwrite_flags);
                                outcome = Outcome::Transfer {
                                    kind: dialog.kind,
                                    panel: dialog.panel,
                                    sources: dialog.sources.clone(),
                                    dest_dir: dest,
                                    policy,
                                    cut_after_success: dialog.cut_after_success,
                                    rename_to,
                                    enqueue: dialog.queue_in_background,
                                };
                            }
                        }
                    }
                    if skin::button(ui, tr!("Overwrite all")).clicked() {
                        match validate_transfer_target(dialog) {
                            Err(err) => dialog.error = Some(err),
                            Ok((dest, rename_to)) => {
                                outcome = Outcome::Transfer {
                                    kind: dialog.kind,
                                    panel: dialog.panel,
                                    sources: dialog.sources.clone(),
                                    dest_dir: dest,
                                    policy: ConflictPolicy::Overwrite,
                                    cut_after_success: dialog.cut_after_success,
                                    rename_to,
                                    enqueue: dialog.queue_in_background,
                                };
                            }
                        }
                    }
                    if skin::button(ui, tr!("Skip all")).clicked() {
                        match validate_transfer_target(dialog) {
                            Err(err) => dialog.error = Some(err),
                            Ok((dest, rename_to)) => {
                                outcome = Outcome::Transfer {
                                    kind: dialog.kind,
                                    panel: dialog.panel,
                                    sources: dialog.sources.clone(),
                                    dest_dir: dest,
                                    policy: ConflictPolicy::Skip,
                                    cut_after_success: dialog.cut_after_success,
                                    rename_to,
                                    enqueue: dialog.queue_in_background,
                                };
                            }
                        }
                    }
                    if skin::button(ui, tr!("Cancel")).clicked() {
                        outcome = Outcome::Close;
                    }
                });
            } else {
                ui.add_space(6.0);
                let queue_hotkey = is_plain_f2_pressed(ctx);
                ui.horizontal(|ui| {
                    let fg_clicked = skin::button_tone(ui, title, Tone::Blue).clicked();
                    let queue_clicked =
                        skin::button(ui, tr!("Queue (F2)")).clicked() || queue_hotkey;
                    if fg_clicked || queue_clicked {
                        let enqueue = queue_clicked && !fg_clicked;
                        match validate_transfer_target(dialog) {
                            Err(err) => {
                                dialog.error = Some(err);
                                dialog.conflicts = None;
                            }
                            Ok((dest_path, rename_to)) => {
                                // 改名模式只有單一來源；衝突清單以改名後的目的路徑為準。
                                let conflicts =
                                    match (rename_to.as_deref(), dialog.sources.as_slice()) {
                                        (Some(name), [src]) => {
                                            ops::collect_conflicts_to(src, &dest_path.join(name))
                                        }
                                        _ => ops::collect_conflicts(&dialog.sources, &dest_path),
                                    };
                                if conflicts.is_empty()
                                    || default_conflict != DefaultConflictPolicy::Ask
                                {
                                    let policy = match default_conflict {
                                        DefaultConflictPolicy::Skip => ConflictPolicy::Skip,
                                        DefaultConflictPolicy::Ask
                                        | DefaultConflictPolicy::Overwrite => {
                                            ConflictPolicy::Overwrite
                                        }
                                    };
                                    outcome = Outcome::Transfer {
                                        kind: dialog.kind,
                                        panel: dialog.panel,
                                        sources: dialog.sources.clone(),
                                        dest_dir: dest_path,
                                        policy,
                                        cut_after_success: dialog.cut_after_success,
                                        rename_to,
                                        enqueue,
                                    };
                                } else {
                                    dialog.overwrite_flags = vec![true; conflicts.len()];
                                    dialog.conflicts = Some(conflicts);
                                    dialog.queue_in_background = enqueue;
                                    dialog.error = None;
                                }
                            }
                        }
                    }
                    if skin::button(ui, tr!("Cancel")).clicked() {
                        outcome = Outcome::Close;
                    }
                });
            }
            ui.add_space(2.0);
            ui.label(
                RichText::new(if same_dir_rename {
                    tr!("The new name is created in the folder of the source item.")
                } else {
                    tr!("Destination may be an absolute path or relative to the source folder.")
                })
                .small()
                .color(text_gray()),
            );
        });
    outcome
}

/// 驗證對話框目前的輸入，回傳「實際目標資料夾」與「可選的新檔名」。
/// 新檔名只在同目錄複製改名模式（`rename_to` 為 Some）時出現；
/// 一般模式驗證目標資料夾並沿用來源檔名。
fn validate_transfer_target(dialog: &TransferDialog) -> Result<(PathBuf, Option<String>), String> {
    if let Some(name) = &dialog.rename_to {
        let trimmed = name.trim();
        let Some(source) = dialog.sources.first() else {
            return Err(tr!("No file or folder selected to copy.").to_string());
        };
        if dialog.sources.len() != 1 {
            return Err(tr!("Copy with rename only works with one item at a time.").to_string());
        }
        ops::validate_item_name(trimmed)?;
        let dest = dialog.base_dir.join(trimmed);
        ops::validate_copy_to(source, &dest).map_err(|e| e.to_string())?;
        return Ok((dialog.base_dir.clone(), Some(trimmed.to_string())));
    }
    let dest = resolve_typed_path(&dialog.base_dir, &dialog.dest_dir);
    let validated = match dialog.kind {
        TransferKind::Copy => ops::validate_copy(&dialog.sources, &dest),
        TransferKind::Move => ops::validate_move_to_dir(&dialog.sources, &dest),
    };
    validated.map_err(|e| e.to_string())?;
    Ok((dest, None))
}

fn policy_from_flags(conflicts: &[PathBuf], flags: &[bool]) -> ConflictPolicy {
    let overwrite_count = flags.iter().filter(|flag| **flag).count();
    if overwrite_count == 0 {
        ConflictPolicy::Skip
    } else if overwrite_count >= conflicts.len() {
        ConflictPolicy::Overwrite
    } else {
        let skip: HashSet<String> = conflicts
            .iter()
            .zip(flags.iter())
            .filter(|(_, flag)| !**flag)
            .map(|(path, _)| path_key(path))
            .collect();
        ConflictPolicy::OverwriteExcept(skip)
    }
}

fn render_move_dialog(ctx: &egui::Context, dialog: &mut MoveDialog) -> Outcome {
    let mut outcome = Outcome::Keep;
    let title = if dialog.rename_in_place {
        tr!("Rename")
    } else {
        tr!("Move / Rename")
    };
    egui::Window::new(title)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(480.0)
        .show(ctx, |ui| {
            ui.label(tr!("Source: {}", display_path(&dialog.source)));
            ui.add_space(4.0);
            ui.label(tr!("Target path:"));
            let target_before = dialog.target.clone();
            skin::field(
                ui,
                egui::TextEdit::singleline(&mut dialog.target)
                    .desired_width(440.0)
                    .font(TextStyle::Monospace),
            );
            if dialog.target != target_before {
                dialog.confirm_overwrite = None;
                dialog.error = None;
            }
            if let Some(err) = &dialog.error {
                ui.colored_label(error_red(), err);
            }
            ui.add_space(6.0);
            if let Some(existing) = dialog.confirm_overwrite.clone() {
                // 目標是既有檔案：和 Total Commander 一樣詢問是否覆寫（維持單列避免視窗高度跳動）。
                // Overwrite 明確走前景，Queue (F2) 明確走背景佇列，避免隱藏狀態混淆。
                let queue_hotkey = !dialog.rename_in_place && is_plain_f2_pressed(ctx);
                ui.horizontal(|ui| {
                    if skin::button_tone(ui, tr!("Overwrite"), Tone::Red).clicked() {
                        outcome = Outcome::Move {
                            panel: dialog.panel,
                            source: dialog.source.clone(),
                            target: existing.clone(),
                            base_dir: dialog.base_dir.clone(),
                            overwrite: true,
                            enqueue: false,
                        };
                    }
                    if !dialog.rename_in_place
                        && (skin::button(ui, tr!("Queue (F2)")).clicked() || queue_hotkey)
                    {
                        outcome = Outcome::Move {
                            panel: dialog.panel,
                            source: dialog.source.clone(),
                            target: existing.clone(),
                            base_dir: dialog.base_dir.clone(),
                            overwrite: true,
                            enqueue: true,
                        };
                    }
                    if skin::button(ui, tr!("Cancel")).clicked() {
                        outcome = Outcome::Close;
                    }
                });
                return;
            }
            let queue_hotkey = !dialog.rename_in_place && is_plain_f2_pressed(ctx);
            ui.horizontal(|ui| {
                let fg_clicked = skin::button_tone(ui, title, Tone::Blue).clicked();
                let queue_clicked = !dialog.rename_in_place
                    && (skin::button(ui, tr!("Queue (F2)")).clicked() || queue_hotkey);
                if fg_clicked || queue_clicked {
                    let enqueue = queue_clicked && !fg_clicked;
                    let target = resolve_typed_path(&dialog.base_dir, &dialog.target);
                    let target_meta = std::fs::symlink_metadata(&target).ok();
                    let source_is_dir =
                        std::fs::symlink_metadata(&dialog.source).is_ok_and(|m| m.is_dir());
                    if dialog.target.trim().is_empty() {
                        dialog.error = Some(tr!("Enter a target path.").to_string());
                    } else if same_path(&dialog.source, &target) {
                        dialog.error =
                            Some(tr!("The new name is identical to the current name.").to_string());
                    } else if let Some(meta) = target_meta {
                        if meta.is_dir() {
                            // 同名資料夾 → 合併到其所在資料夾；其他既有資料夾 → 搬進該資料夾。
                            let same_name = source_is_dir
                                && same_path(
                                    Path::new(&dialog.source.file_name().unwrap_or_default()),
                                    Path::new(&target.file_name().unwrap_or_default()),
                                );
                            let dest_dir = if same_name {
                                target
                                    .parent()
                                    .map(Path::to_path_buf)
                                    .unwrap_or(target.clone())
                            } else {
                                target.clone()
                            };
                            outcome = Outcome::MoveIntoFolder {
                                panel: dialog.panel,
                                source: dialog.source.clone(),
                                base_dir: dialog.base_dir.clone(),
                                dest_dir,
                                enqueue,
                            };
                        } else {
                            dialog.error =
                                Some(tr!("The target already exists. Overwrite it?").to_string());
                            dialog.confirm_overwrite = Some(target);
                        }
                    } else if !target.parent().map(|p| p.is_dir()).unwrap_or(false) {
                        dialog.error = Some(tr!("The target folder does not exist.").to_string());
                    } else {
                        outcome = Outcome::Move {
                            panel: dialog.panel,
                            source: dialog.source.clone(),
                            target: PathBuf::from(dialog.target.clone()),
                            base_dir: dialog.base_dir.clone(),
                            overwrite: false,
                            enqueue,
                        };
                    }
                }
                if skin::button(ui, tr!("Cancel")).clicked() {
                    outcome = Outcome::Close;
                }
            });
        });
    outcome
}

fn render_mkdir_dialog(ctx: &egui::Context, dialog: &mut MkdirDialog) -> Outcome {
    let mut outcome = Outcome::Keep;
    egui::Window::new(tr!("New Folder"))
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(420.0)
        .show(ctx, |ui| {
            ui.label(tr!("Create folder in: {}", display_path(&dialog.parent)));
            ui.add_space(4.0);
            skin::field(
                ui,
                egui::TextEdit::singleline(&mut dialog.name)
                    .desired_width(380.0)
                    .font(TextStyle::Monospace),
            );
            if let Some(err) = &dialog.error {
                ui.colored_label(error_red(), err);
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if skin::button_tone(ui, tr!("Create"), Tone::Blue).clicked() {
                    if let Some(rem) = dialog.remote.clone() {
                        match validate_remote_segment(&dialog.name) {
                            Err(err) => dialog.error = Some(err.to_string()),
                            Ok(valid) => {
                                outcome = Outcome::CreateDir {
                                    panel: dialog.panel,
                                    parent: dialog.parent.clone(),
                                    name: valid.to_string(),
                                    remote: Some(rem),
                                };
                            }
                        }
                    } else {
                        match ops::validate_item_name(&dialog.name) {
                            Err(err) => dialog.error = Some(err),
                            Ok(()) => {
                                let path = dialog.parent.join(dialog.name.trim());
                                if path.exists() {
                                    dialog.error = Some(
                                        tr!("An item with this name already exists.").to_string(),
                                    );
                                } else {
                                    outcome = Outcome::CreateDir {
                                        panel: dialog.panel,
                                        parent: dialog.parent.clone(),
                                        name: dialog.name.trim().to_string(),
                                        remote: None,
                                    };
                                }
                            }
                        }
                    }
                }
                if skin::button(ui, tr!("Cancel")).clicked() {
                    outcome = Outcome::Close;
                }
            });
        });
    outcome
}

fn render_new_file_dialog(ctx: &egui::Context, dialog: &mut NewFileDialog) -> Outcome {
    let mut outcome = Outcome::Keep;
    egui::Window::new(tr!("New Text File"))
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(420.0)
        .show(ctx, |ui| {
            ui.label(tr!("Create file in: {}", display_path(&dialog.parent)));
            ui.add_space(4.0);
            skin::field(
                ui,
                egui::TextEdit::singleline(&mut dialog.name)
                    .desired_width(380.0)
                    .font(TextStyle::Monospace),
            );
            if let Some(err) = &dialog.error {
                ui.colored_label(error_red(), err);
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if skin::button_tone(ui, tr!("Create and edit"), Tone::Blue).clicked() {
                    match ops::validate_item_name(&dialog.name) {
                        Err(err) => dialog.error = Some(err),
                        Ok(()) => {
                            let path = dialog.parent.join(dialog.name.trim());
                            if path.exists() {
                                dialog.error =
                                    Some(tr!("An item with this name already exists.").to_string());
                            } else {
                                outcome = Outcome::CreateFile {
                                    panel: dialog.panel,
                                    parent: dialog.parent.clone(),
                                    name: dialog.name.trim().to_string(),
                                };
                            }
                        }
                    }
                }
                if skin::button(ui, tr!("Cancel")).clicked() {
                    outcome = Outcome::Close;
                }
            });
        });
    outcome
}

fn render_delete_dialog(ctx: &egui::Context, dialog: &mut DeleteDialog) -> Outcome {
    let mut outcome = Outcome::Keep;
    let title = if dialog.permanent {
        tr!("Delete permanently")
    } else {
        tr!("Delete")
    };
    egui::Window::new(title)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(420.0)
        .show(ctx, |ui| {
            ui.label(tr!(
                "{} item(s) selected for deletion:",
                dialog.targets.len()
            ));
            for target in dialog.targets.iter().take(5) {
                let name = target
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| display_path(target));
                ui.label(format!("  - {name}"));
            }
            if dialog.targets.len() > 5 {
                ui.label(tr!("  ... and {} more", dialog.targets.len() - 5));
            }
            ui.add_space(4.0);
            if dialog.permanent {
                ui.colored_label(error_red(), tr!("These items will be permanently deleted."));
            } else {
                ui.label(tr!("These items will be moved to the Recycle Bin."));
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let button_text = if dialog.permanent {
                    tr!("Delete permanently")
                } else {
                    tr!("Delete")
                };
                if skin::button_tone(ui, button_text, Tone::Red).clicked() {
                    outcome = Outcome::Delete {
                        targets: dialog.targets.clone(),
                        permanent: dialog.permanent,
                        remote: dialog.remote.clone(),
                    };
                }
                if skin::button(ui, tr!("Cancel")).clicked() {
                    outcome = Outcome::Close;
                }
            });
        });
    outcome
}

/// 繪製遠端連線管理員（FTP / FTPS / SFTP）擬物化對話框。
fn render_remote_manager_dialog(ctx: &egui::Context, dialog: &mut RemoteManagerDialog) -> Outcome {
    let mut outcome = Outcome::Keep;
    egui::Window::new(tr!("Remote Connections (FTP / SFTP)"))
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(660.0)
        .show(ctx, |ui| {
            skin::dialog_header_strip(ui, tr!("Remote Connections"));
            ui.label(
                RichText::new(tr!(
                    "Connect to SFTP, FTPS, or FTP servers. Passwords are kept in memory only."
                ))
                .small()
                .color(text_gray()),
            );
            ui.add_space(6.0);
            ui.horizontal_top(|ui| {
                // 左側：已儲存連線清單與新增／刪除控制。
                ui.vertical(|ui| {
                    ui.set_width(190.0);
                    ui.label(RichText::new(tr!("Saved connections")).strong());
                    ui.add_space(4.0);
                    egui::ScrollArea::vertical()
                        .id_salt("remote_profiles_list")
                        .max_height(190.0)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            if dialog.profiles.is_empty() {
                                ui.label(
                                    RichText::new(tr!("No saved connections yet."))
                                        .small()
                                        .color(text_gray()),
                                );
                            }
                            for idx in 0..dialog.profiles.len() {
                                let p = &dialog.profiles[idx];
                                let selected = dialog.selected == Some(idx);
                                let label =
                                    format!("[{}] {}", p.protocol.label(), p.display_name());
                                if skin::selectable_row(ui, selected, &label).clicked()
                                    && !dialog.busy()
                                {
                                    dialog.selected = Some(idx);
                                    dialog.draft = dialog.profiles[idx].clone();
                                    dialog.port_input = dialog.draft.port.to_string();
                                    dialog.password.clear();
                                    dialog.error = None;
                                }
                            }
                        });
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if skin::enabled_button(ui, !dialog.busy(), tr!("New"), Tone::Silver)
                            .clicked()
                        {
                            dialog.selected = None;
                            dialog.draft = RemoteProfile::default();
                            dialog.port_input = dialog.draft.port.to_string();
                            dialog.password.clear();
                            dialog.error = None;
                        }
                        let can_delete = !dialog.busy() && dialog.selected.is_some();
                        if skin::enabled_button(ui, can_delete, tr!("Delete"), Tone::Red).clicked()
                            && let Some(idx) = dialog.selected
                        {
                            dialog.profiles.remove(idx);
                            if dialog.profiles.is_empty() {
                                dialog.selected = None;
                                dialog.draft = RemoteProfile::default();
                            } else {
                                let next = idx.min(dialog.profiles.len() - 1);
                                dialog.selected = Some(next);
                                dialog.draft = dialog.profiles[next].clone();
                            }
                            dialog.port_input = dialog.draft.port.to_string();
                            dialog.password.clear();
                            dialog.error = None;
                            dialog.needs_save = true;
                        }
                    });
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        let position = dialog.selected.filter(|_| !dialog.busy());
                        let up = position.and_then(|idx| idx.checked_sub(1));
                        let down = position
                            .map(|idx| idx + 1)
                            .filter(|next| *next < dialog.profiles.len());
                        for (label, target) in [(tr!("Move Up"), up), (tr!("Move Down"), down)] {
                            if skin::enabled_button(ui, target.is_some(), label, Tone::Silver)
                                .clicked()
                                && let (Some(from), Some(to)) = (position, target)
                            {
                                dialog.profiles.swap(from, to);
                                dialog.selected = Some(to);
                                dialog.needs_save = true;
                            }
                        }
                    });
                });

                ui.add_space(10.0);

                // 右側：單一連線編輯表單。
                ui.vertical(|ui| {
                    ui.set_min_width(430.0);
                    ui.add_enabled_ui(!dialog.busy(), |ui| {
                        egui::Grid::new("remote_profile_grid")
                            .num_columns(2)
                            .spacing([8.0, 6.0])
                            .show(ui, |ui| {
                                ui.label(tr!("Name:"));
                                skin::field(
                                    ui,
                                    egui::TextEdit::singleline(&mut dialog.draft.name)
                                        .desired_width(310.0)
                                        .hint_text(tr!("Optional display name")),
                                );
                                ui.end_row();

                                ui.label(tr!("Protocol:"));
                                let prev_proto = dialog.draft.protocol;
                                egui::ComboBox::from_id_salt("remote_protocol_combo")
                                    .selected_text(dialog.draft.protocol.label())
                                    .width(120.0)
                                    .show_ui(ui, |ui| {
                                        for proto in RemoteProtocol::ALL {
                                            ui.selectable_value(
                                                &mut dialog.draft.protocol,
                                                proto,
                                                proto.label(),
                                            );
                                        }
                                    });
                                if dialog.draft.protocol != prev_proto
                                    && dialog.port_input.trim()
                                        == prev_proto.default_port().to_string()
                                {
                                    dialog.draft.port = dialog.draft.protocol.default_port();
                                    dialog.port_input = dialog.draft.port.to_string();
                                }
                                ui.end_row();

                                ui.label(tr!("Host:"));
                                ui.horizontal(|ui| {
                                    skin::field(
                                        ui,
                                        egui::TextEdit::singleline(&mut dialog.draft.host)
                                            .desired_width(215.0)
                                            .font(TextStyle::Monospace)
                                            .hint_text("example.com"),
                                    );
                                    ui.label(tr!("Port:"));
                                    skin::field(
                                        ui,
                                        egui::TextEdit::singleline(&mut dialog.port_input)
                                            .desired_width(56.0)
                                            .font(TextStyle::Monospace),
                                    );
                                });
                                ui.end_row();

                                ui.label(tr!("Username:"));
                                skin::field(
                                    ui,
                                    egui::TextEdit::singleline(&mut dialog.draft.username)
                                        .desired_width(310.0)
                                        .font(TextStyle::Monospace),
                                );
                                ui.end_row();

                                let pw_label = if dialog.draft.protocol == RemoteProtocol::Sftp
                                    && !dialog.draft.key_path.trim().is_empty()
                                {
                                    tr!("Key passphrase:")
                                } else {
                                    tr!("Password:")
                                };
                                ui.label(pw_label);
                                skin::field(
                                    ui,
                                    egui::TextEdit::singleline(&mut dialog.password)
                                        .password(true)
                                        .desired_width(310.0)
                                        .hint_text(tr!("Not saved to disk")),
                                );
                                ui.end_row();

                                ui.label(tr!("Remote folder:"));
                                skin::field(
                                    ui,
                                    egui::TextEdit::singleline(&mut dialog.draft.remote_dir)
                                        .desired_width(310.0)
                                        .font(TextStyle::Monospace)
                                        .hint_text("/"),
                                );
                                ui.end_row();

                                if dialog.draft.protocol == RemoteProtocol::Sftp {
                                    ui.label(tr!("Private key:"));
                                    skin::field(
                                        ui,
                                        egui::TextEdit::singleline(&mut dialog.draft.key_path)
                                            .desired_width(310.0)
                                            .font(TextStyle::Monospace)
                                            .hint_text(tr!("Optional SSH key path")),
                                    );
                                    ui.end_row();
                                }

                                if dialog.draft.protocol == RemoteProtocol::Ftps {
                                    ui.label("");
                                    skin::checkbox(
                                        ui,
                                        &mut dialog.draft.accept_invalid_certs,
                                        tr!("Accept self-signed TLS certificate"),
                                    );
                                    ui.end_row();
                                }
                            });
                    });
                });
            });

            if dialog.connecting {
                ui.add_space(4.0);
                ui.colored_label(accent_blue(), tr!("Connecting..."));
            }
            if let Some(err) = &dialog.error {
                ui.add_space(4.0);
                ui.colored_label(error_red(), err);
            }

            ui.add_space(8.0);
            if dialog.host_key.is_some() {
                outcome = render_host_key_prompt(ui, dialog);
                return;
            }
            ui.horizontal(|ui| {
                let save_clicked =
                    skin::enabled_button(ui, !dialog.busy(), tr!("Save"), Tone::Silver).clicked();
                let connect_clicked =
                    skin::enabled_button(ui, !dialog.busy(), tr!("Connect"), Tone::Blue).clicked()
                        || (!dialog.busy()
                            && ctx.input(|i| i.key_pressed(Key::Enter) && i.modifiers.is_none()));
                let close_clicked =
                    skin::enabled_button(ui, !dialog.busy(), tr!("Close"), Tone::Silver).clicked();

                let parse_port = |text: &str| -> Result<u16, String> {
                    text.trim()
                        .parse::<u16>()
                        .ok()
                        .filter(|p| *p > 0)
                        .ok_or_else(|| tr!("Port must be between 1 and 65535.").to_string())
                };
                if save_clicked {
                    match parse_port(&dialog.port_input).and_then(|p| {
                        dialog.draft.port = p;
                        dialog.draft.validate().map_err(|e| e.to_string())
                    }) {
                        Err(err) => dialog.error = Some(err),
                        Ok(()) => {
                            let mut saved = dialog.draft.clone();
                            saved.host = saved.host.trim().to_string();
                            if saved.name.trim().is_empty() {
                                saved.name = saved.host.clone();
                            }
                            if let Some(idx) = dialog.selected {
                                dialog.profiles[idx] = saved.clone();
                            } else {
                                dialog.profiles.push(saved.clone());
                                dialog.selected = Some(dialog.profiles.len() - 1);
                            }
                            dialog.draft = saved;
                            dialog.error = None;
                            dialog.needs_save = true;
                        }
                    }
                } else if connect_clicked {
                    match parse_port(&dialog.port_input).and_then(|p| {
                        dialog.draft.port = p;
                        dialog.draft.validate().map_err(|e| e.to_string())
                    }) {
                        Err(err) => dialog.error = Some(err),
                        Ok(()) => {
                            let spec = RemoteConnectionSpec {
                                profile: dialog.draft.clone(),
                                credentials: RemoteCredentials {
                                    password: dialog.password.clone(),
                                },
                            };
                            outcome = Outcome::RemoteConnect {
                                panel: dialog.panel,
                                spec,
                            };
                        }
                    }
                } else if close_clicked {
                    outcome = Outcome::Close;
                }
            });
        });
    outcome
}

/// 繪製遠端下載／上傳確認對話框（支援前景傳輸與 `Queue (F2)` 背景佇列）。
fn render_remote_transfer_dialog(
    ctx: &egui::Context,
    dialog: &mut RemoteTransferDialog,
) -> Outcome {
    let mut outcome = Outcome::Keep;
    let is_download = matches!(dialog.direction, RemoteTransferDirection::Download { .. });
    let title = if is_download {
        tr!("Download from remote")
    } else {
        tr!("Upload to remote")
    };
    egui::Window::new(title)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(500.0)
        .show(ctx, |ui| {
            match &dialog.direction {
                RemoteTransferDirection::Download { items, .. } => {
                    ui.label(tr!("Download {} item(s) to local folder:", items.len()));
                    for item in items.iter().take(4) {
                        ui.label(format!("  - {}", item.name));
                    }
                    if items.len() > 4 {
                        ui.label(tr!("  ... and {} more", items.len() - 4));
                    }
                }
                RemoteTransferDirection::Upload {
                    sources, endpoint, ..
                } => {
                    ui.label(tr!("Upload {} item(s) to {}:", sources.len(), endpoint));
                    for src in sources.iter().take(4) {
                        let name = src
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| display_path(src));
                        ui.label(format!("  - {}", name));
                    }
                    if sources.len() > 4 {
                        ui.label(tr!("  ... and {} more", sources.len() - 4));
                    }
                }
            }
            ui.add_space(6.0);
            skin::field(
                ui,
                egui::TextEdit::singleline(&mut dialog.target_input)
                    .desired_width(460.0)
                    .font(TextStyle::Monospace),
            );
            ui.add_space(4.0);
            skin::checkbox(
                ui,
                &mut dialog.overwrite_existing,
                if is_download {
                    tr!("Overwrite existing local files")
                } else {
                    tr!("Overwrite existing remote files")
                },
            );
            if let Some(err) = &dialog.error {
                ui.add_space(4.0);
                ui.colored_label(error_red(), err);
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let primary_label = if is_download {
                    tr!("Download")
                } else {
                    tr!("Upload")
                };
                let go_fg = skin::button_tone(ui, primary_label, Tone::Blue).clicked()
                    || ctx.input(|i| i.key_pressed(Key::Enter) && i.modifiers.is_none());
                let go_bg =
                    skin::button(ui, tr!("Queue (F2)")).clicked() || is_plain_f2_pressed(ctx);
                if go_fg || go_bg {
                    let enqueue = go_bg;
                    match &dialog.direction {
                        RemoteTransferDirection::Download {
                            spec,
                            items,
                            base_local_dir,
                        } => {
                            let dest_dir =
                                resolve_typed_path(base_local_dir, dialog.target_input.trim());
                            if !dest_dir.is_dir() {
                                dialog.error =
                                    Some(tr!("Destination folder does not exist.").to_string());
                            } else {
                                let policy = if dialog.overwrite_existing {
                                    ConflictPolicy::Overwrite
                                } else {
                                    ConflictPolicy::Skip
                                };
                                outcome = Outcome::RemoteTransfer {
                                    panel: dialog.panel,
                                    spec: TransferSpec::RemoteDownload {
                                        spec: spec.clone(),
                                        items: items.clone(),
                                        dest_dir,
                                        policy,
                                    },
                                    enqueue,
                                };
                            }
                        }
                        RemoteTransferDirection::Upload { spec, sources, .. } => {
                            let remote_dir = normalize_remote_path(dialog.target_input.trim());
                            outcome = Outcome::RemoteTransfer {
                                panel: dialog.panel,
                                spec: TransferSpec::RemoteUpload {
                                    spec: spec.clone(),
                                    sources: sources.clone(),
                                    remote_dir,
                                    overwrite: dialog.overwrite_existing,
                                },
                                enqueue,
                            };
                        }
                    }
                }
                if skin::button(ui, tr!("Cancel")).clicked() {
                    outcome = Outcome::Close;
                }
            });
        });
    outcome
}

/// 繪製遠端單項改名對話框（Shift+F6）。
fn render_remote_rename_dialog(ctx: &egui::Context, dialog: &mut RemoteRenameDialog) -> Outcome {
    let mut outcome = Outcome::Keep;
    egui::Window::new(tr!("Rename on remote"))
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(420.0)
        .show(ctx, |ui| {
            ui.label(tr!("Rename '{}' to:", dialog.original_name));
            ui.add_space(4.0);
            skin::field(
                ui,
                egui::TextEdit::singleline(&mut dialog.new_name)
                    .desired_width(380.0)
                    .font(TextStyle::Monospace),
            );
            if let Some(err) = &dialog.error {
                ui.add_space(4.0);
                ui.colored_label(error_red(), err);
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let go = skin::button_tone(ui, tr!("Rename"), Tone::Blue).clicked()
                    || ctx.input(|i| i.key_pressed(Key::Enter) && i.modifiers.is_none());
                if go {
                    match validate_remote_segment(&dialog.new_name) {
                        Err(err) => dialog.error = Some(err.to_string()),
                        Ok(valid) if valid == dialog.original_name => {
                            outcome = Outcome::Close;
                        }
                        Ok(valid) => {
                            outcome = Outcome::RemoteRename {
                                panel: dialog.panel,
                                location: dialog.location.clone(),
                                old_name: dialog.original_name.clone(),
                                new_name: valid.to_string(),
                            };
                        }
                    }
                }
                if skin::button(ui, tr!("Cancel")).clicked() {
                    outcome = Outcome::Close;
                }
            });
        });
    outcome
}

/// 檢視器每行的高度（等寬 12pt 加上行距），供 `show_rows` 虛擬捲動使用。
fn viewer_row_height(ui: &egui::Ui) -> f32 {
    ui.fonts_mut(|f| f.row_height(&egui::FontId::monospace(12.0))) + ui.spacing().item_spacing.y
}

fn render_viewer_content_ui(
    ui: &mut egui::Ui,
    content: &ViewerContent,
    max_height: f32,
    opts: ViewerRenderOpts,
) {
    let font_size = opts.effective_font_size();
    match content {
        ViewerContent::Message(message) => {
            ui.label(message);
        }
        ViewerContent::Empty => {
            ui.label(tr!("The file is empty."));
        }
        ViewerContent::Text {
            text,
            encoding,
            truncated,
            bytes_read,
        } => {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(tr!("Encoding: {} | read {} bytes", encoding, bytes_read))
                        .small(),
                );
                if *truncated {
                    ui.colored_label(
                        error_red(),
                        RichText::new(tr!("(truncated preview)")).small(),
                    );
                }
            });
            ui.separator();
            if opts.word_wrap {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .max_height(max_height)
                    .show(ui, |ui| {
                        for line in text.lines() {
                            let expanded = opts.expand_tabs(line);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(expanded.as_ref()).monospace().size(font_size),
                                )
                                .wrap(),
                            );
                        }
                    });
            } else {
                // 只繪製可見的行，避免每幀排版整份大檔內容。
                let row_height = viewer_row_height(ui).max(font_size + 4.0);
                let total_rows = text.lines().count().max(1);
                egui::ScrollArea::both()
                    .auto_shrink([false, false])
                    .max_height(max_height)
                    .show_rows(ui, row_height, total_rows, |ui, rows| {
                        for line in text.lines().skip(rows.start).take(rows.len()) {
                            let expanded = opts.expand_tabs(line);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(expanded.as_ref()).monospace().size(font_size),
                                )
                                .extend(),
                            );
                        }
                    });
            }
        }
        ViewerContent::Hex {
            lines,
            truncated,
            file_size,
        } => {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(tr!("Binary / hex preview | file size: {} bytes", file_size))
                        .small(),
                );
                if *truncated {
                    ui.colored_label(
                        error_red(),
                        RichText::new(tr!("(truncated preview)")).small(),
                    );
                }
            });
            ui.separator();
            let row_height = viewer_row_height(ui).max(font_size + 4.0);
            egui::ScrollArea::both()
                .auto_shrink([false, false])
                .max_height(max_height)
                .show_rows(ui, row_height, lines.len(), |ui, rows| {
                    for line in &lines[rows] {
                        ui.add(egui::Label::new(
                            RichText::new(line).monospace().size(font_size),
                        ));
                    }
                });
        }
    }
}

fn render_select_mask_dialog(ctx: &egui::Context, dialog: &mut SelectMaskDialog) -> Outcome {
    let mut outcome = Outcome::Keep;
    egui::Window::new(tr!("Select by mask"))
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(400.0)
        .show(ctx, |ui| {
            ui.label(tr!("File mask (wildcards * and ?, separate with ;):"));
            skin::field(
                ui,
                egui::TextEdit::singleline(&mut dialog.mask)
                    .desired_width(360.0)
                    .font(TextStyle::Monospace),
            );
            ui.add_space(6.0);
            let tone = |primary: bool| if primary { Tone::Blue } else { Tone::Silver };
            let enter = ui.input(|i| i.key_pressed(Key::Enter));
            ui.horizontal(|ui| {
                let select_clicked =
                    skin::button_tone(ui, tr!("Select matching"), tone(dialog.select)).clicked();
                let deselect_clicked =
                    skin::button_tone(ui, tr!("Deselect matching"), tone(!dialog.select)).clicked();
                if select_clicked || deselect_clicked || enter {
                    outcome = Outcome::SelectMask {
                        panel: dialog.panel,
                        mask: dialog.mask.clone(),
                        select: if select_clicked || deselect_clicked {
                            select_clicked
                        } else {
                            dialog.select
                        },
                    };
                }
                if skin::button(ui, tr!("Cancel")).clicked() {
                    outcome = Outcome::Close;
                }
            });
        });
    outcome
}

fn render_quick_filter_dialog(ctx: &egui::Context, dialog: &mut QuickFilterDialog) -> Outcome {
    let mut outcome = Outcome::Keep;
    egui::Window::new(tr!("Quick Filter"))
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(400.0)
        .show(ctx, |ui| {
            ui.label(tr!(
                "Show only files matching this mask (empty = all files). Folders stay visible."
            ));
            skin::field(
                ui,
                egui::TextEdit::singleline(&mut dialog.mask)
                    .desired_width(360.0)
                    .font(TextStyle::Monospace),
            );
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if skin::button_tone(ui, tr!("Apply"), Tone::Blue).clicked() {
                    outcome = Outcome::QuickFilter {
                        panel: dialog.panel,
                        mask: Some(dialog.mask.trim().to_string()),
                    };
                }
                if skin::button(ui, tr!("Clear filter")).clicked() {
                    outcome = Outcome::QuickFilter {
                        panel: dialog.panel,
                        mask: None,
                    };
                }
                if skin::button(ui, tr!("Cancel")).clicked() {
                    outcome = Outcome::Close;
                }
            });
        });
    outcome
}

fn render_drives_dialog(ctx: &egui::Context, dialog: &mut DrivesDialog) -> Outcome {
    let mut outcome = Outcome::Keep;
    let title = if dialog.panel == LEFT {
        tr!("Drive - left panel")
    } else {
        tr!("Drive - right panel")
    };
    egui::Window::new(title)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(380.0)
        .show(ctx, |ui| {
            if dialog.drives.is_empty() {
                ui.label(tr!("No drives were found."));
            }
            for drive in &dialog.drives {
                let mut text = format!("{}  ({})", drive.root, drive.kind);
                if let Some(free) = drive.free_bytes {
                    text.push_str(&tr!("  - {} free", format_size_short(free)));
                }
                if ui
                    .add(egui::Button::new(RichText::new(text).monospace()).frame(false))
                    .clicked()
                {
                    outcome = Outcome::Navigate {
                        panel: dialog.panel,
                        path: PathBuf::from(&drive.root),
                    };
                }
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if skin::button(ui, tr!("Cancel")).clicked() {
                    outcome = Outcome::Close;
                }
            });
        });
    outcome
}

fn render_multi_rename_dialog(ctx: &egui::Context, dialog: &mut MultiRenameDialog) -> Outcome {
    let mut outcome = Outcome::Keep;
    if dialog.dirty {
        dialog.preview = build_rename_plan(&dialog.sources, &dialog.rules);
        dialog.dirty = false;
    }
    egui::Window::new(tr!("Multi-rename tool"))
        .collapsible(false)
        .resizable(true)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(650.0)
        .show(ctx, |ui| {
            ui.label(tr!("{} item(s) selected", dialog.sources.len()));
            let mut changed = false;
            egui::Grid::new("multi_rename_rules")
                .num_columns(2)
                .spacing([8.0, 4.0])
                .show(ui, |ui| {
                    ui.label(tr!("Name pattern"));
                    changed |= skin::field(
                        ui,
                        egui::TextEdit::singleline(&mut dialog.rules.pattern)
                            .desired_width(460.0)
                            .font(TextStyle::Monospace),
                    )
                    .changed();
                    ui.end_row();
                    ui.label(tr!("Tokens"));
                    ui.label(
                        RichText::new(tr!("[N] original name, [E] extension, [C] counter"))
                            .small()
                            .color(text_gray()),
                    );
                    ui.end_row();
                    ui.label(tr!("Search"));
                    changed |= skin::field(
                        ui,
                        egui::TextEdit::singleline(&mut dialog.rules.search)
                            .desired_width(460.0)
                            .font(TextStyle::Monospace),
                    )
                    .changed();
                    ui.end_row();
                    ui.label(tr!("Replace"));
                    changed |= skin::field(
                        ui,
                        egui::TextEdit::singleline(&mut dialog.rules.replace)
                            .desired_width(460.0)
                            .font(TextStyle::Monospace),
                    )
                    .changed();
                    ui.end_row();
                    ui.label(tr!("Prefix"));
                    changed |= skin::field(
                        ui,
                        egui::TextEdit::singleline(&mut dialog.rules.prefix).desired_width(200.0),
                    )
                    .changed();
                    ui.end_row();
                    ui.label(tr!("Suffix"));
                    changed |= skin::field(
                        ui,
                        egui::TextEdit::singleline(&mut dialog.rules.suffix).desired_width(200.0),
                    )
                    .changed();
                    ui.end_row();
                    ui.label(tr!("Case"));
                    egui::ComboBox::from_id_salt("multi_rename_case")
                        .selected_text(match dialog.rules.case_mode {
                            CaseMode::Keep => tr!("Keep"),
                            CaseMode::Lower => tr!("lowercase"),
                            CaseMode::Upper => tr!("UPPERCASE"),
                        })
                        .show_ui(ui, |ui| {
                            if ui
                                .selectable_value(
                                    &mut dialog.rules.case_mode,
                                    CaseMode::Keep,
                                    tr!("Keep"),
                                )
                                .changed()
                            {
                                changed = true;
                            }
                            if ui
                                .selectable_value(
                                    &mut dialog.rules.case_mode,
                                    CaseMode::Lower,
                                    tr!("lowercase"),
                                )
                                .changed()
                            {
                                changed = true;
                            }
                            if ui
                                .selectable_value(
                                    &mut dialog.rules.case_mode,
                                    CaseMode::Upper,
                                    tr!("UPPERCASE"),
                                )
                                .changed()
                            {
                                changed = true;
                            }
                        });
                    ui.end_row();
                    ui.label(tr!("Counter start / digits"));
                    ui.horizontal(|ui| {
                        changed |= ui
                            .add(
                                egui::DragValue::new(&mut dialog.rules.counter_start)
                                    .range(0..=9_999_999),
                            )
                            .changed();
                        changed |= ui
                            .add(
                                egui::DragValue::new(&mut dialog.rules.counter_digits)
                                    .range(1..=12),
                            )
                            .changed();
                    });
                    ui.end_row();
                });
            if changed {
                dialog.preview = build_rename_plan(&dialog.sources, &dialog.rules);
            }
            ui.separator();
            match &dialog.preview {
                Ok(plan) => {
                    let changes = plan.iter().filter(|item| !item.unchanged).count();
                    ui.label(tr!(
                        "Preview: {} item(s), {} will be renamed",
                        plan.len(),
                        changes
                    ));
                    egui::ScrollArea::vertical()
                        .max_height(260.0)
                        .show(ui, |ui| {
                            for item in plan.iter().take(300) {
                                if item.unchanged {
                                    ui.add(egui::Label::new(
                                        RichText::new(tr!("{}  (unchanged)", item.old_name))
                                            .small()
                                            .color(text_gray()),
                                    ));
                                } else {
                                    ui.add(egui::Label::new(
                                        RichText::new(format!(
                                            "{}  ->  {}",
                                            item.old_name, item.new_name
                                        ))
                                        .monospace(),
                                    ));
                                }
                            }
                            if plan.len() > 300 {
                                ui.label(tr!("... and {} more", plan.len() - 300));
                            }
                        });
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if skin::enabled_button(ui, changes > 0, tr!("Rename"), Tone::Blue)
                            .clicked()
                        {
                            outcome = Outcome::MultiRename {
                                panel: dialog.panel,
                                plan: plan.clone(),
                            };
                        }
                        if skin::button(ui, tr!("Cancel")).clicked() {
                            outcome = Outcome::Close;
                        }
                    });
                }
                Err(errors) => {
                    ui.colored_label(error_red(), tr!("Fix these issues before renaming:"));
                    egui::ScrollArea::vertical()
                        .max_height(160.0)
                        .show(ui, |ui| {
                            for err in errors.iter().take(50) {
                                ui.add(egui::Label::new(
                                    RichText::new(format!("- {err}")).color(error_red()),
                                ));
                            }
                            if errors.len() > 50 {
                                ui.label(tr!("... and {} more", errors.len() - 50));
                            }
                        });
                    ui.add_space(6.0);
                    if skin::button(ui, tr!("Cancel")).clicked() {
                        outcome = Outcome::Close;
                    }
                }
            }
        });
    outcome
}

fn render_command_history_dialog(
    ctx: &egui::Context,
    dialog: &mut CommandHistoryDialog,
) -> Outcome {
    let mut outcome = Outcome::Keep;
    egui::Window::new(tr!("Command history"))
        .collapsible(false)
        .resizable(true)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(540.0)
        .show(ctx, |ui| {
            egui::ScrollArea::vertical()
                .max_height(300.0)
                .show(ui, |ui| {
                    for command in dialog.history.iter().rev() {
                        if ui
                            .add(egui::Button::new(RichText::new(command).monospace()).frame(false))
                            .clicked()
                        {
                            outcome = Outcome::SetCommandLine(command.clone());
                        }
                    }
                });
            ui.separator();
            if skin::button(ui, tr!("Close")).clicked() {
                outcome = Outcome::Close;
            }
        });
    outcome
}

/// 將 `wincmd.ini` 的目錄熱清單附加到書籤清單；路徑與對面路徑皆相同者視為重複。
fn import_wincmd_hotlist(dialog: &mut HotlistDialog) {
    let ini = resolve_typed_path(Path::new(&dialog.current_path), &dialog.import_path);
    dialog.notice = None;
    dialog.error = None;
    let import = match wincmd::load_hotlist(&ini) {
        Ok(import) => import,
        Err(err) => {
            dialog.error = Some(tr!("Import failed: {}", err));
            return;
        }
    };
    let (mut added, mut duplicates) = (0usize, 0usize);
    for item in import.items {
        if dialog
            .items
            .iter()
            .any(|old| old.path == item.path && old.target_path == item.target_path)
        {
            duplicates += 1;
            continue;
        }
        dialog.missing_flags.push(!Path::new(&item.path).is_dir());
        dialog.items.push(item);
        added += 1;
    }
    dialog.needs_save = added > 0;
    dialog.notice = Some(tr!(
        "Imported {} bookmark(s), skipped {} duplicate(s) and {} unsupported item(s)",
        added,
        duplicates,
        import.unsupported
    ));
}

/// 由路徑推導預設書籤標題（取最後一段資料夾名稱，若為根目錄則沿用原路徑）。
fn default_hotlist_title(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| path.to_string())
}

/// 繪製目錄熱清單（Directory Hotlist）對話框：支援即時過濾、鍵盤跳轉、快速加入目前目錄／雙面板與編輯排序。
fn render_hotlist_dialog(ctx: &egui::Context, dialog: &mut HotlistDialog) -> Outcome {
    let mut outcome = Outcome::Keep;
    let query = dialog.filter.trim().to_ascii_lowercase();
    let filtered_indices: Vec<usize> = dialog
        .items
        .iter()
        .enumerate()
        .filter(|(_, item)| {
            if query.is_empty() {
                return true;
            }
            item.title.to_ascii_lowercase().contains(&query)
                || item.path.to_ascii_lowercase().contains(&query)
                || item.target_path.to_ascii_lowercase().contains(&query)
        })
        .map(|(i, _)| i)
        .collect();
    if filtered_indices.is_empty() {
        dialog.selected = 0;
    } else if dialog.selected >= filtered_indices.len() {
        dialog.selected = filtered_indices.len() - 1;
    }

    // 一般跳轉模式下支援 Up / Down / Enter 鍵盤快速導覽。
    if !dialog.managing && !filtered_indices.is_empty() {
        let (down, up, enter) = ctx.input(|i| {
            (
                i.key_pressed(Key::ArrowDown),
                i.key_pressed(Key::ArrowUp),
                i.key_pressed(Key::Enter),
            )
        });
        if down {
            dialog.selected = (dialog.selected + 1).min(filtered_indices.len() - 1);
        } else if up {
            dialog.selected = dialog.selected.saturating_sub(1);
        } else if enter
            && let Some(&raw_idx) = filtered_indices.get(dialog.selected)
            && let Some(item) = dialog.items.get(raw_idx)
        {
            let target_path = if item.target_path.trim().is_empty() {
                None
            } else {
                Some(PathBuf::from(item.target_path.trim()))
            };
            return Outcome::HotlistJump {
                panel: dialog.panel,
                path: PathBuf::from(item.path.trim()),
                target_path,
            };
        }
    }

    egui::Window::new(tr!("Directory Hotlist"))
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(580.0)
        .show(ctx, |ui| {
            skin::dialog_header_strip(ui, tr!("Directory Hotlist"));
            ui.horizontal(|ui| {
                ui.label(tr!("Filter:"));
                let resp = skin::field(
                    ui,
                    egui::TextEdit::singleline(&mut dialog.filter)
                        .desired_width(460.0)
                        .hint_text(tr!("Type to filter bookmarks (Enter to jump)...")),
                );
                if dialog.focus_filter && !dialog.managing {
                    resp.request_focus();
                    dialog.focus_filter = false;
                }
            });
            ui.add_space(6.0);

            egui::ScrollArea::vertical()
                .max_height(240.0)
                .min_scrolled_height(140.0)
                .show(ui, |ui| {
                    if filtered_indices.is_empty() {
                        let empty_msg = if dialog.items.is_empty() {
                            tr!("No bookmarked folders yet. Use '+ Add current folder' below.")
                        } else {
                            tr!("No bookmarks match the filter.")
                        };
                        ui.label(RichText::new(empty_msg).color(text_gray()));
                    } else {
                        for (pos, &raw_idx) in filtered_indices.iter().enumerate() {
                            let item = &dialog.items[raw_idx];
                            let is_selected = pos == dialog.selected;
                            let exists =
                                !dialog.missing_flags.get(raw_idx).copied().unwrap_or(false);
                            let title = if item.title.trim().is_empty() {
                                default_hotlist_title(&item.path)
                            } else {
                                item.title.clone()
                            };
                            let mut line = format!("{title}   [{}]", item.path);
                            if !item.target_path.trim().is_empty() {
                                line.push_str(&format!("  <->  {}", item.target_path));
                            }
                            if !exists {
                                line.push_str("  (missing)");
                            }
                            let text = if exists {
                                RichText::new(line).monospace()
                            } else {
                                RichText::new(line)
                                    .monospace()
                                    .color(Color32::from_rgb(180, 100, 0))
                            };
                            let resp = ui.selectable_label(is_selected, text);
                            if resp.clicked() {
                                dialog.selected = pos;
                                if dialog.managing {
                                    dialog.edit_index = Some(raw_idx);
                                    dialog.edit_title = item.title.clone();
                                    dialog.edit_path = item.path.clone();
                                    dialog.edit_target = item.target_path.clone();
                                    dialog.error = None;
                                } else {
                                    let target_path = if item.target_path.trim().is_empty() {
                                        None
                                    } else {
                                        Some(PathBuf::from(item.target_path.trim()))
                                    };
                                    outcome = Outcome::HotlistJump {
                                        panel: dialog.panel,
                                        path: PathBuf::from(item.path.trim()),
                                        target_path,
                                    };
                                }
                            }
                        }
                    }
                });

            if dialog.managing {
                ui.separator();
                ui.label(RichText::new(tr!("Edit Selected Bookmark")).strong());
                if let Some(edit_idx) = dialog.edit_index.filter(|&i| i < dialog.items.len()) {
                    ui.horizontal(|ui| {
                        ui.label(tr!("Title:"));
                        skin::field(
                            ui,
                            egui::TextEdit::singleline(&mut dialog.edit_title).desired_width(440.0),
                        );
                    });
                    ui.horizontal(|ui| {
                        ui.label(tr!("Path:"));
                        skin::field(
                            ui,
                            egui::TextEdit::singleline(&mut dialog.edit_path)
                                .desired_width(440.0)
                                .font(TextStyle::Monospace),
                        );
                    });
                    ui.horizontal(|ui| {
                        ui.label(tr!("Target (optional):"));
                        skin::field(
                            ui,
                            egui::TextEdit::singleline(&mut dialog.edit_target)
                                .desired_width(370.0)
                                .font(TextStyle::Monospace)
                                .hint_text(tr!("Also open this folder in opposite panel")),
                        );
                    });
                    ui.add_space(4.0);
                    let can_reorder = query.is_empty();
                    ui.horizontal(|ui| {
                        if skin::button_tone(ui, tr!("Save item"), Tone::Blue).clicked() {
                            let path_clean = dialog.edit_path.trim().to_string();
                            if path_clean.is_empty() {
                                dialog.error =
                                    Some(tr!("Bookmark path cannot be empty.").to_string());
                            } else {
                                let title_clean = if dialog.edit_title.trim().is_empty() {
                                    default_hotlist_title(&path_clean)
                                } else {
                                    dialog.edit_title.trim().to_string()
                                };
                                let missing = !Path::new(&path_clean).is_dir();
                                dialog.items[edit_idx] = HotlistItem {
                                    title: title_clean,
                                    path: path_clean,
                                    target_path: dialog.edit_target.trim().to_string(),
                                };
                                if let Some(slot) = dialog.missing_flags.get_mut(edit_idx) {
                                    *slot = missing;
                                }
                                dialog.error = None;
                                dialog.needs_save = true;
                            }
                        }
                        if skin::enabled_button(
                            ui,
                            can_reorder && edit_idx > 0,
                            tr!("Move Up"),
                            Tone::Silver,
                        )
                        .clicked()
                        {
                            dialog.items.swap(edit_idx, edit_idx - 1);
                            if dialog.missing_flags.len() == dialog.items.len() {
                                dialog.missing_flags.swap(edit_idx, edit_idx - 1);
                            }
                            dialog.edit_index = Some(edit_idx - 1);
                            dialog.selected = edit_idx - 1;
                            dialog.needs_save = true;
                        }
                        if skin::enabled_button(
                            ui,
                            can_reorder && edit_idx + 1 < dialog.items.len(),
                            tr!("Move Down"),
                            Tone::Silver,
                        )
                        .clicked()
                        {
                            dialog.items.swap(edit_idx, edit_idx + 1);
                            if dialog.missing_flags.len() == dialog.items.len() {
                                dialog.missing_flags.swap(edit_idx, edit_idx + 1);
                            }
                            dialog.edit_index = Some(edit_idx + 1);
                            dialog.selected = edit_idx + 1;
                            dialog.needs_save = true;
                        }
                        if skin::button_tone(ui, tr!("Remove"), Tone::Red).clicked() {
                            dialog.items.remove(edit_idx);
                            if edit_idx < dialog.missing_flags.len() {
                                dialog.missing_flags.remove(edit_idx);
                            }
                            dialog.edit_index = None;
                            dialog.edit_title.clear();
                            dialog.edit_path.clear();
                            dialog.edit_target.clear();
                            dialog.needs_save = true;
                        }
                    });
                } else {
                    ui.label(
                        RichText::new(tr!(
                            "Click a bookmark above to edit, reorder, or remove it."
                        ))
                        .small()
                        .color(text_gray()),
                    );
                }
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label(tr!("Import from wincmd.ini:"));
                    skin::field(
                        ui,
                        egui::TextEdit::singleline(&mut dialog.import_path)
                            .desired_width(300.0)
                            .font(TextStyle::Monospace)
                            .hint_text(tr!("Path to wincmd.ini")),
                    );
                    let can_import = !dialog.import_path.trim().is_empty();
                    if skin::enabled_button(ui, can_import, tr!("Import"), Tone::Silver).clicked() {
                        import_wincmd_hotlist(dialog);
                    }
                });
                if let Some(notice) = &dialog.notice {
                    ui.label(notice);
                }
            }

            if let Some(err) = &dialog.error {
                ui.colored_label(error_red(), err);
            }

            ui.separator();
            ui.horizontal(|ui| {
                let can_add = !dialog.current_path.is_empty();
                if skin::enabled_button(ui, can_add, tr!("+ Add current folder"), Tone::Green)
                    .clicked()
                {
                    let path = dialog.current_path.clone();
                    let title = default_hotlist_title(&path);
                    let missing = !Path::new(&path).is_dir();
                    dialog.items.push(HotlistItem {
                        title: title.clone(),
                        path: path.clone(),
                        target_path: String::new(),
                    });
                    dialog.missing_flags.push(missing);
                    let new_idx = dialog.items.len() - 1;
                    dialog.filter.clear();
                    dialog.selected = new_idx;
                    if dialog.managing {
                        dialog.edit_index = Some(new_idx);
                        dialog.edit_title = title;
                        dialog.edit_path = path;
                        dialog.edit_target.clear();
                    }
                    dialog.needs_save = true;
                    dialog.error = None;
                }
                let can_add_both = can_add && !dialog.other_path.is_empty();
                if skin::enabled_button(ui, can_add_both, tr!("+ Add both panels"), Tone::Silver)
                    .clicked()
                {
                    let left_title = default_hotlist_title(&dialog.current_path);
                    let right_title = default_hotlist_title(&dialog.other_path);
                    let title = format!("{left_title} <-> {right_title}");
                    let path = dialog.current_path.clone();
                    let target = dialog.other_path.clone();
                    let missing = !Path::new(&path).is_dir();
                    dialog.items.push(HotlistItem {
                        title: title.clone(),
                        path: path.clone(),
                        target_path: target.clone(),
                    });
                    dialog.missing_flags.push(missing);
                    let new_idx = dialog.items.len() - 1;
                    dialog.filter.clear();
                    dialog.selected = new_idx;
                    if dialog.managing {
                        dialog.edit_index = Some(new_idx);
                        dialog.edit_title = title;
                        dialog.edit_path = path;
                        dialog.edit_target = target;
                    }
                    dialog.needs_save = true;
                    dialog.error = None;
                }
                let manage_label = if dialog.managing {
                    tr!("Done")
                } else {
                    tr!("Manage...")
                };
                if skin::button(ui, manage_label).clicked() {
                    dialog.managing = !dialog.managing;
                    dialog.error = None;
                    if dialog.managing
                        && let Some(&raw_idx) = filtered_indices.get(dialog.selected)
                        && let Some(item) = dialog.items.get(raw_idx)
                    {
                        dialog.edit_index = Some(raw_idx);
                        dialog.edit_title = item.title.clone();
                        dialog.edit_path = item.path.clone();
                        dialog.edit_target = item.target_path.clone();
                    }
                }
                if skin::button(ui, tr!("Close")).clicked() {
                    outcome = Outcome::Close;
                }
            });
        });
    outcome
}

/// 選取是否含有尚無有效密碼的加密項目；讀取失敗時交由後續動作回報錯誤。
fn needs_archive_password(zip_path: &Path, selections: &[String]) -> bool {
    matches!(
        check_archive_password(zip_path, selections, None),
        Ok(PasswordStatus::Required | PasswordStatus::Wrong)
    )
}

/// 驗證輸入的密碼並記住；失敗時回傳要顯示的錯誤訊息。
fn accept_archive_password(
    zip_path: &Path,
    selections: &[String],
    password: &str,
) -> Result<(), String> {
    match check_archive_password(zip_path, selections, Some(password)) {
        Ok(PasswordStatus::Ready) => Ok(()),
        Ok(PasswordStatus::Required) => Err(tr!("Enter the archive password.").to_string()),
        Ok(PasswordStatus::Wrong) => {
            Err(tr!("Wrong password, or the archive is damaged.").to_string())
        }
        Err(err) => Err(tr!("Cannot read archive: {}", err)),
    }
}

fn render_archive_password_dialog(
    ctx: &egui::Context,
    dialog: &mut ArchivePasswordDialog,
) -> Outcome {
    let mut outcome = Outcome::Keep;
    egui::Window::new(tr!("Archive password"))
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(420.0)
        .show(ctx, |ui| {
            ui.label(tr!("Archive: {}", display_path(&dialog.zip_path)));
            if let AfterPassword::View { inner_path, .. } = &dialog.next {
                ui.label(tr!("Encrypted entry: {}", inner_path));
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(tr!("Password:"));
                let field = skin::field(
                    ui,
                    egui::TextEdit::singleline(&mut dialog.password)
                        .password(true)
                        .desired_width(260.0),
                );
                if std::mem::take(&mut dialog.focus) {
                    field.request_focus();
                }
            });
            if let Some(err) = &dialog.error {
                ui.colored_label(error_red(), err);
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let go = skin::button_tone(ui, tr!("OK"), Tone::Blue).clicked()
                    || ctx.input(|i| i.key_pressed(Key::Enter) && i.modifiers.is_none());
                if skin::button(ui, tr!("Cancel")).clicked() {
                    outcome = Outcome::Close;
                } else if go {
                    let selections = match &dialog.next {
                        AfterPassword::View { inner_path, .. } => std::slice::from_ref(inner_path),
                        _ => &[],
                    };
                    match accept_archive_password(&dialog.zip_path, selections, &dialog.password) {
                        Err(err) => dialog.error = Some(err),
                        Ok(()) => {
                            outcome = Outcome::ArchivePasswordAccepted {
                                zip_path: dialog.zip_path.clone(),
                                next: dialog.next.clone(),
                            };
                        }
                    }
                }
            });
            ui.label(
                RichText::new(tr!(
                    "The password is kept in memory only until the program exits."
                ))
                .small()
                .color(text_gray()),
            );
        });
    outcome
}

fn validate_extract_target(dialog: &ExtractDialog) -> Result<PathBuf, String> {
    let dest = resolve_typed_path(&dialog.base_dir, &dialog.dest_dir);
    let meta = std::fs::metadata(&dest)
        .map_err(|_| tr!("Target folder not found: {}", display_path(&dest)))?;
    if !meta.is_dir() {
        return Err(tr!("The target is not a folder.").to_string());
    }
    Ok(dest)
}

fn render_extract_dialog(ctx: &egui::Context, dialog: &mut ExtractDialog) -> Outcome {
    let mut outcome = Outcome::Keep;
    egui::Window::new(tr!("Extract from ZIP"))
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(520.0)
        .show(ctx, |ui| {
            ui.label(tr!("Archive: {}", display_path(&dialog.zip_path)));
            ui.label(tr!(
                "{} selected item(s) to extract:", dialog.selections.len()));
            for selection in dialog.selections.iter().take(4) {
                ui.label(format!("  - {selection}"));
            }
            if dialog.selections.len() > 4 {
                ui.label(tr!("  ... and {} more", dialog.selections.len() - 4));
            }
            ui.add_space(6.0);
            let dest_before = dialog.dest_dir.clone();
            ui.horizontal(|ui| {
                ui.label(tr!("Target folder:"));
                skin::field(ui, egui::TextEdit::singleline(&mut dialog.dest_dir)
                        .desired_width(360.0)
                        .font(TextStyle::Monospace),
                );
            });
            if dialog.dest_dir != dest_before {
                dialog.conflicts = None;
                dialog.error = None;
            }
            let mut password_enter = false;
            if dialog.ask_password && dialog.conflicts.is_none() {
                ui.horizontal(|ui| {
                    ui.label(tr!("Password:"));
                    let field = skin::field(
                        ui,
                        egui::TextEdit::singleline(&mut dialog.password)
                            .password(true)
                            .desired_width(260.0),
                    );
                    password_enter =
                        field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                });
            }
            if let Some(err) = &dialog.error {
                ui.colored_label(error_red(), err);
            }
            if let Some(conflicts) = dialog.conflicts.clone() {
                if dialog.overwrite_flags.len() != conflicts.len() {
                    dialog.overwrite_flags = vec![true; conflicts.len()];
                }
                ui.add_space(4.0);
                ui.colored_label(
                    error_red(),
                    tr!(
                        "{} destination item(s) already exist - check items to overwrite:", conflicts.len()),
                );
                egui::ScrollArea::vertical()
                    .max_height(160.0)
                    .show(ui, |ui| {
                        for (idx, conflict) in conflicts.iter().enumerate() {
                            if let Some(flag) = dialog.overwrite_flags.get_mut(idx) {
                                skin::checkbox(ui, flag, display_path(conflict));
                            }
                        }
                    });
                ui.add_space(4.0);
                skin::checkbox(
                    ui,
                    &mut dialog.queue_in_background,
                    tr!("Add to background queue (F2)"),
                );
                if is_plain_f2_pressed(ctx) {
                    dialog.queue_in_background = !dialog.queue_in_background;
                }
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    if skin::button_tone(ui, tr!("Apply choices"), Tone::Blue).clicked() {
                        match validate_extract_target(dialog) {
                            Err(err) => dialog.error = Some(err),
                            Ok(dest) => {
                                let policy =
                                    policy_from_flags(&conflicts, &dialog.overwrite_flags);
                                outcome = Outcome::Extract {
                                    panel: dialog.panel,
                                    zip_path: dialog.zip_path.clone(),
                                    selections: dialog.selections.clone(),
                                    dest_dir: dest,
                                    policy,
                                    enqueue: dialog.queue_in_background,
                                };
                            }
                        }
                    }
                    if skin::button(ui, tr!("Overwrite all")).clicked()
                        && let Ok(dest) = validate_extract_target(dialog) {
                            outcome = Outcome::Extract {
                                panel: dialog.panel,
                                zip_path: dialog.zip_path.clone(),
                                selections: dialog.selections.clone(),
                                dest_dir: dest,
                                policy: ConflictPolicy::Overwrite,
                                enqueue: dialog.queue_in_background,
                            };
                        }
                    if skin::button(ui, tr!("Skip all")).clicked()
                        && let Ok(dest) = validate_extract_target(dialog) {
                            outcome = Outcome::Extract {
                                panel: dialog.panel,
                                zip_path: dialog.zip_path.clone(),
                                selections: dialog.selections.clone(),
                                dest_dir: dest,
                                policy: ConflictPolicy::Skip,
                                enqueue: dialog.queue_in_background,
                            };
                        }
                    if skin::button(ui, tr!("Cancel")).clicked() {
                        outcome = Outcome::Close;
                    }
                });
            } else {
                ui.add_space(6.0);
                let queue_hotkey = is_plain_f2_pressed(ctx);
                ui.horizontal(|ui| {
                    let fg_clicked = skin::button_tone(ui, tr!("Extract"), Tone::Blue).clicked()
                        || password_enter;
                    let queue_clicked =
                        skin::button(ui, tr!("Queue (F2)")).clicked() || queue_hotkey;
                    if fg_clicked || queue_clicked {
                        let enqueue = queue_clicked && !fg_clicked;
                        let target = validate_extract_target(dialog).and_then(|dest| {
                            if dialog.ask_password {
                                accept_archive_password(
                                    &dialog.zip_path,
                                    &dialog.selections,
                                    &dialog.password,
                                )?;
                            }
                            Ok(dest)
                        });
                        match target {
                            Err(err) => dialog.error = Some(err),
                            Ok(dest_path) => {
                                match collect_archive_conflicts(
                                    &dialog.zip_path,
                                    &dialog.selections,
                                    &dest_path,
                                ) {
                                    Err(err) => {
                                        dialog.error =
                                            Some(tr!("Cannot read archive: {}", err));
                                    }
                                    Ok(conflicts) => {
                                        if conflicts.is_empty() {
                                            outcome = Outcome::Extract {
                                                panel: dialog.panel,
                                                zip_path: dialog.zip_path.clone(),
                                                selections: dialog.selections.clone(),
                                                dest_dir: dest_path,
                                                policy: ConflictPolicy::Overwrite,
                                                enqueue,
                                            };
                                        } else {
                                            dialog.overwrite_flags =
                                                vec![true; conflicts.len()];
                                            dialog.conflicts = Some(conflicts);
                                            dialog.queue_in_background = enqueue;
                                            dialog.error = None;
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if skin::button(ui, tr!("Cancel")).clicked() {
                        outcome = Outcome::Close;
                    }
                });
            }
            ui.add_space(2.0);
            ui.label(
                RichText::new(
                    tr!("Extraction runs in the background with progress and Cancel. Unsafe paths are skipped."),
                )
                .small()
                .color(text_gray()),
            );
        });
    outcome
}

/// 取得封存檔對應的解壓子資料夾主檔名（正確移除 `.tar.zst` 等複合副檔名）。
fn archive_folder_stem(path: &Path) -> Option<String> {
    let fname = path.file_name()?.to_string_lossy().into_owned();
    let lower = fname.to_ascii_lowercase();
    let stem = if lower.ends_with(".tar.zst") && fname.len() > 8 {
        fname[..fname.len() - 8].to_string()
    } else {
        path.file_stem()?.to_string_lossy().into_owned()
    };
    (!stem.is_empty()).then_some(stem)
}

/// 切換 Pack 格式時替換目標路徑的封存副檔名。
fn replace_pack_extension(path_text: &str, new_format: PackFormat) -> String {
    let trimmed = path_text.trim();
    let lower = trimmed.to_ascii_lowercase();
    let known = [".tar.zst", ".tzst", ".zip", ".7z", ".zst", ".rar"];
    let base = known
        .iter()
        .find(|ext| lower.ends_with(**ext))
        .map(|ext| &trimmed[..trimmed.len() - ext.len()])
        .unwrap_or(trimmed);
    format!("{base}.{}", new_format.extension())
}

fn render_pack_dialog(ctx: &egui::Context, dialog: &mut PackDialog) -> Outcome {
    let mut outcome = Outcome::Keep;
    egui::Window::new(tr!("Pack Archive"))
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(540.0)
        .show(ctx, |ui| {
            skin::dialog_header_strip(ui, tr!("Pack Archive"));
            ui.label(tr!(
                "Pack {} item(s) into an archive:",
                dialog.sources.len()
            ));
            for source in dialog.sources.iter().take(4) {
                let name = source
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| display_path(source));
                ui.label(format!("  - {name}"));
            }
            if dialog.sources.len() > 4 {
                ui.label(tr!("  ... and {} more", dialog.sources.len() - 4));
            }
            ui.add_space(6.0);
            let prev_format = dialog.format;
            ui.horizontal(|ui| {
                ui.label(tr!("Format:"));
                egui::ComboBox::from_id_salt("pack_format_combo")
                    .width(240.0)
                    .selected_text(dialog.format.label())
                    .show_ui(ui, |ui| {
                        for fmt in PackFormat::ALL {
                            ui.selectable_value(&mut dialog.format, fmt, fmt.label());
                        }
                    });
            });
            if dialog.format != prev_format {
                dialog.zip_path = replace_pack_extension(&dialog.zip_path, dialog.format);
                dialog.error = None;
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(tr!("Archive file:"));
                skin::field(
                    ui,
                    egui::TextEdit::singleline(&mut dialog.zip_path)
                        .desired_width(400.0)
                        .font(TextStyle::Monospace),
                );
            });
            skin::checkbox(
                ui,
                &mut dialog.compress,
                tr!("Compress contents (unchecked = store / fastest)"),
            );
            if dialog.format.supports_password() {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(tr!("Password (optional):"));
                    skin::field(
                        ui,
                        egui::TextEdit::singleline(&mut dialog.password)
                            .password(true)
                            .desired_width(260.0)
                            .hint_text(tr!("Leave empty for no encryption")),
                    );
                });
                if dialog.format == PackFormat::Zip && !dialog.password.is_empty() {
                    ui.label(
                        RichText::new(tr!(
                            "ZIP encrypts contents only; file names stay visible. Use 7z to hide them."
                        ))
                        .small()
                        .color(text_gray()),
                    );
                }
            }
            let target_preview = resolve_typed_path(&dialog.base_dir, &dialog.zip_path);
            if target_preview.exists() {
                ui.colored_label(
                    Color32::from_rgb(180, 100, 0),
                    tr!("Target exists and will be overwritten when packing succeeds."),
                );
            }
            if let Some(err) = &dialog.error {
                ui.colored_label(error_red(), err);
            }
            ui.add_space(6.0);
            let queue_hotkey = is_plain_f2_pressed(ctx);
            ui.horizontal(|ui| {
                let fg_clicked = skin::button_tone(ui, tr!("Pack"), Tone::Blue).clicked();
                let queue_clicked = skin::button(ui, tr!("Queue (F2)")).clicked() || queue_hotkey;
                if fg_clicked || queue_clicked {
                    let enqueue = queue_clicked && !fg_clicked;
                    let text = dialog.zip_path.trim().trim_matches('"');
                    if text.is_empty() {
                        dialog.error = Some(tr!("Enter an archive file path.").to_string());
                    } else if dialog.format == PackFormat::Zst
                        && (dialog.sources.len() != 1 || dialog.sources[0].is_dir())
                    {
                        dialog.error = Some(
                            tr!("Single-file .zst only supports one regular file. Use .tar.zst for folders or multiple items.")
                                .to_string(),
                        );
                    } else {
                        let target = resolve_typed_path(&dialog.base_dir, text);
                        if target.is_dir() {
                            dialog.error = Some(tr!("The target is a folder.").to_string());
                        } else if !target.parent().map(|p| p.is_dir()).unwrap_or(false) {
                            dialog.error =
                                Some(tr!("The target folder does not exist.").to_string());
                        } else if let Some(source) = dialog
                            .sources
                            .iter()
                            .find(|source| same_path(source, &target))
                        {
                            dialog.error = Some(tr!(
                                "The archive cannot be one of the packed files: {}",
                                display_path(source)
                            ));
                        } else if let Some(source) = dialog
                            .sources
                            .iter()
                            .find(|source| source.is_dir() && is_same_or_inside(source, &target))
                        {
                            dialog.error = Some(tr!(
                                "Cannot create an archive inside a folder being packed: {}",
                                display_path(source)
                            ));
                        } else {
                            outcome = Outcome::Pack {
                                panel: dialog.panel,
                                zip_path: target,
                                sources: dialog.sources.clone(),
                                format: dialog.format,
                                compress: dialog.compress,
                                password: if dialog.format.supports_password() {
                                    dialog.password.clone()
                                } else {
                                    String::new()
                                },
                                enqueue,
                            };
                        }
                    }
                }
                if skin::button(ui, tr!("Cancel")).clicked() {
                    outcome = Outcome::Close;
                }
            });
            ui.add_space(2.0);
            ui.label(
                RichText::new(tr!(
                    "Archive creation runs in the background with progress and Cancel."
                ))
                .small()
                .color(text_gray()),
            );
        });
    outcome
}

/// 繪製「建立校驗檔（SHA-256 / MD5）」對話框。
fn render_create_checksum_dialog(
    ctx: &egui::Context,
    dialog: &mut CreateChecksumDialog,
) -> Outcome {
    let mut outcome = Outcome::Keep;
    egui::Window::new(tr!("Create Checksum File"))
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(540.0)
        .show(ctx, |ui| {
            ui.label(tr!(
                "Calculate checksums for {} item(s) (folders are scanned recursively):",
                dialog.sources.len()
            ));
            for source in dialog.sources.iter().take(4) {
                let name = source
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| display_path(source));
                ui.label(format!("  - {name}"));
            }
            if dialog.sources.len() > 4 {
                ui.label(tr!("  ... and {} more", dialog.sources.len() - 4));
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(tr!("Algorithm:"));
                for algo in ChecksumAlgo::ALL {
                    let selected = dialog.algo == algo;
                    let tone = if selected { Tone::Blue } else { Tone::Silver };
                    if skin::button_tone(ui, algo.label(), tone).clicked() && !selected {
                        dialog.algo = algo;
                        dialog.output_path = replace_checksum_ext(&dialog.output_path, algo);
                        dialog.error = None;
                    }
                }
            });
            ui.add_space(4.0);
            if skin::checkbox(
                ui,
                &mut dialog.separate_per_file,
                tr!("Create separate checksum file for each file"),
            )
            .changed()
            {
                dialog.error = None;
            }
            ui.add_enabled_ui(!dialog.separate_per_file, |ui| {
                ui.horizontal(|ui| {
                    let lbl = ui.label(tr!("Checksum file:"));
                    if skin::field(
                        ui,
                        egui::TextEdit::singleline(&mut dialog.output_path)
                            .desired_width(390.0)
                            .font(TextStyle::Monospace),
                    )
                    .labelled_by(lbl.id)
                    .changed()
                    {
                        dialog.error = None;
                    }
                });
            });
            if !dialog.separate_per_file {
                let target_preview = resolve_typed_path(&dialog.base_dir, &dialog.output_path);
                if target_preview.exists() {
                    ui.colored_label(
                        Color32::from_rgb(180, 100, 0),
                        tr!("Target exists and will be overwritten when hashing succeeds."),
                    );
                }
            } else {
                ui.colored_label(
                    Color32::from_rgb(180, 100, 0),
                    tr!("Existing checksum files next to each file will be overwritten; .sha256 / .md5 files are skipped."),
                );
            }
            if let Some(err) = &dialog.error {
                ui.colored_label(error_red(), err);
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if skin::button_tone(ui, tr!("Create"), Tone::Blue).clicked() {
                    if dialog.separate_per_file {
                        outcome = Outcome::CreateChecksum {
                            panel: dialog.panel,
                            sources: dialog.sources.clone(),
                            base_dir: dialog.base_dir.clone(),
                            algo: dialog.algo,
                            output: ChecksumOutput::SeparatePerFile,
                        };
                    } else {
                        let text = dialog.output_path.trim().trim_matches('"');
                        if text.is_empty() {
                            dialog.error = Some(tr!("Enter a checksum file path.").to_string());
                        } else {
                            let target = resolve_typed_path(&dialog.base_dir, text);
                            if let Err(err) = validate_checksum_output(&target) {
                                dialog.error = Some(err.to_string());
                            } else if let Some(source) = dialog
                                .sources
                                .iter()
                                .find(|source| same_path(source, &target))
                            {
                                dialog.error = Some(tr!(
                                    "Output checksum file cannot overwrite a source file: {}",
                                    display_path(source)
                                ));
                            } else {
                                outcome = Outcome::CreateChecksum {
                                    panel: dialog.panel,
                                    sources: dialog.sources.clone(),
                                    base_dir: dialog.base_dir.clone(),
                                    algo: dialog.algo,
                                    output: ChecksumOutput::SingleFile(target),
                                };
                            }
                        }
                    }
                }
                if skin::button(ui, tr!("Cancel")).clicked() {
                    outcome = Outcome::Close;
                }
            });
            ui.add_space(2.0);
            ui.label(
                RichText::new(tr!(
                    "Checksum calculation runs in the background with progress and Cancel."
                ))
                .small()
                .color(text_gray()),
            );
        });
    outcome
}

/// 組合純文字驗證報告，供使用者複製到剪貼簿。
fn format_verify_report_text(report: &ChecksumVerifyReport) -> String {
    let mut out = format!(
        "Checksum file: {}\nSummary: {} total, {} OK, {} mismatch, {} missing, {} error(s)\n\n",
        display_path(&report.checksum_file),
        report.items.len(),
        report.ok_count,
        report.mismatch_count,
        report.missing_count,
        report.error_count,
    );
    for item in &report.items {
        match &item.status {
            VerifyStatus::Ok => {
                out.push_str(&format!("[OK]       {}\n", item.rel_path));
            }
            VerifyStatus::Mismatch { actual } => {
                out.push_str(&format!(
                    "[MISMATCH] {}\n           expected: {}\n           actual:   {}\n",
                    item.rel_path, item.expected, actual
                ));
            }
            VerifyStatus::Missing => {
                out.push_str(&format!("[MISSING]  {}\n", item.rel_path));
            }
            VerifyStatus::Error(err) => {
                out.push_str(&format!("[ERROR]    {} ({err})\n", item.rel_path));
            }
        }
    }
    out
}

/// 繪製「驗證校驗檔結果」對話框。
fn render_verify_checksum_dialog(
    ctx: &egui::Context,
    dialog: &mut VerifyChecksumDialog,
) -> Outcome {
    let mut outcome = Outcome::Keep;
    let report = &dialog.report;

    egui::Window::new(tr!("Verify Checksums"))
        .collapsible(false)
        .resizable(true)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(680.0)
        .default_height(440.0)
        .show(ctx, |ui| {
            let ok_color = if ui.visuals().dark_mode {
                Color32::from_rgb(112, 224, 140)
            } else {
                Color32::from_rgb(20, 128, 52)
            };
            let warn_color = if ui.visuals().dark_mode {
                Color32::from_rgb(245, 190, 90)
            } else {
                Color32::from_rgb(180, 100, 0)
            };
            ui.label(
                RichText::new(display_path(&report.checksum_file))
                    .monospace()
                    .small()
                    .color(text_gray()),
            );
            ui.add_space(4.0);
            let summary_color = if report.has_failures() {
                error_red()
            } else {
                ok_color
            };
            ui.colored_label(
                summary_color,
                tr!(
                    "Total: {} | OK: {} | Mismatch: {} | Missing: {} | Errors: {}",
                    report.items.len(),
                    report.ok_count,
                    report.mismatch_count,
                    report.missing_count,
                    report.error_count
                ),
            );
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                skin::checkbox(ui, &mut dialog.only_errors, tr!("Only show errors"));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if skin::button(ui, tr!("Copy report")).clicked() {
                        ctx.copy_text(format_verify_report_text(report));
                        dialog.copied_notice = true;
                    }
                    if dialog.copied_notice {
                        ui.label(
                            RichText::new(tr!("Copied to clipboard"))
                                .small()
                                .color(ok_color),
                        );
                    }
                });
            });
            ui.separator();

            egui::ScrollArea::vertical()
                .max_height(280.0)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let mut shown = 0usize;
                    for item in &report.items {
                        if dialog.only_errors && matches!(item.status, VerifyStatus::Ok) {
                            continue;
                        }
                        shown += 1;
                        let (badge, color) = match &item.status {
                            VerifyStatus::Ok => ("[OK]", ok_color),
                            VerifyStatus::Mismatch { .. } => ("[MISMATCH]", error_red()),
                            VerifyStatus::Missing => ("[MISSING]", warn_color),
                            VerifyStatus::Error(_) => ("[ERROR]", error_red()),
                        };
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(badge).monospace().strong().color(color));
                            ui.label(RichText::new(&item.rel_path).monospace());
                        });
                        match &item.status {
                            VerifyStatus::Mismatch { actual } => {
                                ui.label(
                                    RichText::new(format!("    expected: {}", item.expected))
                                        .monospace()
                                        .small()
                                        .color(text_gray()),
                                );
                                ui.label(
                                    RichText::new(format!("    actual:   {actual}"))
                                        .monospace()
                                        .small()
                                        .color(error_red()),
                                );
                            }
                            VerifyStatus::Error(err) => {
                                ui.label(
                                    RichText::new(format!("    {err}"))
                                        .small()
                                        .color(error_red()),
                                );
                            }
                            _ => {}
                        }
                    }
                    if shown == 0 {
                        ui.label(
                            RichText::new(tr!("No errors to display."))
                                .small()
                                .color(text_gray()),
                        );
                    }
                });

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if skin::button_tone(ui, tr!("Close"), Tone::Blue).clicked() {
                    outcome = Outcome::Close;
                }
            });
        });
    outcome
}

/// 解析並驗證進階大小欄位（空白回傳 `Ok(None)`）。
fn parse_size_bound(text: &str, unit: SizeUnit, field_label: &str) -> Result<Option<u64>, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let value: u64 = trimmed
        .parse()
        .map_err(|_| tr!("Invalid {} value: '{}'.", field_label, trimmed))?;
    let bytes = unit
        .to_bytes(value)
        .ok_or_else(|| tr!("{} value is too large.", field_label))?;
    Ok(Some(bytes))
}

/// 依 `FinderDialog` 欄位建構並驗證 `SearchQuery`。
fn build_finder_query(dialog: &FinderDialog) -> Result<SearchQuery, String> {
    let root_text = dialog.root.trim().trim_matches('"');
    if root_text.is_empty() {
        return Err(tr!("Enter a search root folder.").to_string());
    }
    let root = resolve_typed_path(&dialog.base_dir, root_text);
    if !root.is_dir() {
        return Err(tr!("Search root not found: {}", display_path(&root)));
    }

    let adv = &dialog.advanced;
    let mut modified_after: Option<std::time::SystemTime> = None;
    let mut modified_before: Option<std::time::SystemTime> = None;

    if adv.use_date_range {
        let (from, to) = parse_date_range(&adv.date_from, &adv.date_to)?;
        modified_after = from;
        modified_before = to;
    }

    if adv.use_not_older {
        let trimmed = adv.not_older_value.trim();
        let value: u64 = trimmed
            .parse()
            .map_err(|_| tr!("Invalid 'Not older than' value: '{}'.", trimmed))?;
        if value == 0 {
            return Err(tr!("'Not older than' must be at least 1.").to_string());
        }
        let duration = adv
            .not_older_unit
            .to_duration(value)
            .ok_or_else(|| tr!("'Not older than' value is too large.").to_string())?;
        let cutoff = std::time::SystemTime::now()
            .checked_sub(duration)
            .unwrap_or(std::time::UNIX_EPOCH);
        modified_after = Some(match modified_after {
            Some(existing) if existing > cutoff => existing,
            _ => cutoff,
        });
    }

    if let (Some(after), Some(before)) = (modified_after, modified_before)
        && after > before
    {
        return Err(tr!("Start date must not be after end date.").to_string());
    }

    let (min_size, max_size) = if adv.use_size {
        let min = parse_size_bound(&adv.min_size, adv.min_size_unit, tr!("Min size"))?;
        let max = parse_size_bound(&adv.max_size, adv.max_size_unit, tr!("Max size"))?;
        if let (Some(lo), Some(hi)) = (min, max)
            && lo > hi
        {
            return Err(tr!("Min size must not exceed max size.").to_string());
        }
        (min, max)
    } else {
        (None, None)
    };

    let attributes = if adv.use_attributes {
        adv.attributes
    } else {
        AttrFilter::default()
    };

    Ok(SearchQuery {
        root,
        mask: if dialog.mask.trim().is_empty() {
            "*.*".to_string()
        } else {
            dialog.mask.trim().to_string()
        },
        contains: dialog.contains.trim().to_string(),
        case_sensitive: dialog.case_sensitive,
        include_subdirs: dialog.include_subdirs,
        max_results: 5000,
        min_size,
        max_size,
        modified_after,
        modified_before,
        attributes,
    })
}

/// 依三態屬性渲染循環切換按鈕（`Any` 銀色 / `Yes` 藍色 / `No` 紅色）。
fn render_attr_toggle(ui: &mut egui::Ui, label: &str, state: &mut AttrState) {
    let tone = match *state {
        AttrState::Any => Tone::Silver,
        AttrState::Required => Tone::Blue,
        AttrState::Excluded => Tone::Red,
    };
    let text = format!("{}: {}", label, state.label());
    if skin::button_tone(ui, &text, tone).clicked() {
        *state = state.cycle();
    }
}

fn start_finder_search(ctx: &egui::Context, dialog: &mut FinderDialog) {
    let query = match build_finder_query(dialog) {
        Ok(q) => q,
        Err(err) => {
            dialog.error = Some(err);
            return;
        }
    };
    let (tx, rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_worker = cancel.clone();
    let ctx_worker = ctx.clone();
    dialog.running = Some(FinderRunning {
        receiver: rx,
        cancel,
    });
    dialog.results.clear();
    dialog.selected = None;
    dialog.error = None;
    dialog.finished = false;
    dialog.truncated = false;
    dialog.cancelled = false;
    dialog.stats = SearchProgress::default();
    thread::spawn(move || {
        let progress_tx = tx.clone();
        let repaint = ctx_worker.clone();
        let mut last = Instant::now() - Duration::from_secs(1);
        let mut callback = move |p: &SearchProgress| {
            if last.elapsed() >= Duration::from_millis(80) {
                last = Instant::now();
                let _ = progress_tx.send(FinderEvent::Progress(p.clone()));
                repaint.request_repaint();
            }
        };
        let result =
            search_files(&query, &cancel_worker, &mut callback).map_err(|err| err.to_string());
        let _ = tx.send(FinderEvent::Finished(result));
        ctx_worker.request_repaint();
    });
}

/// 解析「分割檔案」對話框目前設定的 `SplitMode`。
fn parse_split_dialog_mode(dialog: &SplitDialog) -> Result<SplitMode, String> {
    if dialog.by_parts {
        let trimmed = dialog.parts_input.trim();
        let parts: u32 = trimmed
            .parse()
            .map_err(|_| tr!("Enter a valid whole number of parts.").to_string())?;
        if parts == 0 {
            return Err(tr!("Number of parts must be at least 1.").to_string());
        }
        Ok(SplitMode::ByParts(parts))
    } else if let Some(exact) = dialog.exact_preset_bytes {
        Ok(SplitMode::BySize(exact))
    } else {
        let trimmed = dialog.size_input.trim();
        let value: f64 = trimmed
            .parse()
            .map_err(|_| tr!("Enter a valid positive part size.").to_string())?;
        if !value.is_finite() || value <= 0.0 {
            return Err(tr!("Part size must be greater than zero.").to_string());
        }
        let bytes = (value * dialog.size_unit.multiplier() as f64).round();
        if !bytes.is_finite() || bytes < 1.0 || bytes > u64::MAX as f64 {
            return Err(tr!("Part size is out of range.").to_string());
        }
        Ok(SplitMode::BySize(bytes as u64))
    }
}

/// 繪製「分割檔案」對話框（支援預設容量、自訂容量、依份數平均分割）。
fn render_split_dialog(ctx: &egui::Context, dialog: &mut SplitDialog) -> Outcome {
    let mut outcome = Outcome::Keep;
    egui::Window::new(tr!("Split File"))
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(560.0)
        .show(ctx, |ui| {
            let src_name = dialog
                .source
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| display_path(&dialog.source));
            ui.label(tr!(
                "Split '{}' ({}) into .001/.002... parts + .crc file:",
                src_name,
                format_size(dialog.file_size)
            ));
            ui.add_space(6.0);

            ui.horizontal(|ui| {
                let lbl = ui.label(tr!("Output folder:"));
                if skin::field(
                    ui,
                    egui::TextEdit::singleline(&mut dialog.dest_dir)
                        .desired_width(420.0)
                        .font(TextStyle::Monospace),
                )
                .labelled_by(lbl.id)
                .changed()
                {
                    dialog.error = None;
                }
            });

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(tr!("Split mode:"));
                let by_size_tone = if !dialog.by_parts {
                    Tone::Blue
                } else {
                    Tone::Silver
                };
                if skin::button_tone(ui, tr!("By size"), by_size_tone).clicked() && dialog.by_parts
                {
                    dialog.by_parts = false;
                    dialog.error = None;
                }
                let by_parts_tone = if dialog.by_parts {
                    Tone::Blue
                } else {
                    Tone::Silver
                };
                if skin::button_tone(ui, tr!("By parts"), by_parts_tone).clicked()
                    && !dialog.by_parts
                {
                    dialog.by_parts = true;
                    dialog.error = None;
                }
            });

            ui.add_space(4.0);
            if !dialog.by_parts {
                ui.horizontal_wrapped(|ui| {
                    ui.label(tr!("Presets:"));
                    for preset in SPLIT_PRESETS {
                        let active = dialog.exact_preset_bytes == Some(preset.bytes);
                        let tone = if active { Tone::Blue } else { Tone::Silver };
                        if skin::button_tone(ui, preset.label, tone).clicked() {
                            dialog.exact_preset_bytes = Some(preset.bytes);
                            if preset.bytes >= 1024 * 1024 * 1024 {
                                dialog.size_unit = SplitSizeUnit::Gigabytes;
                                dialog.size_input = format!(
                                    "{:.2}",
                                    preset.bytes as f64 / (1024.0 * 1024.0 * 1024.0)
                                );
                            } else {
                                dialog.size_unit = SplitSizeUnit::Megabytes;
                                let mb = preset.bytes as f64 / (1024.0 * 1024.0);
                                if (mb - mb.round()).abs() < 1e-6 {
                                    dialog.size_input = format!("{}", mb.round() as u64);
                                } else {
                                    dialog.size_input = format!("{mb:.2}");
                                }
                            }
                            dialog.error = None;
                        }
                    }
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let lbl = ui.label(tr!("Part size:"));
                    if skin::field(
                        ui,
                        egui::TextEdit::singleline(&mut dialog.size_input)
                            .desired_width(120.0)
                            .font(TextStyle::Monospace),
                    )
                    .labelled_by(lbl.id)
                    .changed()
                    {
                        dialog.exact_preset_bytes = None;
                        dialog.error = None;
                    }
                    for unit in SplitSizeUnit::ALL {
                        let selected = dialog.size_unit == unit;
                        let tone = if selected { Tone::Blue } else { Tone::Silver };
                        if skin::button_tone(ui, unit.label(), tone).clicked() && !selected {
                            dialog.size_unit = unit;
                            dialog.exact_preset_bytes = None;
                            dialog.error = None;
                        }
                    }
                });
            } else {
                ui.horizontal(|ui| {
                    let lbl = ui.label(tr!("Number of parts:"));
                    if skin::field(
                        ui,
                        egui::TextEdit::singleline(&mut dialog.parts_input)
                            .desired_width(120.0)
                            .font(TextStyle::Monospace),
                    )
                    .labelled_by(lbl.id)
                    .changed()
                    {
                        dialog.error = None;
                    }
                });
            }

            ui.add_space(4.0);
            let parsed_plan = parse_split_dialog_mode(dialog).and_then(|mode| {
                compute_part_plan(dialog.file_size, mode)
                    .map(|(part_size, count)| (mode, part_size, count))
                    .map_err(|e| e.to_string())
            });
            match &parsed_plan {
                Ok((_, part_size, count)) => {
                    ui.colored_label(
                        text_gray(),
                        tr!(
                            "Preview: {} part(s), up to {} each + .crc file",
                            count,
                            format_size(*part_size)
                        ),
                    );
                }
                Err(msg) => {
                    ui.colored_label(error_red(), msg);
                }
            }

            ui.add_space(4.0);
            skin::checkbox(
                ui,
                &mut dialog.overwrite,
                tr!("Overwrite existing output files"),
            );

            if let Some(err) = &dialog.error {
                ui.colored_label(error_red(), err);
            }

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if skin::button_tone(ui, tr!("Split"), Tone::Blue).clicked() {
                    let trimmed_dir = dialog.dest_dir.trim();
                    if trimmed_dir.is_empty() {
                        dialog.error = Some(tr!("Output folder cannot be empty.").to_string());
                    } else {
                        match parsed_plan {
                            Ok((mode, _, _)) => {
                                let dest_dir = resolve_typed_path(&dialog.base_dir, trimmed_dir);
                                outcome = Outcome::SplitFile {
                                    panel: dialog.panel,
                                    source: dialog.source.clone(),
                                    dest_dir,
                                    mode,
                                    overwrite: dialog.overwrite,
                                };
                            }
                            Err(msg) => {
                                dialog.error = Some(msg);
                            }
                        }
                    }
                }
                if skin::button_tone(ui, tr!("Cancel"), Tone::Silver).clicked() {
                    outcome = Outcome::Close;
                }
            });
        });
    outcome
}

/// 繪製「合併檔案」對話框（顯示分片摘要、`.crc` 資訊與輸出檔案路徑）。
fn render_combine_dialog(ctx: &egui::Context, dialog: &mut CombineDialog) -> Outcome {
    let mut outcome = Outcome::Keep;
    egui::Window::new(tr!("Combine Files"))
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(560.0)
        .show(ctx, |ui| {
            ui.label(tr!(
                "Combine {} part(s) (total {}):",
                dialog.plan.parts.len(),
                format_size(dialog.plan.total_bytes)
            ));
            for part in dialog.plan.parts.iter().take(4) {
                let name = part
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| display_path(part));
                ui.label(format!("  - {name}"));
            }
            if dialog.plan.parts.len() > 4 {
                ui.label(tr!("  ... and {} more", dialog.plan.parts.len() - 4));
            }

            ui.add_space(4.0);
            if let Some(meta) = &dialog.plan.crc {
                ui.colored_label(
                    Color32::from_rgb(30, 130, 60),
                    tr!(
                        "CRC file found: '{}' ({}, CRC-32 {})",
                        &meta.filename,
                        format_size(meta.size),
                        format!("{:08X}", meta.crc32)
                    ),
                );
            } else {
                ui.colored_label(
                    Color32::from_rgb(180, 100, 0),
                    tr!("No .crc file found; files will be combined without CRC-32 verification."),
                );
            }

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let lbl = ui.label(tr!("Output file:"));
                if skin::field(
                    ui,
                    egui::TextEdit::singleline(&mut dialog.dest_file)
                        .desired_width(420.0)
                        .font(TextStyle::Monospace),
                )
                .labelled_by(lbl.id)
                .changed()
                {
                    dialog.error = None;
                    dialog.target_exists =
                        resolve_typed_path(&dialog.base_dir, &dialog.dest_file).exists();
                }
            });

            if dialog.target_exists && !dialog.overwrite {
                ui.colored_label(
                    Color32::from_rgb(180, 100, 0),
                    tr!("Target file already exists; enable overwrite or choose another name."),
                );
            }

            ui.add_space(4.0);
            skin::checkbox(
                ui,
                &mut dialog.overwrite,
                tr!("Overwrite existing output file"),
            );

            if let Some(err) = &dialog.error {
                ui.colored_label(error_red(), err);
            }

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if skin::button_tone(ui, tr!("Combine"), Tone::Blue).clicked() {
                    let trimmed = dialog.dest_file.trim();
                    if trimmed.is_empty() {
                        dialog.error = Some(tr!("Output file path cannot be empty.").to_string());
                    } else {
                        let dest_file = resolve_typed_path(&dialog.base_dir, trimmed);
                        outcome = Outcome::CombineFiles {
                            panel: dialog.panel,
                            plan: dialog.plan.clone(),
                            dest_file,
                            overwrite: dialog.overwrite,
                        };
                    }
                }
                if skin::button_tone(ui, tr!("Cancel"), Tone::Silver).clicked() {
                    outcome = Outcome::Close;
                }
            });
        });
    outcome
}

fn render_finder_dialog(ctx: &egui::Context, dialog: &mut FinderDialog) -> Outcome {
    let mut finished: Option<Result<SearchResult, String>> = None;
    if let Some(running) = &dialog.running {
        loop {
            match running.receiver.try_recv() {
                Ok(FinderEvent::Progress(p)) => dialog.stats = p,
                Ok(FinderEvent::Finished(result)) => {
                    finished = Some(result);
                    break;
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    finished = Some(Err(tr!("Search worker ended unexpectedly").to_string()));
                    break;
                }
            }
        }
    }
    if let Some(result) = finished {
        dialog.running = None;
        match result {
            Ok(result) => {
                dialog.results = result.matches;
                dialog.truncated = result.truncated;
                dialog.cancelled = result.cancelled;
                dialog.stats = SearchProgress {
                    dirs_scanned: result.dirs_scanned,
                    files_scanned: result.files_scanned,
                    matches: dialog.results.len() as u64,
                    current_dir: String::new(),
                };
                dialog.selected = if dialog.results.is_empty() {
                    None
                } else {
                    Some(0)
                };
                dialog.finished = true;
            }
            Err(err) => {
                dialog.error = Some(err);
                dialog.finished = true;
            }
        }
    }
    if dialog.running.is_some() {
        ctx.request_repaint_after(Duration::from_millis(100));
    }

    let mut outcome = Outcome::Keep;
    egui::Window::new(tr!("Find Files"))
        .collapsible(false)
        .resizable(true)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_size([820.0, 600.0])
        .show(ctx, |ui| {
            let running = dialog.running.is_some();
            let mut start_requested = false;
            let mut cancel_requested = false;
            ui.horizontal(|ui| {
                if skin::button_tone(
                    ui,
                    tr!("General"),
                    if dialog.tab == FinderTab::General {
                        Tone::Blue
                    } else {
                        Tone::Silver
                    },
                )
                .clicked()
                {
                    dialog.tab = FinderTab::General;
                }
                if skin::button_tone(
                    ui,
                    tr!("Advanced"),
                    if dialog.tab == FinderTab::Advanced {
                        Tone::Blue
                    } else {
                        Tone::Silver
                    },
                )
                .clicked()
                {
                    dialog.tab = FinderTab::Advanced;
                }
                if dialog.advanced.is_active() {
                    ui.label(
                        RichText::new(tr!("(advanced filters active)"))
                            .small()
                            .color(text_gray()),
                    );
                    if skin::enabled_button(ui, !running, tr!("Clear advanced"), Tone::Silver)
                        .clicked()
                    {
                        dialog.advanced = FinderAdvanced::default();
                    }
                }
            });
            ui.add_space(4.0);
            ui.add_enabled_ui(!running, |ui| match dialog.tab {
                FinderTab::General => {
                    egui::Grid::new("finder_fields")
                        .num_columns(2)
                        .spacing([8.0, 4.0])
                        .show(ui, |ui| {
                            ui.label(tr!("Search in"));
                            skin::field(
                                ui,
                                egui::TextEdit::singleline(&mut dialog.root)
                                    .desired_width(520.0)
                                    .font(TextStyle::Monospace),
                            );
                            ui.end_row();
                            ui.label(tr!("File mask"));
                            skin::field(
                                ui,
                                egui::TextEdit::singleline(&mut dialog.mask)
                                    .desired_width(300.0)
                                    .font(TextStyle::Monospace),
                            );
                            ui.end_row();
                            ui.label(tr!("Containing text"));
                            skin::field(
                                ui,
                                egui::TextEdit::singleline(&mut dialog.contains)
                                    .desired_width(420.0)
                                    .font(TextStyle::Monospace),
                            );
                            ui.end_row();
                            ui.label(tr!("Options"));
                            ui.horizontal(|ui| {
                                skin::checkbox(
                                    ui,
                                    &mut dialog.case_sensitive,
                                    tr!("Case sensitive"),
                                );
                                skin::checkbox(
                                    ui,
                                    &mut dialog.include_subdirs,
                                    tr!("Include subfolders"),
                                );
                            });
                            ui.end_row();
                        });
                }
                FinderTab::Advanced => {
                    let adv = &mut dialog.advanced;
                    egui::Grid::new("finder_advanced_fields")
                        .num_columns(2)
                        .spacing([8.0, 6.0])
                        .show(ui, |ui| {
                            skin::checkbox(ui, &mut adv.use_date_range, tr!("Date between"));
                            ui.add_enabled_ui(adv.use_date_range, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(tr!("From"));
                                    skin::field(
                                        ui,
                                        egui::TextEdit::singleline(&mut adv.date_from)
                                            .desired_width(110.0)
                                            .hint_text("YYYY-MM-DD")
                                            .font(TextStyle::Monospace),
                                    );
                                    ui.label(tr!("To"));
                                    skin::field(
                                        ui,
                                        egui::TextEdit::singleline(&mut adv.date_to)
                                            .desired_width(110.0)
                                            .hint_text("YYYY-MM-DD")
                                            .font(TextStyle::Monospace),
                                    );
                                });
                            });
                            ui.end_row();

                            skin::checkbox(ui, &mut adv.use_not_older, tr!("Not older than"));
                            ui.add_enabled_ui(adv.use_not_older, |ui| {
                                ui.horizontal(|ui| {
                                    skin::field(
                                        ui,
                                        egui::TextEdit::singleline(&mut adv.not_older_value)
                                            .desired_width(72.0)
                                            .font(TextStyle::Monospace),
                                    );
                                    egui::ComboBox::from_id_salt("finder_age_unit")
                                        .selected_text(adv.not_older_unit.label())
                                        .width(110.0)
                                        .show_ui(ui, |ui| {
                                            for unit in AgeUnit::ALL {
                                                ui.selectable_value(
                                                    &mut adv.not_older_unit,
                                                    unit,
                                                    unit.label(),
                                                );
                                            }
                                        });
                                });
                            });
                            ui.end_row();

                            skin::checkbox(ui, &mut adv.use_size, tr!("File size"));
                            ui.add_enabled_ui(adv.use_size, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(tr!("Min"));
                                    skin::field(
                                        ui,
                                        egui::TextEdit::singleline(&mut adv.min_size)
                                            .desired_width(80.0)
                                            .font(TextStyle::Monospace),
                                    );
                                    egui::ComboBox::from_id_salt("finder_min_size_unit")
                                        .selected_text(adv.min_size_unit.label())
                                        .width(56.0)
                                        .show_ui(ui, |ui| {
                                            for unit in SizeUnit::ALL {
                                                ui.selectable_value(
                                                    &mut adv.min_size_unit,
                                                    unit,
                                                    unit.label(),
                                                );
                                            }
                                        });
                                    ui.add_space(6.0);
                                    ui.label(tr!("Max"));
                                    skin::field(
                                        ui,
                                        egui::TextEdit::singleline(&mut adv.max_size)
                                            .desired_width(80.0)
                                            .font(TextStyle::Monospace),
                                    );
                                    egui::ComboBox::from_id_salt("finder_max_size_unit")
                                        .selected_text(adv.max_size_unit.label())
                                        .width(56.0)
                                        .show_ui(ui, |ui| {
                                            for unit in SizeUnit::ALL {
                                                ui.selectable_value(
                                                    &mut adv.max_size_unit,
                                                    unit,
                                                    unit.label(),
                                                );
                                            }
                                        });
                                });
                            });
                            ui.end_row();

                            skin::checkbox(ui, &mut adv.use_attributes, tr!("Attributes"));
                            ui.add_enabled_ui(adv.use_attributes, |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    render_attr_toggle(
                                        ui,
                                        tr!("Directory"),
                                        &mut adv.attributes.directory,
                                    );
                                    render_attr_toggle(
                                        ui,
                                        tr!("Hidden"),
                                        &mut adv.attributes.hidden,
                                    );
                                    render_attr_toggle(
                                        ui,
                                        tr!("Read-only"),
                                        &mut adv.attributes.readonly,
                                    );
                                    render_attr_toggle(
                                        ui,
                                        tr!("Archive"),
                                        &mut adv.attributes.archive,
                                    );
                                    render_attr_toggle(
                                        ui,
                                        tr!("System"),
                                        &mut adv.attributes.system,
                                    );
                                });
                            });
                            ui.end_row();
                        });
                }
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if skin::enabled_button(ui, !running, tr!("Search"), Tone::Blue)
                    .on_hover_text(tr!("Finds at most 5000 matches"))
                    .clicked()
                {
                    start_requested = true;
                }
                if skin::enabled_button(ui, running, tr!("Cancel search"), Tone::Silver).clicked() {
                    cancel_requested = true;
                }
                if skin::button(ui, tr!("Close")).clicked() {
                    if let Some(running) = &dialog.running {
                        running.cancel.store(true, Ordering::Relaxed);
                    }
                    outcome = Outcome::Close;
                }
            });
            if cancel_requested && let Some(running) = &dialog.running {
                running.cancel.store(true, Ordering::Relaxed);
            }
            if start_requested {
                start_finder_search(ctx, dialog);
            }
            if let Some(err) = &dialog.error {
                ui.colored_label(error_red(), err);
            }
            if dialog.running.is_some() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(tr!(
                        "Searching: {} folder(s), {} file(s), {} match(es)",
                        dialog.stats.dirs_scanned,
                        dialog.stats.files_scanned,
                        dialog.stats.matches
                    ));
                });
                if !dialog.stats.current_dir.is_empty() {
                    ui.add(
                        egui::Label::new(
                            RichText::new(&dialog.stats.current_dir)
                                .small()
                                .color(text_gray()),
                        )
                        .truncate(),
                    );
                }
            } else if dialog.finished && dialog.error.is_none() {
                ui.label(tr!(
                    "Found {} match(es){}",
                    dialog.results.len(),
                    if dialog.truncated {
                        tr!(" (result limit reached)")
                    } else {
                        ""
                    }
                ));
                if dialog.cancelled {
                    ui.colored_label(error_red(), tr!("Search cancelled - partial results."));
                }
            }
            ui.separator();
            let mut clicked_idx: Option<usize> = None;
            let mut activated: Option<(usize, PathBuf, bool)> = None;
            // 最多 5000 筆：只繪製可見的列（列高與 skin::selectable_row 相同）。
            let row_height = {
                let font = TextStyle::Monospace.resolve(ui.style());
                (ui.fonts_mut(|f| f.row_height(&font)) + 5.0).max(20.0)
                    + ui.spacing().item_spacing.y
            };
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .max_height(220.0)
                .show_rows(ui, row_height, dialog.results.len(), |ui, rows| {
                    for (idx, item) in dialog
                        .results
                        .iter()
                        .enumerate()
                        .skip(rows.start)
                        .take(rows.len())
                    {
                        let label = if item.is_dir {
                            tr!("[DIR] {}", display_path(&item.path))
                        } else if let Some(line) = item.line_number {
                            tr!(
                                "{}  ({} bytes) line {}: {}",
                                display_path(&item.path),
                                format_size(item.size),
                                line,
                                item.line_preview.as_deref().unwrap_or("")
                            )
                        } else {
                            format!("{}  ({})", display_path(&item.path), format_size(item.size))
                        };
                        let response =
                            skin::selectable_row(ui, dialog.selected == Some(idx), &label);
                        if response.clicked() {
                            clicked_idx = Some(idx);
                        }
                        if response.double_clicked() {
                            activated = Some((idx, item.path.clone(), item.is_dir));
                        }
                    }
                    if dialog.results.is_empty() && dialog.finished && !running {
                        ui.label(tr!("No matches."));
                    }
                });
            if let Some(idx) = clicked_idx {
                dialog.selected = Some(idx);
            }
            if let Some((idx, path, is_dir)) = activated {
                dialog.selected = Some(idx);
                outcome = Outcome::SearchGoTo {
                    panel: dialog.panel,
                    path,
                    is_dir,
                };
            }
            ui.separator();
            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width(), 56.0),
                Layout::top_down(Align::Min),
                |ui| {
                    let selected_item = dialog.selected.and_then(|idx| dialog.results.get(idx));
                    if let Some(item) = selected_item {
                        ui.add(
                            egui::Label::new(
                                RichText::new(tr!("Selected: {}", display_path(&item.path)))
                                    .small()
                                    .color(text_gray()),
                            )
                            .truncate(),
                        );
                    } else {
                        ui.label(
                            RichText::new(tr!("Run a search and select a result."))
                                .small()
                                .color(text_gray()),
                        );
                    }
                    ui.horizontal(|ui| {
                        let has_selected = selected_item.is_some();
                        let is_file = selected_item.map(|item| !item.is_dir).unwrap_or(false);
                        if skin::enabled_button(ui, has_selected, tr!("Go to folder"), Tone::Silver)
                            .clicked()
                            && let Some(item) = selected_item
                        {
                            outcome = Outcome::SearchGoTo {
                                panel: dialog.panel,
                                path: item.path.clone(),
                                is_dir: item.is_dir,
                            };
                        }
                        if skin::enabled_button(ui, is_file, tr!("View"), Tone::Silver).clicked()
                            && let Some(item) = selected_item
                        {
                            outcome = Outcome::SearchView {
                                path: item.path.clone(),
                            };
                        }
                        let can_feed = !running && !dialog.results.is_empty();
                        if skin::enabled_button(ui, can_feed, tr!("Feed to listbox"), Tone::Blue)
                            .clicked()
                        {
                            let root = resolve_typed_path(&dialog.base_dir, dialog.root.trim());
                            let mask = dialog.mask.trim();
                            let mask = if mask.is_empty() { "*.*" } else { mask };
                            let contains = dialog.contains.trim();
                            let query_label = if contains.is_empty() {
                                mask.to_string()
                            } else {
                                format!("{mask} | {contains}")
                            };
                            outcome = Outcome::SearchFeed {
                                panel: dialog.panel,
                                root,
                                query_label,
                                results: dialog.results.clone(),
                            };
                        }
                    });
                },
            );
        });
    outcome
}

fn file_display_label(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| display_path(path))
}

fn render_compare_dialog(ctx: &egui::Context, dialog: &mut CompareDialog) -> Outcome {
    let mut outcome = Outcome::Keep;
    let mut prev_clicked = false;
    let mut next_clicked = false;
    let mut options_changed = false;
    let scroll_to = dialog.scroll_to.take();
    let current_row = dialog.current_diff_row();
    let left_name = file_display_label(&dialog.left_path);
    let right_name = file_display_label(&dialog.right_path);
    let left_size = dialog.result.left_size;
    let right_size = dialog.result.right_size;

    egui::Window::new(tr!("Compare by content"))
        .collapsible(false)
        .resizable(true)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_size([920.0, 600.0])
        .show(ctx, |ui| {
            ui.set_min_height(540.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new(tr!("Left:")).strong());
                ui.add(
                    egui::Label::new(
                        RichText::new(format!(
                            "{} ({})",
                            left_name,
                            format_size(left_size)
                        ))
                        .monospace()
                        .size(12.0),
                    )
                    .truncate(),
                );
            });
            ui.horizontal(|ui| {
                ui.label(RichText::new(tr!("Right:")).strong());
                ui.add(
                    egui::Label::new(
                        RichText::new(format!(
                            "{} ({})",
                            right_name,
                            format_size(right_size)
                        ))
                        .monospace()
                        .size(12.0),
                    )
                    .truncate(),
                );
            });
            if skin::checkbox(
                ui,
                &mut dialog.ignore_whitespace,
                tr!("Ignore whitespace"),
            )
            .changed()
            {
                options_changed = true;
            }
            if let Some(err) = &dialog.error {
                ui.colored_label(error_red(), err);
            }
            ui.separator();
            let table_height = 380.0;
            match &dialog.result.kind {
                CompareKind::Identical => {
                    ui.colored_label(
                        Color32::from_rgb(0, 130, 0),
                        RichText::new(tr!("Files are identical.")).strong(),
                    );
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(
                            tr!("Both files have exactly the same bytes."),
                        )
                        .small()
                        .color(text_gray()),
                    );
                }
                CompareKind::Text {
                    rows,
                    diff_count,
                    format_only,
                    left_encoding,
                    right_encoding,
                    left_line_count,
                    right_line_count,
                } => {
                    if *format_only {
                        ui.label(if dialog.ignore_whitespace {
                            tr!("Text content is the same; files differ only in whitespace, encoding or line endings.")
                        } else {
                            tr!("Text content is the same; files differ only in encoding or line endings.")
                        });
                    } else {
                        ui.label(tr!(
                            "{} differing row(s) | left {} line(s), right {} line(s) | {} / {}", diff_count, left_line_count, right_line_count, left_encoding, right_encoding));
                    }
                    ui.add_space(3.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(ui.available_width(), table_height),
                        Layout::top_down(Align::Min),
                        |ui| {
                            let mut builder = TableBuilder::new(ui)
                                .id_salt("compare_table")
                                .striped(true)
                                .resizable(false)
                                .sense(egui::Sense::hover())
                                .cell_layout(Layout::left_to_right(Align::Center))
                                .column(Column::initial(42.0).clip(true))
                                .column(Column::remainder().at_least(160.0).clip(true))
                                .column(Column::initial(42.0).clip(true))
                                .column(Column::remainder().at_least(160.0).clip(true));
                            if let Some(target) = scroll_to {
                                builder = builder.scroll_to_row(target, Some(Align::Center));
                            }
                            builder
                                .header(20.0, |mut header| {
                                    header.col(|ui| {
                                        ui.add(egui::Label::new(
                                            RichText::new(tr!("Ln")).strong(),
                                        ));
                                    });
                                    header.col(|ui| {
                                        ui.add(egui::Label::new(
                                            RichText::new(tr!("Left")).strong(),
                                        ));
                                    });
                                    header.col(|ui| {
                                        ui.add(egui::Label::new(
                                            RichText::new(tr!("Ln")).strong(),
                                        ));
                                    });
                                    header.col(|ui| {
                                        ui.add(egui::Label::new(
                                            RichText::new(tr!("Right")).strong(),
                                        ));
                                    });
                                })
                                .body(|body| {
                                    body.rows(18.0, rows.len(), |mut row| {
                                        let idx = row.index();
                                        let diff_row: &DiffRow = &rows[idx];
                                        let is_current = Some(idx) == current_row;
                                        row.set_selected(is_current);
                                        let left_color = match diff_row.kind {
                                            RowKind::LeftOnly | RowKind::Changed => selected_red(),
                                            _ => text_black(),
                                        };
                                        let right_color = match diff_row.kind {
                                            RowKind::RightOnly | RowKind::Changed => {
                                                selected_red()
                                            }
                                            _ => text_black(),
                                        };
                                        row.col(|ui| {
                                            ui.add(egui::Label::new(
                                                RichText::new(
                                                    diff_row
                                                        .left_no
                                                        .map(|n| n.to_string())
                                                        .unwrap_or_default(),
                                                )
                                                .small()
                                                .monospace()
                                                .color(text_gray()),
                                            ));
                                        });
                                        row.col(|ui| {
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(&diff_row.left)
                                                        .monospace()
                                                        .size(12.0)
                                                        .color(left_color),
                                                )
                                                .truncate(),
                                            );
                                        });
                                        row.col(|ui| {
                                            ui.add(egui::Label::new(
                                                RichText::new(
                                                    diff_row
                                                        .right_no
                                                        .map(|n| n.to_string())
                                                        .unwrap_or_default(),
                                                )
                                                .small()
                                                .monospace()
                                                .color(text_gray()),
                                            ));
                                        });
                                        row.col(|ui| {
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(&diff_row.right)
                                                        .monospace()
                                                        .size(12.0)
                                                        .color(right_color),
                                                )
                                                .truncate(),
                                            );
                                        });
                                    });
                                });
                        },
                    );
                }
                CompareKind::Binary {
                    first_diff_offset,
                    left_size,
                    right_size,
                } => {
                    let first_text = match first_diff_offset {
                        Some(offset) => tr!("offset {} ({})", offset, format!("0x{offset:X}")),
                        None => tr!("unknown").to_string(),
                    };
                    let text = tr!(
                        "Binary files differ.\n\nLeft size:  {} bytes\nRight size: {} bytes\nFirst difference: {}", left_size, right_size, first_text);
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .max_height(table_height)
                        .show(ui, |ui| {
                            ui.add(egui::Label::new(
                                RichText::new(text).monospace().size(12.0),
                            ));
                        });
                }
                CompareKind::TooLarge {
                    left_size,
                    right_size,
                } => {
                    let text = tr!(
                        "Files differ, but they are too large for a line diff.\n\nLeft size:  {} bytes\nRight size: {} bytes\nLine diff limit: {} per file.\nOnly byte equality was checked.", left_size, right_size, format_size(crate::core::compare::MAX_DIFF_BYTES));
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .max_height(table_height)
                        .show(ui, |ui| {
                            ui.add(egui::Label::new(
                                RichText::new(text).monospace().size(12.0),
                            ));
                        });
                }
            }
            ui.separator();
            ui.horizontal(|ui| {
                let has_diff = !dialog.diff_rows.is_empty();
                if skin::enabled_button(ui, has_diff, tr!("Previous difference"), Tone::Silver)
                    .clicked()
                {
                    prev_clicked = true;
                }
                if skin::enabled_button(ui, has_diff, tr!("Next difference"), Tone::Silver)
                    .clicked()
                {
                    next_clicked = true;
                }
                if has_diff {
                    ui.label(tr!(
                        "Difference {} / {}", dialog.current_diff + 1, dialog.diff_rows.len()));
                }
                if skin::button(ui, tr!("Close")).clicked() {
                    outcome = Outcome::Close;
                }
            });
        });

    if options_changed {
        dialog.recompare();
    } else if prev_clicked {
        dialog.move_diff(-1);
    } else if next_clicked {
        dialog.move_diff(1);
    }
    outcome
}

fn sync_side_text(
    is_dir: bool,
    size: Option<u64>,
    modified: Option<std::time::SystemTime>,
) -> String {
    if is_dir {
        return tr!("Folder").to_string();
    }
    match size {
        Some(bytes) => match modified {
            Some(time) => {
                let dt = format_datetime(Some(time));
                let date = dt.get(..10).unwrap_or(&dt);
                format!("{}  {}", format_size(bytes), date)
            }
            None => format_size(bytes),
        },
        None => "--".to_string(),
    }
}

fn start_sync_scan(ctx: &egui::Context, dialog: &mut SyncDialog) {
    if let Some(old) = &dialog.running {
        old.cancel.store(true, Ordering::Relaxed);
    }
    let (tx, rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    dialog.running = Some(SyncScanRunning {
        receiver: rx,
        cancel: cancel.clone(),
    });
    dialog.items.clear();
    dialog.actions.clear();
    dialog.finished = false;
    dialog.cancelled = false;
    dialog.error = None;
    dialog.scanned_files = 0;
    dialog.scanned_dirs = 0;
    dialog.same_files = 0;
    dialog.progress = SyncProgress {
        phase: tr!("Scanning").to_string(),
        ..Default::default()
    };
    let left_root = dialog.left_root.clone();
    let right_root = dialog.right_root.clone();
    let options = SyncOptions {
        include_subdirs: dialog.include_subdirs,
        compare_content: dialog.compare_content,
    };
    let ctx = ctx.clone();
    thread::spawn(move || {
        let progress_tx = tx.clone();
        let repaint_ctx = ctx.clone();
        let mut last_emit = Instant::now() - Duration::from_secs(1);
        let mut callback = move |p: &SyncProgress| {
            if last_emit.elapsed() >= Duration::from_millis(80) {
                last_emit = Instant::now();
                let _ = progress_tx.send(SyncScanEvent::Progress(p.clone()));
                repaint_ctx.request_repaint();
            }
        };
        let result = scan_sync(&left_root, &right_root, options, &cancel, &mut callback)
            .map_err(|err| err.to_string());
        let _ = tx.send(SyncScanEvent::Finished(result));
        ctx.request_repaint();
    });
}

fn render_sync_dialog(ctx: &egui::Context, dialog: &mut SyncDialog) -> Outcome {
    let mut finished: Option<Result<SyncPlan, String>> = None;
    if let Some(running) = &dialog.running {
        loop {
            match running.receiver.try_recv() {
                Ok(SyncScanEvent::Progress(p)) => dialog.progress = p,
                Ok(SyncScanEvent::Finished(result)) => {
                    finished = Some(result);
                    break;
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    finished = Some(Err(tr!("Sync scan worker ended unexpectedly").to_string()));
                    break;
                }
            }
        }
    }
    if let Some(result) = finished {
        dialog.running = None;
        dialog.finished = true;
        match result {
            Ok(plan) => {
                dialog.cancelled = plan.cancelled;
                dialog.scanned_files = plan.scanned_files;
                dialog.scanned_dirs = plan.scanned_dirs;
                dialog.same_files = plan.same_files;
                dialog.items = plan.items;
                dialog.actions = dialog
                    .items
                    .iter()
                    .map(|item| item.suggested_action())
                    .collect();
                dialog.progress = SyncProgress {
                    phase: if dialog.cancelled {
                        tr!("Cancelled").to_string()
                    } else {
                        tr!("Done").to_string()
                    },
                    current: String::new(),
                    dirs_scanned: dialog.scanned_dirs,
                    files_scanned: dialog.scanned_files,
                    differences: dialog.items.len() as u64,
                    skipped_links: plan.skipped_links,
                    unreadable_dirs: plan.unreadable_dirs,
                };
            }
            Err(err) => {
                dialog.error = Some(err);
                dialog.items.clear();
                dialog.actions.clear();
            }
        }
    }
    if dialog.running.is_none() && !dialog.finished && dialog.error.is_none() && !dialog.cancelled {
        start_sync_scan(ctx, dialog);
    }
    if dialog.running.is_some() {
        ctx.request_repaint_after(Duration::from_millis(100));
    }

    let mut outcome = Outcome::Keep;
    let mut rescan_requested = false;
    let mut sync_clicked = false;
    let mut action_cycles: Vec<usize> = Vec::new();

    egui::Window::new(tr!("Synchronize directories"))
        .collapsible(false)
        .resizable(true)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_size([980.0, 620.0])
        .show(ctx, |ui| {
            ui.set_min_height(560.0);
            let running = dialog.running.is_some();
            ui.horizontal(|ui| {
                ui.label(RichText::new(tr!("Left:")).strong());
                ui.add(
                    egui::Label::new(
                        RichText::new(display_path(&dialog.left_root))
                            .monospace()
                            .size(12.0),
                    )
                    .truncate(),
                );
            });
            ui.horizontal(|ui| {
                ui.label(RichText::new(tr!("Right:")).strong());
                ui.add(
                    egui::Label::new(
                        RichText::new(display_path(&dialog.right_root))
                            .monospace()
                            .size(12.0),
                    )
                    .truncate(),
                );
            });
            ui.add_space(2.0);
            ui.add_enabled_ui(!running, |ui| {
                ui.horizontal(|ui| {
                    if skin::checkbox(
                        ui,
                        &mut dialog.include_subdirs,
                        tr!("Include subdirectories"),
                    )
                    .changed()
                    {
                        rescan_requested = true;
                    }
                    if skin::checkbox(
                        ui,
                        &mut dialog.compare_content,
                        tr!("Compare file contents (slower)"),
                    )
                    .changed()
                    {
                        rescan_requested = true;
                    }
                    skin::checkbox(
                        ui,
                        &mut dialog.use_trash,
                        tr!("Delete to Recycle Bin / Trash"),
                    );
                });
            });
            ui.horizontal(|ui| {
                if skin::button(ui, tr!("Close")).clicked() {
                    if let Some(running) = &dialog.running {
                        running.cancel.store(true, Ordering::Relaxed);
                    }
                    outcome = Outcome::Close;
                }
                if skin::enabled_button(ui, !running, tr!("Rescan"), Tone::Silver).clicked() {
                    rescan_requested = true;
                }
                if skin::enabled_button(
                    ui,
                    dialog.finished && !running && !dialog.items.is_empty(),
                    tr!("Synchronize"),
                    Tone::Blue,
                )
                .clicked()
                {
                    sync_clicked = true;
                }
                if running {
                    if skin::button(ui, tr!("Cancel scan")).clicked()
                        && let Some(running) = &dialog.running
                    {
                        running.cancel.store(true, Ordering::Relaxed);
                    }
                    ui.spinner();
                    ui.label(tr!(
                        "Scanning: {} folder(s), {} file(s), {} difference(s)",
                        dialog.progress.dirs_scanned,
                        dialog.progress.files_scanned,
                        dialog.progress.differences
                    ));
                } else if dialog.finished {
                    ui.label(tr!(
                        "Scanned {} file(s) in {} folder(s): {} difference(s), {} identical",
                        dialog.scanned_files,
                        dialog.scanned_dirs,
                        dialog.items.len(),
                        dialog.same_files
                    ));
                }
            });
            let (links, unreadable) = (
                dialog.progress.skipped_links,
                dialog.progress.unreadable_dirs,
            );
            if dialog.finished && links + unreadable > 0 {
                ui.colored_label(
                    Color32::from_rgb(180, 100, 0),
                    tr!(
                        "Skipped: {} symbolic link(s), {} unreadable folder(s)",
                        links,
                        unreadable
                    ),
                );
            }
            if let Some(err) = &dialog.error {
                ui.colored_label(error_red(), err);
            }
            if dialog.finished && dialog.cancelled {
                ui.colored_label(error_red(), tr!("Scan cancelled."));
            }
            if running && !dialog.progress.current.is_empty() {
                ui.add(
                    egui::Label::new(
                        RichText::new(&dialog.progress.current)
                            .small()
                            .color(text_gray()),
                    )
                    .truncate(),
                );
            }
            ui.separator();
            let table_height = 360.0;
            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width(), table_height),
                Layout::top_down(Align::Min),
                |ui| {
                    if dialog.items.is_empty() {
                        if dialog.finished && dialog.cancelled {
                            ui.label(tr!("Scan cancelled - no comparison result."));
                        } else if dialog.finished && dialog.error.is_none() {
                            ui.label(tr!("No differences found."));
                        } else if dialog.error.is_some() {
                            ui.label(tr!("Scan failed."));
                        } else {
                            ui.label(tr!("Scanning folders..."));
                        }
                    } else {
                        let items = &dialog.items;
                        let actions = &dialog.actions;
                        let builder = TableBuilder::new(ui)
                            .id_salt("sync_table")
                            .striped(true)
                            .resizable(false)
                            .cell_layout(Layout::left_to_right(Align::Center))
                            .column(Column::remainder().at_least(160.0).clip(true))
                            .column(Column::initial(142.0).clip(true))
                            .column(Column::initial(142.0).clip(true))
                            .column(Column::initial(86.0).clip(true))
                            .column(Column::initial(96.0).clip(true));
                        builder
                            .header(20.0, |mut header| {
                                for label in [
                                    tr!("Relative path"),
                                    tr!("Left"),
                                    tr!("Right"),
                                    tr!("Status"),
                                    tr!("Action"),
                                ] {
                                    header.col(|ui| {
                                        ui.add(egui::Label::new(RichText::new(label).strong()));
                                    });
                                }
                            })
                            .body(|body| {
                                body.rows(20.0, items.len(), |mut row| {
                                    let idx = row.index();
                                    let item = &items[idx];
                                    row.col(|ui| {
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(if item.is_dir {
                                                    format!("{}/", item.relative_path)
                                                } else {
                                                    item.relative_path.clone()
                                                })
                                                .monospace()
                                                .size(12.0),
                                            )
                                            .truncate(),
                                        );
                                    });
                                    row.col(|ui| {
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(sync_side_text(
                                                    item.is_dir && item.left_path.is_some(),
                                                    item.left_size,
                                                    item.left_modified,
                                                ))
                                                .small(),
                                            )
                                            .truncate(),
                                        );
                                    });
                                    row.col(|ui| {
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(sync_side_text(
                                                    item.is_dir && item.right_path.is_some(),
                                                    item.right_size,
                                                    item.right_modified,
                                                ))
                                                .small(),
                                            )
                                            .truncate(),
                                        );
                                    });
                                    row.col(|ui| {
                                        let color = match item.status {
                                            SyncStatus::Different => selected_red(),
                                            _ => accent_blue(),
                                        };
                                        ui.label(
                                            RichText::new(item.status.label()).small().color(color),
                                        );
                                    });
                                    row.col(|ui| {
                                        let action =
                                            actions.get(idx).copied().unwrap_or(SyncAction::Skip);
                                        if skin::button(ui, action.label()).clicked() {
                                            action_cycles.push(idx);
                                        }
                                    });
                                });
                            });
                    }
                },
            );
        });

    if rescan_requested && !matches!(outcome, Outcome::Close) {
        start_sync_scan(ctx, dialog);
        return outcome;
    }
    for idx in action_cycles {
        if let (Some(item), Some(action)) = (dialog.items.get(idx), dialog.actions.get(idx)) {
            let next = item.next_action(*action);
            if let Some(slot) = dialog.actions.get_mut(idx) {
                *slot = next;
            }
        }
    }
    if sync_clicked && !matches!(outcome, Outcome::Close) {
        let tasks: Vec<SyncTask> = dialog
            .items
            .iter()
            .zip(dialog.actions.iter())
            .filter(|(_, action)| **action != SyncAction::Skip)
            .map(|(item, action)| item.to_task(*action))
            .collect();
        if !tasks.is_empty() {
            outcome = Outcome::Sync {
                left_root: dialog.left_root.clone(),
                right_root: dialog.right_root.clone(),
                tasks,
                use_trash: dialog.use_trash,
            };
        }
    }
    outcome
}

fn render_message_dialog(ctx: &egui::Context, dialog: &mut MessageDialog) -> Outcome {
    let mut outcome = Outcome::Keep;
    egui::Window::new(&dialog.title)
        .collapsible(false)
        .resizable(true)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(520.0)
        .default_height(260.0)
        .show(ctx, |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .max_height(420.0)
                .show(ui, |ui| {
                    ui.add(egui::Label::new(
                        RichText::new(&dialog.text).monospace().size(12.0),
                    ));
                });
            ui.separator();
            ui.horizontal(|ui| {
                if skin::button_tone(ui, tr!("OK"), Tone::Blue).clicked() {
                    outcome = Outcome::Close;
                }
            });
        });
    if ctx.input(|i| i.key_pressed(Key::Enter)) {
        return Outcome::Close;
    }
    outcome
}

/// 委派給 `crate::settings_ui` 繪製七大分頁設定畫面，並將結果轉回 `Outcome`。
fn render_settings_dialog(
    ctx: &egui::Context,
    dialog: &mut SettingsDialog,
    icons: &mut IconSet,
) -> Outcome {
    match render_settings_ui(
        ctx,
        dialog,
        icons,
        apply_pending_settings,
        restore_original_settings,
    ) {
        SettingsOutcome::Keep => Outcome::Keep,
        SettingsOutcome::Cancel => Outcome::Close,
        SettingsOutcome::Save(save) => Outcome::Settings(save),
    }
}

/// 即時更新視窗與 Dock 的應用程式圖示。
fn apply_app_icon(ctx: &egui::Context, style: AppIconStyle) {
    let icon = Arc::new(icons::app_icon_data(style, 256));
    ctx.send_viewport_cmd(egui::ViewportCommand::Icon(Some(icon)));
}

/// 把一組顯示設定套用到 egui（字型 + 配色 + 圖示）。
fn apply_display_settings(
    ctx: &egui::Context,
    installed: &[FontEntry],
    settings: &DisplaySettings,
    icons: &mut IconSet,
    update_app_icon: bool,
) -> Result<(), String> {
    apply_font_settings(
        ctx,
        installed,
        &settings.family,
        settings.size,
        settings.bold,
        settings.italic,
    )?;
    apply_appearance(
        ctx,
        settings.theme_mode,
        &settings.theme,
        &settings.dark_theme,
    );
    i18n::set_language(settings.language);
    icons.set_theme(ctx, settings.icon_theme);
    if update_app_icon {
        apply_app_icon(ctx, settings.app_icon);
    }
    Ok(())
}

/// 把設定畫面目前的選擇即時套用到 egui。
fn apply_pending_settings(ctx: &egui::Context, dialog: &mut SettingsDialog, icons: &mut IconSet) {
    let desired = dialog.settings.clone();
    if dialog.applied.as_ref() == Some(&desired) {
        return;
    }
    let app_icon_changed = dialog
        .applied
        .as_ref()
        .is_none_or(|prev| prev.app_icon != desired.app_icon);
    // 粗體／斜體：所選家族沒有對應字型檔時優雅退回並提示使用者。
    let family_trimmed = desired.family.trim();
    let style_missing = (desired.bold || desired.italic)
        && !family_trimmed.is_empty()
        && fonts::find_style_variant(&dialog.fonts, family_trimmed, desired.bold, desired.italic)
            .is_none();
    dialog.notice = if style_missing {
        match (desired.bold, desired.italic) {
            (true, true) => Some(tr!(
                "No bold italic face installed for {}; using closest available face.",
                family_trimmed
            )),
            (true, false) => Some(tr!(
                "No bold face installed for {}; using the regular face.",
                family_trimmed
            )),
            (false, true) => Some(tr!(
                "No italic face installed for {}; using the regular face.",
                family_trimmed
            )),
            (false, false) => None,
        }
    } else {
        None
    };

    if let Err(err) = apply_display_settings(ctx, &dialog.fonts, &desired, icons, app_icon_changed)
    {
        dialog.error = Some(err);
        return;
    }
    dialog.error = None;
    dialog.applied = Some(desired);
}

/// 還原開啟設定對話框前的設定（Cancel / Esc 使用）。
fn restore_original_settings(
    ctx: &egui::Context,
    dialog: &mut SettingsDialog,
    icons: &mut IconSet,
) {
    let original = dialog.original.clone();
    let app_icon_changed = dialog
        .applied
        .as_ref()
        .is_none_or(|prev| prev.app_icon != original.app_icon);
    let _ = apply_display_settings(ctx, &dialog.fonts, &original, icons, app_icon_changed);
    dialog.settings = original.clone();
    dialog.applied = Some(original);
    dialog.error = None;
    dialog.notice = None;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::config::DEFAULT_FONT_SIZE;

    #[test]
    fn parses_startup_arguments() {
        let s = StartupPaths::from_args([
            "C:/Windows".to_string(),
            "/L=D:/Work".to_string(),
            "/R=D:/Data".to_string(),
        ]);
        assert_eq!(s.left, Some(PathBuf::from("D:/Work")));
        assert_eq!(s.right, Some(PathBuf::from("D:/Data")));

        let s = StartupPaths::from_args(["left".to_string(), "right".to_string()]);
        assert_eq!(s.left, Some(PathBuf::from("left")));
        assert_eq!(s.right, Some(PathBuf::from("right")));

        let s = StartupPaths::from_args(["/N".to_string(), "only".to_string()]);
        assert_eq!(s.left, Some(PathBuf::from("only")));
        assert_eq!(s.right, None);
    }

    #[cfg(windows)]
    #[test]
    fn resolves_relative_and_quoted_paths() {
        let base = Path::new(r"C:\Work");
        assert_eq!(
            resolve_typed_path(base, "sub"),
            PathBuf::from(r"C:\Work\sub")
        );
        assert_eq!(
            resolve_typed_path(base, r#""C:\Other""#),
            PathBuf::from(r"C:\Other")
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn resolves_relative_and_quoted_paths() {
        let base = Path::new("/work");
        assert_eq!(resolve_typed_path(base, "sub"), PathBuf::from("/work/sub"));
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        assert_eq!(resolve_typed_path(base, "~"), home);
        assert_eq!(resolve_typed_path(base, "~/"), home);
        assert_eq!(resolve_typed_path(base, "~/docs"), home.join("docs"));
        assert_eq!(resolve_typed_path(base, "~x"), PathBuf::from("/work/~x"));
        assert_eq!(
            resolve_typed_path(base, r#""/other""#),
            PathBuf::from("/other")
        );
    }

    use egui_kittest::kittest::Queryable;

    fn temp_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "rscommander_ui_{}_{}_{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        // macOS 的暫存目錄 /var 是 /private/var 的符號連結；面板會 canonicalize。
        crate::panel::normalize_dir(&root).unwrap()
    }

    fn build_harness(
        root: &Path,
        left: &Path,
        right: &Path,
    ) -> egui_kittest::Harness<'static, App> {
        let startup = StartupPaths {
            left: Some(left.to_path_buf()),
            right: Some(right.to_path_buf()),
        };
        let config = root.join("test.ini");
        egui_kittest::Harness::builder()
            .with_size(egui::Vec2::new(1200.0, 760.0))
            .build_eframe(move |cc| App::new_with_config(&cc.egui_ctx, startup, Some(config)))
    }

    /// 右面板 Name 表頭的左緣 x 座標，代表左右面板分界位置。
    fn right_panel_x(h: &egui_kittest::Harness<'static, App>) -> f32 {
        h.query_all_by_label_contains("Name")
            .map(|n| n.rect().min.x)
            .fold(0.0_f32, f32::max)
    }

    fn drag_horizontally(h: &mut egui_kittest::Harness<'static, App>, from: egui::Pos2, dx: f32) {
        h.event(egui::Event::PointerMoved(from));
        h.step();
        h.event(egui::Event::PointerButton {
            pos: from,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Default::default(),
        });
        h.step();
        let to = from + egui::vec2(dx, 0.0);
        for k in 1..=10 {
            h.event(egui::Event::PointerMoved(
                from + egui::vec2(dx * k as f32 / 10.0, 0.0),
            ));
            h.step();
        }
        h.event(egui::Event::PointerButton {
            pos: to,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Default::default(),
        });
        for _ in 0..4 {
            h.step();
        }
    }

    #[test]
    fn widening_columns_does_not_push_right_panel() {
        let root = temp_root("column_widen_panel");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        let mut harness = build_harness(&root, &left, &right);
        for _ in 0..4 {
            harness.step();
        }
        let before = right_panel_x(&harness);
        // 左面板的 Size 表頭左側即 Ext 欄右緣分隔線，往右拖寬 400px。
        let size_rect = harness
            .query_all_by_label_contains("Size")
            .map(|n| n.rect())
            .min_by(|a, b| a.min.x.total_cmp(&b.min.x))
            .unwrap();
        drag_horizontally(
            &mut harness,
            egui::pos2(size_rect.min.x - 3.0, size_rect.center().y),
            400.0,
        );
        assert_eq!(right_panel_x(&harness), before, "欄寬不應撐寬左面板");
        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn split_ratio_survives_window_shrink_and_grow() {
        let root = temp_root("split_ratio_resize");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        let mut harness = build_harness(&root, &left, &right);
        for _ in 0..4 {
            harness.step();
        }
        // 把分隔線從 600 拖到約 720（比例約 0.6）。
        let split = right_panel_x(&harness) - 6.0;
        drag_horizontally(&mut harness, egui::pos2(split, 400.0), 120.0);
        let dragged = right_panel_x(&harness);
        assert!(dragged > 700.0, "分隔線應已移動，實際 {dragged}");
        for width in [500.0, 1200.0] {
            harness.set_size(egui::Vec2::new(width, 760.0));
            for _ in 0..6 {
                harness.step();
            }
        }
        assert!(
            (right_panel_x(&harness) - dragged).abs() <= 2.0,
            "視窗縮小再放大後應回到原比例"
        );
        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn toolbar_height_is_stable_when_window_narrows() {
        let root = temp_root("toolbar_height_narrow");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        let mut harness = build_harness(&root, &left, &right);
        for _ in 0..4 {
            harness.step();
        }
        // 檔案清單表頭的 y 座標，代表頂部工具列的高度。
        let list_top = |h: &egui_kittest::Harness<'static, App>| {
            h.query_all_by_label_contains("Name")
                .map(|n| n.rect().min.y)
                .fold(f32::MAX, f32::min)
        };
        let wide = list_top(&harness);
        for width in [1000.0, 700.0, 500.0] {
            harness.set_size(egui::Vec2::new(width, 760.0));
            for _ in 0..3 {
                harness.step();
            }
            let settled = list_top(&harness);
            for _ in 0..10 {
                harness.step();
            }
            assert_eq!(
                list_top(&harness),
                settled,
                "寬度 {width} 時工具列不應逐幀長高"
            );
        }
        harness.set_size(egui::Vec2::new(1200.0, 760.0));
        for _ in 0..4 {
            harness.step();
        }
        assert_eq!(list_top(&harness), wide, "視窗放大後工具列應縮回");
        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn narrow_window_keeps_right_panel_inside() {
        let root = temp_root("narrow_window_right_panel");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        let mut harness = build_harness(&root, &left, &right);
        // 主視窗最小寬度為 760。
        harness.set_size(egui::Vec2::new(760.0, 760.0));
        for _ in 0..6 {
            harness.step();
        }
        let max_right = |label: &str| {
            harness
                .query_all_by_label_contains(label)
                .map(|n| n.rect().max.x)
                .fold(0.0_f32, f32::max)
        };
        assert!(max_right("Date") <= 760.0, "右面板日期欄不應超出視窗");
        assert!(max_right("View mode") <= 760.0, "右面板路徑列不應超出視窗");
        let split = right_panel_x(&harness);
        assert!(
            (split - 386.0).abs() <= 2.0,
            "左右面板應平分，實際分界 {split}"
        );
        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn left_panel_width_is_stable_across_frames() {
        let root = temp_root("panel_width_stable");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        let mut harness = build_harness(&root, &left, &right);
        for _ in 0..4 {
            harness.step();
        }
        let right_x = |h: &egui_kittest::Harness<'static, App>| {
            h.query_all_by_label_contains("Name")
                .map(|n| n.rect().min.x)
                .fold(0.0_f32, f32::max)
        };
        let before = right_x(&harness);
        for _ in 0..20 {
            harness.step();
        }
        assert_eq!(right_x(&harness), before, "左面板寬度不應逐幀增長");
        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn encrypted_zip_asks_password_for_view_and_extract() {
        let root = temp_root("encrypted_zip_ui");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        crate::core::archive::tests::write_encrypted_zip(&left.join("enc.zip"));
        // 解壓走另一個檔案，密碼不會因檢視時輸入過而直接沿用。
        std::fs::copy(left.join("enc.zip"), left.join("enc2.zip")).unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        let open = |harness: &mut egui_kittest::Harness<'static, App>, zip: &str| {
            let app = harness.state_mut();
            app.active = LEFT;
            app.open_archive_panel(LEFT, &left.join(zip), "");
            let tab = app.panels[LEFT].active_tab_mut();
            let idx = tab.entries.iter().position(|e| e.name == "aes.txt");
            tab.set_cursor(idx.expect("encrypted entry is listed"));
            harness.step();
        };

        open(&mut harness, "enc.zip");
        harness.key_press(Key::F3);
        harness.step();
        harness.step();
        assert!(harness.state().lister_windows.is_empty());
        let set_password =
            |harness: &mut egui_kittest::Harness<'static, App>, text: &str| match harness
                .state_mut()
                .modal
                .as_mut()
            {
                Some(Modal::ArchivePassword(dialog)) => dialog.password = text.into(),
                Some(Modal::Extract(dialog)) => {
                    assert!(dialog.ask_password);
                    dialog.password = text.into();
                }
                _ => panic!("password dialog expected"),
            };
        set_password(&mut harness, "nope");
        harness.key_press(Key::Enter);
        harness.step();
        harness.step();
        assert!(matches!(
            &harness.state().modal,
            Some(Modal::ArchivePassword(d)) if d.error.is_some()
        ));
        set_password(&mut harness, "secret");
        harness.key_press(Key::Enter);
        harness.step();
        harness.step();
        assert!(harness.state().modal.is_none());
        assert_eq!(harness.state().lister_windows.len(), 1);
        harness.state_mut().lister_windows.clear();

        open(&mut harness, "enc2.zip");
        harness.key_press(Key::F5);
        harness.step();
        harness.step();
        for (password, accepted) in [("", false), ("nope", false), ("secret", true)] {
            set_password(&mut harness, password);
            for _ in 0..3 {
                harness.step();
            }
            harness
                .get_by_role_and_label(egui::Role::Button, "Extract")
                .click();
            harness.step();
            harness.step();
            assert_eq!(
                !matches!(harness.state().modal, Some(Modal::Extract(_))),
                accepted,
                "{password}"
            );
        }
        wait_for_job(&mut harness);
        assert_eq!(
            std::fs::read(right.join("aes.txt")).unwrap(),
            b"aes content"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn encrypted_7z_list_asks_password_before_browse_and_extract() {
        let root = temp_root("encrypted_7z_ui");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        for name in ["a.7z", "b.7z", "c.7z"] {
            crate::core::archive::tests::write_encrypted_7z(&left.join(name), true);
        }
        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        let answer = |harness: &mut egui_kittest::Harness<'static, App>, text: &str| {
            match &mut harness.state_mut().modal {
                Some(Modal::ArchivePassword(dialog)) => dialog.password = text.into(),
                _ => panic!("password dialog expected"),
            }
            harness.key_press(Key::Enter);
            harness.step();
            harness.step();
        };

        // 直接瀏覽：錯誤密碼留在對話框，正確密碼進入封存。
        harness
            .state_mut()
            .open_archive_panel(LEFT, &left.join("a.7z"), "");
        harness.step();
        answer(&mut harness, "nope");
        assert!(matches!(
            &harness.state().modal,
            Some(Modal::ArchivePassword(d)) if d.error.is_some()
        ));
        assert!(harness.state().panels[LEFT].active_tab().archive.is_none());
        answer(&mut harness, "secret");
        assert!(harness.state().modal.is_none());
        let tab = harness.state().panels[LEFT].active_tab();
        assert!(tab.archive.is_some());
        assert!(tab.entries.iter().any(|e| e.name == "aes.txt"));

        // 新分頁：輸入密碼前不建立分頁。
        let tabs = harness.state().panels[RIGHT].tabs.len();
        harness
            .state_mut()
            .new_archive_tab_panel(RIGHT, &left.join("b.7z"), "", true);
        assert_eq!(harness.state().panels[RIGHT].tabs.len(), tabs);
        harness.step();
        answer(&mut harness, "secret");
        assert_eq!(harness.state().panels[RIGHT].tabs.len(), tabs + 1);
        assert!(harness.state().panels[RIGHT].active_tab().archive.is_some());

        // 解壓整個封存檔：先問密碼，再開解壓對話框，且不重複詢問。
        let app = harness.state_mut();
        app.active = LEFT;
        app.navigate_panel(LEFT, &left);
        let tab = app.panels[LEFT].active_tab_mut();
        let idx = tab.entries.iter().position(|e| e.name == "c.7z").unwrap();
        tab.set_cursor(idx);
        app.start_extract_zip_file(true);
        harness.step();
        answer(&mut harness, "secret");
        assert!(matches!(
            &harness.state().modal,
            Some(Modal::Extract(d)) if !d.ask_password && d.selections.len() == 3
        ));
        let _ = std::fs::remove_dir_all(&root);
    }

    fn wait_for_job(harness: &mut egui_kittest::Harness<'static, App>) {
        for _ in 0..200 {
            if harness.state().job.is_none() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
            harness.step();
        }
        panic!("background job did not finish in time");
    }

    #[test]
    fn clicking_file_name_moves_cursor_to_row() {
        let root = temp_root("click_name");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("a.txt"), b"a").unwrap();
        std::fs::write(left.join("b.txt"), b"b").unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        harness.step();
        harness.get_by_label("b.txt").click();
        harness.step();
        let tab = harness.state().panels[LEFT].active_tab();
        assert_eq!(tab.entries[tab.cursor].name, "b.txt");
    }

    #[test]
    fn command_click_toggles_non_contiguous_selection() {
        let root = temp_root("cmd_click");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        for name in ["a.txt", "b.txt", "c.txt"] {
            std::fs::write(left.join(name), b"x").unwrap();
        }
        let selected_names = |tab: &Tab| {
            let mut names: Vec<String> = tab
                .selected
                .iter()
                .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                .collect();
            names.sort();
            names
        };

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        harness.step();
        // 最後一列也要點得到（空白區背景感應範圍不可蓋住檔案列）。
        for name in ["a.txt", "c.txt"] {
            harness
                .get_by_label(name)
                .click_modifiers(egui::Modifiers::COMMAND);
            harness.run();
        }
        let tab = harness.state().panels[LEFT].active_tab();
        assert_eq!(selected_names(tab), ["a.txt", "c.txt"]);
        assert_eq!(tab.entries[tab.cursor].name, "c.txt");

        // 再次 Ctrl／Cmd 點擊取消選取。
        harness
            .get_by_label("a.txt")
            .click_modifiers(egui::Modifiers::COMMAND);
        harness.run();
        assert_eq!(
            selected_names(harness.state().panels[LEFT].active_tab()),
            ["c.txt"]
        );

        // 此時游標停在 a.txt，單擊 a.txt 觸發慢點預約後，Ctrl／Cmd 點擊必須立即取消預約。
        harness.get_by_label("a.txt").click();
        harness.step();
        assert!(harness.state().pending_inline_rename.is_some());
        harness
            .get_by_label("b.txt")
            .click_modifiers(egui::Modifiers::COMMAND);
        harness.run();
        assert!(harness.state().pending_inline_rename.is_none());
        assert_eq!(
            selected_names(harness.state().panels[LEFT].active_tab()),
            ["b.txt", "c.txt"]
        );

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn f5_copy_runs_as_background_job() {
        let root = temp_root("copy");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("a.txt"), b"hello").unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        let idx = harness.state().panels[LEFT]
            .active_tab()
            .entries
            .iter()
            .position(|e| e.name == "a.txt")
            .unwrap();
        harness.state_mut().panels[LEFT]
            .active_tab_mut()
            .set_cursor(idx);
        harness.key_press(Key::F5);
        harness.step();
        harness.step();
        assert!(matches!(
            harness.state().modal,
            Some(Modal::Transfer(TransferDialog {
                kind: TransferKind::Copy,
                ..
            }))
        ));
        harness
            .get_by_role_and_label(egui::Role::Button, "Copy")
            .click();
        harness.step();
        harness.step();
        wait_for_job(&mut harness);
        harness.step();
        assert_eq!(
            std::fs::read_to_string(right.join("a.txt")).unwrap(),
            "hello"
        );
        assert!(harness.state().status.contains("Copied"));
        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn shift_f5_copies_to_new_name_in_same_folder() {
        let root = temp_root("shiftf5");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("a.txt"), b"hello").unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        let idx = harness.state().panels[LEFT]
            .active_tab()
            .entries
            .iter()
            .position(|e| e.name == "a.txt")
            .unwrap();
        harness.state_mut().panels[LEFT]
            .active_tab_mut()
            .set_cursor(idx);
        // Shift+F5 應開啟同目錄複製改名對話框，預設新名稱為 "a - Copy.txt"。
        harness.key_press_modifiers(egui::Modifiers::SHIFT, Key::F5);
        harness.step();
        harness.step();
        match &harness.state().modal {
            Some(Modal::Transfer(dialog)) => {
                assert_eq!(dialog.kind, TransferKind::Copy);
                assert!(same_path(&dialog.base_dir, &left));
                assert_eq!(dialog.rename_to.as_deref(), Some("a - Copy.txt"));
            }
            _ => panic!("expected same-folder copy dialog"),
        }
        // 改成自訂新名稱後複製；原檔保留，另一面板不應出現檔案。
        if let Some(Modal::Transfer(dialog)) = harness.state_mut().modal.as_mut() {
            dialog.rename_to = Some("renamed.txt".to_string());
        }
        harness.step();
        harness
            .get_by_role_and_label(egui::Role::Button, "Copy")
            .click();
        harness.step();
        harness.step();
        wait_for_job(&mut harness);
        harness.step();
        assert_eq!(
            std::fs::read_to_string(left.join("renamed.txt")).unwrap(),
            "hello"
        );
        assert_eq!(
            std::fs::read_to_string(left.join("a.txt")).unwrap(),
            "hello"
        );
        assert!(!right.join("renamed.txt").exists());
        assert!(!right.join("a.txt").exists());
        assert!(harness.state().status.contains("Copied"));
        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn shift_f5_validates_new_name_and_handles_conflict() {
        let root = temp_root("shiftf5conflict");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("a.txt"), b"hello").unwrap();
        std::fs::write(left.join("existing.txt"), b"old").unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        let idx = harness.state().panels[LEFT]
            .active_tab()
            .entries
            .iter()
            .position(|e| e.name == "a.txt")
            .unwrap();
        harness.state_mut().panels[LEFT]
            .active_tab_mut()
            .set_cursor(idx);
        harness.key_press_modifiers(egui::Modifiers::SHIFT, Key::F5);
        harness.step();
        harness.step();

        // 與來源同名要拒絕，且不能進入衝突清單（不分大小寫的檔案系統上大小寫不同也算同名）。
        let same_name = if crate::core::platform::CASE_INSENSITIVE_FS {
            "A.txt"
        } else {
            "a.txt"
        };
        if let Some(Modal::Transfer(dialog)) = harness.state_mut().modal.as_mut() {
            dialog.rename_to = Some(same_name.to_string());
        }
        harness.step();
        harness
            .get_by_role_and_label(egui::Role::Button, "Copy")
            .click();
        harness.step();
        harness.step();
        match &harness.state().modal {
            Some(Modal::Transfer(dialog)) => {
                assert!(dialog.conflicts.is_none());
                let err = dialog.error.as_deref().unwrap_or("");
                assert!(err.contains("identical"), "unexpected error: {err}");
            }
            _ => panic!("expected same-folder copy dialog"),
        }

        // 非法檔名字元要拒絕。
        if let Some(Modal::Transfer(dialog)) = harness.state_mut().modal.as_mut() {
            dialog.rename_to = Some("bad:name.txt".to_string());
        }
        harness.step();
        harness
            .get_by_role_and_label(egui::Role::Button, "Copy")
            .click();
        harness.step();
        harness.step();
        match &harness.state().modal {
            Some(Modal::Transfer(dialog)) => {
                assert!(dialog.conflicts.is_none());
                let err = dialog.error.as_deref().unwrap_or("");
                assert!(err.contains("not allowed"), "unexpected error: {err}");
            }
            _ => panic!("expected same-folder copy dialog"),
        }

        // 目標已存在：顯示衝突清單，按 Overwrite all 後覆寫既有檔案。
        if let Some(Modal::Transfer(dialog)) = harness.state_mut().modal.as_mut() {
            dialog.rename_to = Some("existing.txt".to_string());
        }
        harness.step();
        harness
            .get_by_role_and_label(egui::Role::Button, "Copy")
            .click();
        harness.step();
        harness.step();
        // 衝突清單出現後視窗高度改變，多跑一幀讓按鈕版面穩定再點擊。
        harness.step();
        match &harness.state().modal {
            Some(Modal::Transfer(dialog)) => {
                let conflicts = dialog.conflicts.as_ref().expect("conflict list");
                assert_eq!(conflicts, &vec![left.join("existing.txt")]);
                assert_eq!(dialog.overwrite_flags, vec![true]);
            }
            _ => panic!("expected conflict list"),
        }
        // 光澤按鈕較高，視窗自動調整尺寸需要更多幀才穩定。
        for _ in 0..4 {
            harness.step();
        }
        harness
            .get_by_role_and_label(egui::Role::Button, "Overwrite all")
            .click();
        harness.step();
        harness.step();
        wait_for_job(&mut harness);
        harness.step();
        assert_eq!(
            std::fs::read_to_string(left.join("existing.txt")).unwrap(),
            "hello"
        );
        assert_eq!(
            std::fs::read_to_string(left.join("a.txt")).unwrap(),
            "hello"
        );
        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn shift_f5_multiple_selection_uses_folder_mode() {
        let root = temp_root("shiftf5multi");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("a.txt"), b"a").unwrap();
        std::fs::write(left.join("b.txt"), b"b").unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        harness.state_mut().panels[LEFT]
            .active_tab_mut()
            .select_by_mask("*.txt", true);
        harness.key_press_modifiers(egui::Modifiers::SHIFT, Key::F5);
        harness.step();
        harness.step();
        match &harness.state().modal {
            Some(Modal::Transfer(dialog)) => {
                assert_eq!(dialog.kind, TransferKind::Copy);
                // 多選時不是改名模式，目標欄位是資料夾（預設來源資料夾）。
                assert!(dialog.rename_to.is_none());
                assert!(same_path(&dialog.base_dir, &left));
                assert!(same_path(Path::new(&dialog.dest_dir), &left));
                assert_eq!(dialog.sources.len(), 2);
            }
            _ => panic!("expected folder-mode copy dialog"),
        }
        harness
            .get_by_role_and_label(egui::Role::Button, "Cancel")
            .click();
        harness.step();
        assert!(harness.state().modal.is_none());
        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn multi_rename_dialog_renames_selection() {
        let root = temp_root("mrename");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("Report_A.txt"), b"a").unwrap();
        std::fs::write(left.join("Report_B.txt"), b"b").unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        harness.state_mut().panels[LEFT]
            .active_tab_mut()
            .select_by_mask("*.txt", true);
        harness.key_press_modifiers(egui::Modifiers::CTRL, Key::M);
        harness.step();
        harness.step();
        {
            let app = harness.state_mut();
            match app.modal.as_mut() {
                Some(Modal::MultiRename(dialog)) => {
                    dialog.rules.pattern = "[N]_[C]".to_string();
                    dialog.rules.case_mode = CaseMode::Lower;
                    dialog.rules.counter_digits = 2;
                    dialog.dirty = true;
                }
                _ => panic!("expected multi-rename dialog"),
            }
        }
        harness.step();
        harness.step();
        harness
            .get_by_role_and_label(egui::Role::Button, "Rename")
            .click();
        harness.step();
        harness.step();
        assert!(
            left.join("report_a_01.txt").is_file(),
            "left contains: {:?}",
            std::fs::read_dir(&left)
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect::<Vec<_>>()
        );
        assert!(left.join("report_b_02.txt").is_file());
        assert!(!left.join("Report_A.txt").exists());
        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn cut_and_paste_moves_files_and_clears_clipboard() {
        let root = temp_root("paste");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        let src = left.join("move_me.txt");
        std::fs::write(&src, b"payload").unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        harness.state_mut().clipboard = Some(FileClipboard {
            paths: vec![src.clone()],
            cut: true,
            system: false,
        });
        harness.state_mut().active = RIGHT;
        harness.key_press_modifiers(egui::Modifiers::CTRL, Key::V);
        harness.step();
        harness.step();
        match &harness.state().modal {
            Some(Modal::Transfer(dialog)) => {
                assert_eq!(dialog.kind, TransferKind::Move);
                assert!(dialog.cut_after_success);
            }
            _ => panic!("expected move transfer dialog"),
        }
        harness
            .get_by_role_and_label(egui::Role::Button, "Move")
            .click();
        harness.step();
        harness.step();
        wait_for_job(&mut harness);
        harness.step();
        assert_eq!(
            std::fs::read_to_string(right.join("move_me.txt")).unwrap(),
            "payload"
        );
        assert!(!src.exists());
        assert!(harness.state().clipboard.is_none());
        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }
    #[test]
    fn copy_conflict_dialog_skips_unchecked_items() {
        let root = temp_root("conflict");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("a.txt"), b"newA").unwrap();
        std::fs::write(left.join("b.txt"), b"newB").unwrap();
        std::fs::write(right.join("a.txt"), b"oldA").unwrap();
        std::fs::write(right.join("b.txt"), b"oldB").unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        harness.state_mut().panels[LEFT]
            .active_tab_mut()
            .select_by_mask("*.txt", true);
        harness.key_press(Key::F5);
        harness.step();
        harness.step();
        harness
            .get_by_role_and_label(egui::Role::Button, "Copy")
            .click();
        harness.step();
        harness.step();
        {
            let app = harness.state();
            match &app.modal {
                Some(Modal::Transfer(dialog)) => {
                    let conflicts = dialog.conflicts.as_ref().expect("conflict list");
                    assert_eq!(conflicts.len(), 2);
                    assert_eq!(dialog.overwrite_flags, vec![true, true]);
                }
                _ => panic!("expected conflict stage"),
            }
        }
        // Uncheck the first conflict: skip a.txt but overwrite b.txt.
        if let Some(Modal::Transfer(dialog)) = harness.state_mut().modal.as_mut() {
            dialog.overwrite_flags[0] = false;
        }
        harness.step();
        harness
            .get_by_role_and_label(egui::Role::Button, "Apply choices")
            .click();
        harness.step();
        harness.step();
        wait_for_job(&mut harness);
        harness.step();
        assert_eq!(
            std::fs::read_to_string(right.join("a.txt")).unwrap(),
            "oldA"
        );
        assert_eq!(
            std::fs::read_to_string(right.join("b.txt")).unwrap(),
            "newB"
        );
        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn f6_moves_multiple_selected_items() {
        let root = temp_root("multimove");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("m1.txt"), b"1").unwrap();
        std::fs::write(left.join("m2.txt"), b"2").unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        harness.state_mut().panels[LEFT]
            .active_tab_mut()
            .select_by_mask("*.txt", true);
        harness.key_press(Key::F6);
        harness.step();
        harness.step();
        assert!(matches!(
            harness.state().modal,
            Some(Modal::Transfer(TransferDialog {
                kind: TransferKind::Move,
                ..
            }))
        ));
        harness
            .get_by_role_and_label(egui::Role::Button, "Move")
            .click();
        harness.step();
        harness.step();
        wait_for_job(&mut harness);
        harness.step();
        assert!(right.join("m1.txt").is_file());
        assert!(right.join("m2.txt").is_file());
        assert!(!left.join("m1.txt").exists());
        assert!(!left.join("m2.txt").exists());
        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }
    #[test]
    fn f6_single_item_offers_overwrite_and_merge() {
        let root = temp_root("singlemove");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(left.join("docs")).unwrap();
        std::fs::create_dir_all(right.join("docs")).unwrap();
        std::fs::write(left.join("a.txt"), b"new").unwrap();
        std::fs::write(right.join("a.txt"), b"old").unwrap();
        std::fs::write(left.join("docs").join("in.txt"), b"src").unwrap();
        std::fs::write(right.join("docs").join("keep.txt"), b"keep").unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        let set_cursor = |harness: &mut egui_kittest::Harness<'_, App>, name: &str| {
            let tab = harness.state_mut().panels[LEFT].active_tab_mut();
            let idx = tab.entries.iter().position(|e| e.name == name).unwrap();
            tab.set_cursor(idx);
        };

        // Same-name file: the dialog asks to overwrite instead of refusing.
        set_cursor(&mut harness, "a.txt");
        harness.key_press(Key::F6);
        harness.step();
        harness.step();
        harness
            .get_by_role_and_label(egui::Role::Button, "Move / Rename")
            .click();
        harness.step();
        harness.step();
        harness
            .get_by_role_and_label(egui::Role::Button, "Overwrite")
            .click();
        harness.step();
        harness.step();
        wait_for_job(&mut harness);
        harness.step();
        assert_eq!(std::fs::read(right.join("a.txt")).unwrap(), b"new");
        assert!(!left.join("a.txt").exists());

        // Same-name folder: switches to the conflict dialog and merges.
        set_cursor(&mut harness, "docs");
        harness.key_press(Key::F6);
        harness.step();
        harness.step();
        harness
            .get_by_role_and_label(egui::Role::Button, "Move / Rename")
            .click();
        harness.step();
        harness.step();
        assert!(matches!(
            harness.state().modal,
            Some(Modal::Transfer(TransferDialog {
                kind: TransferKind::Move,
                ..
            }))
        ));
        harness.step();
        harness
            .get_by_role_and_label(egui::Role::Button, "Move")
            .click();
        harness.step();
        harness.step();
        wait_for_job(&mut harness);
        harness.step();
        assert!(right.join("docs").join("in.txt").is_file());
        assert!(right.join("docs").join("keep.txt").is_file());
        assert!(!left.join("docs").exists());
        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn zip_archive_browse_extract_and_pack_via_ui() {
        use crate::core::archive::create_zip;
        let root = temp_root("zipui");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(left.join("folder")).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("folder").join("f.txt"), b"zipped").unwrap();
        let zip_path = left.join("test.zip");
        create_zip(&zip_path, &[left.join("folder")], true).unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        {
            let tab = harness.state_mut().panels[LEFT].active_tab_mut();
            let idx = tab
                .entries
                .iter()
                .position(|e| e.name == "test.zip")
                .unwrap();
            tab.set_cursor(idx);
        }
        harness.key_press(Key::Enter);
        harness.step();
        harness.step();
        {
            let tab = harness.state().panels[LEFT].active_tab();
            assert!(tab.is_archive());
            assert_eq!(tab.archive.as_ref().unwrap().inner_dir, "");
            let names: Vec<&str> = tab.entries.iter().map(|e| e.name.as_str()).collect();
            assert_eq!(names, vec!["..", "folder"]);
        }
        {
            let tab = harness.state_mut().panels[LEFT].active_tab_mut();
            let idx = tab.entries.iter().position(|e| e.name == "folder").unwrap();
            tab.set_cursor(idx);
        }
        harness.key_press(Key::Enter);
        harness.step();
        harness.step();
        {
            let tab = harness.state().panels[LEFT].active_tab();
            assert_eq!(tab.archive.as_ref().unwrap().inner_dir, "folder/");
        }
        harness.state_mut().panels[LEFT]
            .active_tab_mut()
            .select_by_mask("*.txt", true);
        harness.key_press(Key::F5);
        harness.step();
        harness.step();
        assert!(matches!(harness.state().modal, Some(Modal::Extract(_))));
        harness
            .get_by_role_and_label(egui::Role::Button, "Extract")
            .click();
        harness.step();
        harness.step();
        wait_for_job(&mut harness);
        harness.step();
        assert_eq!(
            std::fs::read_to_string(right.join("folder").join("f.txt")).unwrap(),
            "zipped"
        );
        assert!(harness.state().status.contains("Extracted"));

        // Pack a file with Alt+F5.
        harness.state_mut().active = LEFT;
        harness.state_mut().panels[LEFT]
            .active_tab_mut()
            .go_up(true, true)
            .unwrap();
        harness.step();
        harness.state_mut().panels[LEFT]
            .active_tab_mut()
            .go_up(true, true)
            .unwrap();
        harness.step();
        // Pack the zip file itself with Alt+F5.
        {
            let tab = harness.state_mut().panels[LEFT].active_tab_mut();
            let idx = tab
                .entries
                .iter()
                .position(|e| e.name == "test.zip")
                .unwrap();
            tab.set_cursor(idx);
        }
        harness.step();
        harness.key_press_modifiers(egui::Modifiers::ALT, Key::F5);
        harness.step();
        harness.step();
        assert!(matches!(
            harness.state().modal,
            Some(Modal::Pack(PackDialog { .. }))
        ));
        harness
            .get_by_role_and_label(egui::Role::Button, "Pack")
            .click();
        harness.step();
        harness.step();
        wait_for_job(&mut harness);
        harness.step();
        assert!(left.join("test.zip.zip").exists());
        assert!(harness.state().status.contains("Created ZIP"));
        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pack_dialog_creates_encrypted_zip() {
        let root = temp_root("pack_encrypted_zip");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("a.txt"), b"top secret").unwrap();
        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        let zip_path = right.join("enc.zip");
        harness.state_mut().modal = Some(Modal::Pack(PackDialog {
            panel: LEFT,
            sources: vec![left.join("a.txt")],
            base_dir: right.clone(),
            zip_path: display_path(&zip_path),
            format: PackFormat::Zip,
            compress: true,
            password: "secret".to_string(),
            error: None,
        }));
        for _ in 0..4 {
            harness.step();
        }
        harness.get_by_label_contains("file names stay visible");
        harness
            .get_by_role_and_label(egui::Role::Button, "Pack")
            .click();
        harness.step();
        harness.step();
        wait_for_job(&mut harness);
        let all = ["a.txt".to_string()];
        assert!(needs_archive_password(&zip_path, &all));
        assert!(accept_archive_password(&zip_path, &all, "secret").is_ok());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn quick_view_previews_text_and_image_and_toggles() {
        let root = temp_root("quickview");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("note.txt"), b"quick preview hello").unwrap();
        std::fs::write(
            left.join("readme.md"),
            "# Title\n\n```mermaid\nflowchart LR\n  A --> B\n```\n",
        )
        .unwrap();
        let img = image::RgbaImage::from_pixel(2, 2, image::Rgba([255, 0, 0, 255]));
        img.save(left.join("pixel.png")).unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        {
            let tab = harness.state_mut().panels[LEFT].active_tab_mut();
            let idx = tab
                .entries
                .iter()
                .position(|e| e.name == "note.txt")
                .unwrap();
            tab.set_cursor(idx);
        }
        harness.step();
        harness.key_press_modifiers(egui::Modifiers::CTRL, Key::Q);
        harness.step();
        harness.step();
        {
            let app = harness.state();
            let qv = app.quick_view.as_ref().expect("quick view state");
            assert_eq!(qv.source_panel, LEFT);
            assert_eq!(qv.target_panel, RIGHT);
            match &qv.preview {
                QuickPreview::Content(ViewerContent::Text { text, .. }) => {
                    assert!(text.contains("quick preview hello"));
                }
                _ => panic!("expected text preview"),
            }
        }
        // Move cursor to the PNG; preview should become an image.
        {
            let tab = harness.state_mut().panels[LEFT].active_tab_mut();
            let idx = tab
                .entries
                .iter()
                .position(|e| e.name == "pixel.png")
                .unwrap();
            tab.set_cursor(idx);
        }
        harness.step();
        harness.step();
        match &harness.state().quick_view.as_ref().unwrap().preview {
            QuickPreview::Image { width, height, .. } => {
                assert_eq!((*width, *height), (2, 2));
            }
            _ => panic!("expected image preview"),
        }
        // A Markdown file is rendered, Mermaid fences included.
        {
            let tab = harness.state_mut().panels[LEFT].active_tab_mut();
            let idx = tab
                .entries
                .iter()
                .position(|e| e.name == "readme.md")
                .unwrap();
            tab.set_cursor(idx);
        }
        harness.step();
        harness.step();
        assert!(matches!(
            &harness.state().quick_view.as_ref().unwrap().preview,
            QuickPreview::Markdown(_)
        ));
        // Ctrl+Q toggles Quick View off.
        harness.key_press_modifiers(egui::Modifiers::CTRL, Key::Q);
        harness.step();
        harness.step();
        assert!(harness.state().quick_view.is_none());
        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn f3_opens_independent_lister_window_with_mode_switch_search_and_reload() {
        use crate::lister::{ListerDoc, ListerMode};

        let root = temp_root("lister_f3");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        let alpha_path = left.join("alpha.txt");
        let beta_path = left.join("beta.bin");
        std::fs::write(&alpha_path, "first line\nHello World\nthird hello\n").unwrap();
        std::fs::write(&beta_path, [0u8, 1, 2, 3, 0x41, 0x42]).unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        {
            let tab = harness.state_mut().panels[LEFT].active_tab_mut();
            let idx = tab
                .entries
                .iter()
                .position(|e| e.name == "alpha.txt")
                .unwrap();
            tab.set_cursor(idx);
        }
        harness.step();

        // F3 開啟獨立 Lister 視窗（非 Modal，不阻斷主視窗）。
        harness.key_press(Key::F3);
        harness.step();
        harness.step();
        assert!(harness.state().modal.is_none());
        assert_eq!(harness.state().lister_windows.len(), 1);
        assert_eq!(harness.state().lister_windows[0].mode, ListerMode::Text);

        // 重複對同一檔案按 F3 應聚焦現有視窗而非重複開新視窗。
        harness.key_press(Key::F3);
        harness.step();
        assert_eq!(harness.state().lister_windows.len(), 1);

        // 切換 Hex 模式再切回 Text 模式。
        harness
            .get_by_role_and_label(egui::Role::Button, "Hex")
            .click();
        harness.step();
        harness.step();
        assert_eq!(harness.state().lister_windows[0].mode, ListerMode::Hex);
        match &harness.state().lister_windows[0].doc {
            ListerDoc::Loaded(loaded) => assert!(loaded.hex.is_some()),
            _ => panic!("expected loaded doc"),
        }

        harness
            .get_by_role_and_label(egui::Role::Button, "Text")
            .click();
        harness.step();
        harness.step();
        assert_eq!(harness.state().lister_windows[0].mode, ListerMode::Text);

        // 展開搜尋列並測試大小寫不敏感與區分大小寫搜尋＋循環跳轉。
        harness
            .get_by_role_and_label(egui::Role::Button, "Find")
            .click();
        harness.step();
        {
            let win = &mut harness.state_mut().lister_windows[0];
            win.find_query = "hello".to_string();
            win.step_search(true);
        }
        harness.step();
        assert_eq!(harness.state().lister_windows[0].find_matches, vec![1, 2]);
        assert_eq!(harness.state().lister_windows[0].find_current, Some(1));

        // 搜尋欄按 Enter 往前跳、Shift+Enter 往回跳，且皆保留焦點可連續操作。
        harness.key_press(Key::Enter);
        harness.step();
        assert_eq!(harness.state().lister_windows[0].find_current, Some(0));
        harness.key_press(Key::Enter);
        harness.step();
        assert_eq!(harness.state().lister_windows[0].find_current, Some(1));
        harness.key_press_modifiers(egui::Modifiers::SHIFT, Key::Enter);
        harness.step();
        assert_eq!(harness.state().lister_windows[0].find_current, Some(0));

        // 點擊 Aa 切換為區分大小寫，只剩第 2 行（"third hello"）符合。
        harness
            .get_by_role_and_label(egui::Role::Button, "Aa")
            .click();
        harness.step();
        assert_eq!(harness.state().lister_windows[0].find_matches, vec![2]);
        assert_eq!(harness.state().lister_windows[0].find_current, Some(0));

        // 檔案被外部修改後點 Reload，應讀到新內容並同步更新搜尋結果。
        std::fs::write(&alpha_path, "updated hello\nsecond hello\n").unwrap();
        harness
            .get_by_role_and_label(egui::Role::Button, "Reload")
            .click();
        harness.step();
        harness.step();
        assert_eq!(harness.state().lister_windows[0].find_matches, vec![0, 1]);

        // 關閉搜尋列後重新載入檔案，再點 Find 按鈕開啟時必須立即同步搜尋結果。
        harness
            .get_by_role_and_label(egui::Role::Button, "Find")
            .click();
        harness.step();
        assert!(!harness.state().lister_windows[0].find_open);
        std::fs::write(&alpha_path, "one\nhello again\nhello last\n").unwrap();
        harness
            .get_by_role_and_label(egui::Role::Button, "Reload")
            .click();
        harness.step();
        harness.step();
        harness
            .get_by_role_and_label(egui::Role::Button, "Find")
            .click();
        harness.step();
        assert!(harness.state().lister_windows[0].find_open);
        assert_eq!(harness.state().lister_windows[0].find_matches, vec![1, 2]);

        // 主視窗未被阻斷，可繼續開第二個二進位檔案的獨立 Lister 視窗（自動選 Hex）。
        {
            let tab = harness.state_mut().panels[LEFT].active_tab_mut();
            let idx = tab
                .entries
                .iter()
                .position(|e| e.name == "beta.bin")
                .unwrap();
            tab.set_cursor(idx);
        }
        harness.step();
        harness.key_press(Key::F3);
        harness.step();
        harness.step();
        assert_eq!(harness.state().lister_windows.len(), 2);
        assert_eq!(harness.state().lister_windows[1].mode, ListerMode::Hex);

        // 關閉第一個視窗只剩第二個，再點 Close 全部關閉。
        harness.state_mut().lister_windows.remove(0);
        harness.step();
        harness
            .get_by_role_and_label(egui::Role::Button, "Close")
            .click();
        harness.step();
        assert!(harness.state().lister_windows.is_empty());

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn quick_view_pop_out_creates_follow_cursor_window_and_tracks_selection() {
        use crate::lister::{ListerDoc, ListerMode};

        let root = temp_root("lister_popout");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("note.txt"), b"standalone quick view text").unwrap();
        std::fs::write(
            left.join("readme.md"),
            "# Heading\n\n```mermaid\nflowchart LR\n  A --> B\n```\n",
        )
        .unwrap();
        let img = image::RgbaImage::from_pixel(3, 4, image::Rgba([0, 200, 100, 255]));
        img.save(left.join("photo.png")).unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        {
            let tab = harness.state_mut().panels[LEFT].active_tab_mut();
            let idx = tab
                .entries
                .iter()
                .position(|e| e.name == "note.txt")
                .unwrap();
            tab.set_cursor(idx);
        }
        harness.step();

        // 先開內嵌 Quick View，再點 Pop out 彈出成獨立跟隨視窗。
        harness.key_press_modifiers(egui::Modifiers::CTRL, Key::Q);
        harness.step();
        harness.step();
        assert!(harness.state().quick_view.is_some());

        harness
            .get_by_role_and_label(egui::Role::Button, "Pop out")
            .click();
        harness.step();
        harness.step();
        assert!(harness.state().quick_view.is_none());
        assert_eq!(harness.state().lister_windows.len(), 1);
        assert!(harness.state().lister_windows[0].follow_cursor);
        assert_eq!(harness.state().lister_windows[0].mode, ListerMode::Text);

        // 主視窗游標移到圖片，獨立視窗應自動切換為圖片預覽。
        {
            let tab = harness.state_mut().panels[LEFT].active_tab_mut();
            let idx = tab
                .entries
                .iter()
                .position(|e| e.name == "photo.png")
                .unwrap();
            tab.set_cursor(idx);
        }
        harness.step();
        harness.step();
        assert_eq!(harness.state().lister_windows[0].mode, ListerMode::Preview);
        match &harness.state().lister_windows[0].doc {
            ListerDoc::Loaded(loaded) => {
                let img = loaded.image.as_ref().expect("image cache");
                assert_eq!((img.width, img.height), (3, 4));
            }
            _ => panic!("expected image doc"),
        }

        // 主視窗游標移到 Markdown，應自動渲染 Markdown＋Mermaid。
        {
            let tab = harness.state_mut().panels[LEFT].active_tab_mut();
            let idx = tab
                .entries
                .iter()
                .position(|e| e.name == "readme.md")
                .unwrap();
            tab.set_cursor(idx);
        }
        harness.step();
        harness.step();
        assert_eq!(harness.state().lister_windows[0].mode, ListerMode::Preview);
        match &harness.state().lister_windows[0].doc {
            ListerDoc::Loaded(loaded) => assert!(loaded.markdown.is_some()),
            _ => panic!("expected markdown doc"),
        }

        // 關閉 Follow cursor 鎖定目前檔案後，再移動主視窗游標不應改變視窗內容。
        harness
            .get_by_role_and_label(egui::Role::Button, "Follow cursor")
            .click();
        harness.step();
        assert!(!harness.state().lister_windows[0].follow_cursor);
        {
            let tab = harness.state_mut().panels[LEFT].active_tab_mut();
            let idx = tab
                .entries
                .iter()
                .position(|e| e.name == "note.txt")
                .unwrap();
            tab.set_cursor(idx);
        }
        harness.step();
        harness.step();
        assert!(
            harness.state().lister_windows[0]
                .title
                .contains("readme.md")
        );

        harness
            .get_by_role_and_label(egui::Role::Button, "Close")
            .click();
        harness.step();
        assert!(harness.state().lister_windows.is_empty());

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn quick_view_window_shortcut_opens_once_and_ctrl_q_closes_it() {
        let root = temp_root("quick_view_window");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("note.txt"), b"text").unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        let ctrl_shift = egui::Modifiers::CTRL | egui::Modifiers::SHIFT;

        // 不經內嵌 Quick View 直接開啟；重按只聚焦，不會開第二個。
        for _ in 0..2 {
            harness.key_press_modifiers(ctrl_shift, Key::Q);
            harness.step();
            harness.step();
            assert!(harness.state().quick_view.is_none());
            assert_eq!(harness.state().lister_windows.len(), 1);
            assert!(harness.state().lister_windows[0].follow_cursor);
        }

        // 鎖定檔案的 F3 視窗不受 Ctrl+Q 影響。
        harness.state_mut().open_lister_file(left.join("note.txt"));
        harness.key_press_modifiers(egui::Modifiers::CTRL, Key::Q);
        harness.step();
        assert!(harness.state().quick_view.is_none());
        assert_eq!(harness.state().lister_windows.len(), 1);
        assert!(!harness.state().lister_windows[0].follow_cursor);

        // 獨立視窗關閉後，Ctrl+Q 恢復為開啟內嵌 Quick View。
        harness.key_press_modifiers(egui::Modifiers::CTRL, Key::Q);
        harness.step();
        assert!(harness.state().quick_view.is_some());

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn f3_inside_zip_archive_opens_lister_for_text_and_image() {
        use crate::lister::{ListerDoc, ListerMode};
        use std::io::Write;

        let root = temp_root("lister_zip");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();

        let zip_path = left.join("bundle.zip");
        {
            let file = std::fs::File::create(&zip_path).unwrap();
            let mut writer = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default();
            writer.start_file("hello.txt", opts).unwrap();
            writer.write_all(b"inside zip hello\n").unwrap();

            let img = image::RgbaImage::from_pixel(4, 5, image::Rgba([255, 0, 128, 255]));
            let mut png_bytes = Vec::new();
            img.write_to(
                &mut std::io::Cursor::new(&mut png_bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
            writer.start_file("pic.png", opts).unwrap();
            writer.write_all(&png_bytes).unwrap();
            writer.finish().unwrap();
        }

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        harness.state_mut().open_archive_panel(LEFT, &zip_path, "");
        harness.step();

        // 在 ZIP 內對文字檔按 F3，開啟獨立 Lister 視窗並顯示 [zip] 標題。
        {
            let tab = harness.state_mut().panels[LEFT].active_tab_mut();
            let idx = tab
                .entries
                .iter()
                .position(|e| e.name == "hello.txt")
                .unwrap();
            tab.set_cursor(idx);
        }
        harness.key_press(Key::F3);
        harness.step();
        harness.step();
        assert_eq!(harness.state().lister_windows.len(), 1);
        assert!(harness.state().lister_windows[0].title.contains("[zip]"));
        match &harness.state().lister_windows[0].doc {
            ListerDoc::Loaded(loaded) => {
                let text = loaded.text.as_ref().expect("zip text cache");
                assert!(text.text.contains("inside zip hello"));
            }
            _ => panic!("expected loaded zip text"),
        }

        // 在 ZIP 內對圖片檔按 F3，直接預覽圖片。
        {
            let tab = harness.state_mut().panels[LEFT].active_tab_mut();
            let idx = tab
                .entries
                .iter()
                .position(|e| e.name == "pic.png")
                .unwrap();
            tab.set_cursor(idx);
        }
        harness.key_press(Key::F3);
        harness.step();
        harness.step();
        assert_eq!(harness.state().lister_windows.len(), 2);
        assert_eq!(harness.state().lister_windows[1].mode, ListerMode::Preview);
        match &harness.state().lister_windows[1].doc {
            ListerDoc::Loaded(loaded) => {
                let img = loaded.image.as_ref().expect("zip image cache");
                assert_eq!((img.width, img.height), (4, 5));
            }
            _ => panic!("expected loaded zip image"),
        }

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn find_files_ui_searches_content_and_goes_to_result() {
        let root = temp_root("finderui");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(left.join("docs").join("sub")).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(
            left.join("docs").join("note.txt"),
            b"first\nHello Needle world\n",
        )
        .unwrap();
        std::fs::write(left.join("docs").join("other.txt"), b"nothing\n").unwrap();
        std::fs::write(
            left.join("docs").join("sub").join("deep.txt"),
            b"needle again\n",
        )
        .unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        let find_hint = harness.state().keymap.hint(Command::FindFiles);
        harness
            .get_by_role_and_label(egui::Role::Button, &find_hint)
            .click();
        harness.step();
        harness.step();
        {
            let app = harness.state_mut();
            match app.modal.as_mut() {
                Some(Modal::Finder(dialog)) => {
                    dialog.mask = "*.txt".to_string();
                    dialog.contains = "needle".to_string();
                    dialog.include_subdirs = true;
                    dialog.case_sensitive = false;
                }
                _ => panic!("expected finder dialog"),
            }
        }
        harness.step();
        harness
            .get_by_role_and_label(egui::Role::Button, "Search")
            .click();
        harness.step();
        harness.step();
        for _ in 0..200 {
            let done = matches!(
                harness.state().modal,
                Some(Modal::Finder(FinderDialog { finished: true, .. }))
            );
            if done {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
            harness.step();
        }
        let count = match &harness.state().modal {
            Some(Modal::Finder(dialog)) => {
                assert!(dialog.finished);
                assert_eq!(dialog.results.len(), 2);
                assert_eq!(dialog.results[0].line_number, Some(2));
                assert!(
                    dialog.results[0]
                        .line_preview
                        .as_deref()
                        .unwrap()
                        .contains("Hello Needle")
                );
                dialog.results.len()
            }
            _ => panic!("finder dialog closed unexpectedly"),
        };
        assert_eq!(count, 2);
        let btn = harness.get_by_role_and_label(egui::Role::Button, "Go to folder");
        btn.click();
        harness.step();
        harness.step();
        assert!(harness.state().modal.is_none());
        {
            let tab = harness.state().panels[LEFT].active_tab();
            assert_eq!(tab.cursor_entry().unwrap().name, "note.txt");
            assert_eq!(tab.path, left.join("docs"));
        }
        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn compare_by_content_dialog_shows_diff_and_navigates() {
        let root = temp_root("compareui");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("a.txt"), b"alpha\nbeta\ngamma\ndelta\n").unwrap();
        std::fs::write(right.join("a.txt"), b"alpha\nBETA\ngamma\nDELTA\n").unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        for panel in [LEFT, RIGHT] {
            let tab = harness.state_mut().panels[panel].active_tab_mut();
            let idx = tab.entries.iter().position(|e| e.name == "a.txt").unwrap();
            tab.set_cursor(idx);
        }
        harness.step();
        let compare_hint = harness.state().keymap.hint(Command::Compare);
        harness
            .get_by_role_and_label(egui::Role::Button, &compare_hint)
            .click();
        harness.step();
        harness.step();
        {
            let app = harness.state();
            match &app.modal {
                Some(Modal::Compare(dialog)) => {
                    assert!(!dialog.result.is_identical());
                    match &dialog.result.kind {
                        CompareKind::Text {
                            diff_count, rows, ..
                        } => {
                            assert_eq!(*diff_count, 2);
                            assert_eq!(dialog.diff_rows.len(), 2);
                            assert!(
                                rows.iter()
                                    .any(|row| row.kind == RowKind::Changed && row.right == "BETA")
                            );
                        }
                        other => panic!("expected text comparison, got {other:?}"),
                    }
                    assert_eq!(dialog.current_diff, 0);
                }
                _ => panic!("expected compare dialog"),
            }
        }
        harness.step();
        harness
            .get_by_role_and_label(egui::Role::Button, "Next difference")
            .click();
        harness.step();
        harness.step();
        match &harness.state().modal {
            Some(Modal::Compare(dialog)) => assert_eq!(dialog.current_diff, 1),
            _ => panic!("compare dialog closed unexpectedly"),
        }
        harness
            .get_by_role_and_label(egui::Role::Button, "Close")
            .click();
        harness.step();
        harness.step();
        assert!(harness.state().modal.is_none());
        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn compare_by_content_reads_archive_entry_and_ignores_whitespace() {
        use std::io::Write;

        let root = temp_root("compare_zip");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        let zip_path = left.join("bundle.zip");
        let mut writer = zip::ZipWriter::new(std::fs::File::create(&zip_path).unwrap());
        writer
            .start_file("a.txt", zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(b"alpha\n  beta\n").unwrap();
        writer.finish().unwrap();
        std::fs::write(right.join("a.txt"), b"alpha\nbeta\n").unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        harness.state_mut().open_archive_panel(LEFT, &zip_path, "");
        harness.step();
        let tab = harness.state_mut().panels[LEFT].active_tab_mut();
        let idx = tab.entries.iter().position(|e| e.name == "a.txt").unwrap();
        tab.set_cursor(idx);
        harness.state_mut().active = LEFT;
        harness.state_mut().start_compare();
        harness.step();
        harness.step();
        let diff_rows = |app: &App| match &app.modal {
            Some(Modal::Compare(dialog)) => dialog.diff_rows.len(),
            _ => panic!("expected compare dialog"),
        };
        assert_eq!(diff_rows(harness.state()), 1);
        harness
            .get_by_role_and_label(egui::Role::CheckBox, "Ignore whitespace")
            .click();
        harness.step();
        harness.step();
        assert_eq!(diff_rows(harness.state()), 0);
        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn compare_by_content_multiple_selection_uses_first_two() {
        let root = temp_root("compare_multi");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("a.txt"), b"alpha\nbeta\n").unwrap();
        std::fs::write(left.join("b.txt"), b"alpha\nBETA\n").unwrap();
        std::fs::write(left.join("c.txt"), b"gamma\n").unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        // 面板顯示順序為 a.txt、b.txt、c.txt；刻意以不同順序選取，
        // 驗證「前兩個被選取的檔案」是以面板顯示順序決定。
        {
            let tab = harness.state_mut().panels[LEFT].active_tab_mut();
            for name in ["c.txt", "a.txt", "b.txt"] {
                let idx = tab.entries.iter().position(|e| e.name == name).unwrap();
                tab.toggle_select(idx);
            }
            assert_eq!(tab.selected_count(), 3);
        }
        assert_eq!(harness.state().active, LEFT);
        harness.step();
        let compare_hint = harness.state().keymap.hint(Command::Compare);
        harness
            .get_by_role_and_label(egui::Role::Button, &compare_hint)
            .click();
        harness.step();
        harness.step();
        match &harness.state().modal {
            Some(Modal::Compare(dialog)) => {
                // 同側多選：前兩個選取檔互相比較（都在左面板）。
                assert_eq!(dialog.left_path, left.join("a.txt"));
                assert_eq!(dialog.right_path, left.join("b.txt"));
                match &dialog.result.kind {
                    CompareKind::Text { diff_count, .. } => assert_eq!(*diff_count, 1),
                    other => panic!("expected text comparison, got {other:?}"),
                }
            }
            _ => panic!("expected compare dialog"),
        }
        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn compare_by_content_single_selection_uses_first_target_selection() {
        let root = temp_root("compare_target_multi");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("only.txt"), b"left\n").unwrap();
        // 右側同時有同名檔與兩個選取檔：應與第一個選取檔 first.txt 比較。
        std::fs::write(right.join("only.txt"), b"same name right\n").unwrap();
        std::fs::write(right.join("first.txt"), b"left\nchanged\n").unwrap();
        std::fs::write(right.join("second.txt"), b"second\n").unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        {
            let tab = harness.state_mut().panels[LEFT].active_tab_mut();
            let idx = tab
                .entries
                .iter()
                .position(|e| e.name == "only.txt")
                .unwrap();
            tab.toggle_select(idx);
        }
        {
            let tab = harness.state_mut().panels[RIGHT].active_tab_mut();
            for name in ["first.txt", "second.txt"] {
                let idx = tab.entries.iter().position(|e| e.name == name).unwrap();
                tab.toggle_select(idx);
            }
            assert_eq!(tab.selected_count(), 2);
        }
        assert_eq!(harness.state().active, LEFT);
        harness.step();
        let compare_hint = harness.state().keymap.hint(Command::Compare);
        harness
            .get_by_role_and_label(egui::Role::Button, &compare_hint)
            .click();
        harness.step();
        harness.step();
        match &harness.state().modal {
            Some(Modal::Compare(dialog)) => {
                assert_eq!(dialog.left_path, left.join("only.txt"));
                // 目標視窗多選時取第一個選取檔（first.txt），不是同名檔 only.txt。
                assert_eq!(dialog.right_path, right.join("first.txt"));
                assert_eq!(dialog.result.left_size, 5); // "left\n"
                assert_eq!(dialog.result.right_size, 13); // "left\nchanged\n"
            }
            _ => panic!("expected compare dialog"),
        }
        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn sync_dirs_dialog_scans_and_synchronizes_via_ui() {
        let root = temp_root("syncui");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(left.join("sub")).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("only_left.txt"), b"L").unwrap();
        std::fs::write(right.join("only_right.txt"), b"R").unwrap();
        std::fs::write(left.join("both.txt"), b"left content").unwrap();
        std::fs::write(right.join("both.txt"), b"right").unwrap();
        std::fs::write(left.join("delete_me.txt"), b"bye").unwrap();
        std::fs::write(left.join("sub").join("deep.txt"), b"deep").unwrap();
        std::fs::write(left.join("same.txt"), b"same").unwrap();
        std::fs::write(right.join("same.txt"), b"same").unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        let sync_hint = harness.state().keymap.hint(Command::SyncDirs);
        harness
            .get_by_role_and_label(egui::Role::Button, &sync_hint)
            .click();
        harness.step();
        harness.step();
        for _ in 0..200 {
            let done = matches!(
                harness.state().modal,
                Some(Modal::Sync(SyncDialog { finished: true, .. }))
            );
            if done {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
            harness.step();
        }
        {
            let app = harness.state_mut();
            match app.modal.as_mut() {
                Some(Modal::Sync(dialog)) => {
                    assert!(dialog.finished);
                    assert!(dialog.error.is_none());
                    assert!(!dialog.cancelled);
                    assert_eq!(dialog.items.len(), 5);
                    // 預設沿用一般刪除設定；測試不可碰使用者真正的垃圾桶。
                    assert!(dialog.use_trash);
                    dialog.use_trash = false;
                    assert_eq!(dialog.same_files, 1);
                    for (idx, item) in dialog.items.iter().enumerate() {
                        match item.relative_path.as_str() {
                            "only_left.txt" => dialog.actions[idx] = SyncAction::CopyLeftToRight,
                            "only_right.txt" => dialog.actions[idx] = SyncAction::CopyRightToLeft,
                            "both.txt" => dialog.actions[idx] = SyncAction::CopyLeftToRight,
                            "delete_me.txt" => dialog.actions[idx] = SyncAction::DeleteLeft,
                            "sub/deep.txt" => dialog.actions[idx] = SyncAction::CopyLeftToRight,
                            other => panic!("unexpected sync item {other}"),
                        }
                    }
                }
                _ => panic!("expected sync dialog"),
            }
        }
        harness.step();
        harness
            .get_by_role_and_label(egui::Role::Button, "Synchronize")
            .click();
        harness.step();
        harness.step();
        wait_for_job(&mut harness);
        harness.step();
        harness.step();
        assert!(harness.state().modal.is_none());
        assert_eq!(
            std::fs::read_to_string(right.join("only_left.txt")).unwrap(),
            "L"
        );
        assert_eq!(
            std::fs::read_to_string(left.join("only_right.txt")).unwrap(),
            "R"
        );
        assert_eq!(
            std::fs::read_to_string(right.join("both.txt")).unwrap(),
            "left content"
        );
        assert_eq!(
            std::fs::read_to_string(right.join("sub").join("deep.txt")).unwrap(),
            "deep"
        );
        assert!(!left.join("delete_me.txt").exists());
        assert!(harness.state().status.contains("Synchronized"));
        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn compare_file_lists_marks_newer_and_missing_and_copies_marked() {
        let root = temp_root("comparelistsui");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        let base = 1_700_000_000u64;
        let write = |dir: &Path, name: &str, bytes: &[u8], secs: u64| {
            let path = dir.join(name);
            std::fs::write(&path, bytes).unwrap();
            let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
            file.set_times(
                std::fs::FileTimes::new()
                    .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs)),
            )
            .unwrap();
        };
        write(&left, "left_only.txt", b"from left", base);
        write(&left, "newer.txt", b"new left", base + 10);
        write(&right, "newer.txt", b"old right", base);
        write(&right, "right_only.txt", b"from right", base);
        write(&right, "older.txt", b"new right", base + 10);
        write(&left, "older.txt", b"old left", base);
        write(&left, "same.txt", b"same", base);
        write(&right, "same.txt", b"same", base);
        write(&left, "size_diff.txt", b"left", base);
        write(&right, "size_diff.txt", b"right side", base);

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        // 先任選一個檔案，確認 Compare file lists 會取代既有選取。
        harness.state_mut().panels[LEFT]
            .active_tab_mut()
            .select_by_mask("same.txt", true);
        harness.key_press_modifiers(egui::Modifiers::SHIFT, Key::F2);
        harness.step();
        harness.step();
        assert!(harness.state().modal.is_none());
        {
            let app = harness.state();
            let names = |tab: &Tab| -> Vec<String> {
                let mut list: Vec<String> = tab
                    .selected
                    .iter()
                    .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                    .collect();
                list.sort();
                list
            };
            assert_eq!(
                names(app.panels[LEFT].active_tab()),
                vec!["left_only.txt", "newer.txt", "size_diff.txt"]
            );
            assert_eq!(
                names(app.panels[RIGHT].active_tab()),
                vec!["older.txt", "right_only.txt", "size_diff.txt"]
            );
            assert!(app.status.contains("Compare lists: marked 3 left, 3 right"));
            assert!(app.status.contains("1 identical"));
        }
        // F5 應只複製左邊被標記的檔案；右邊已存在的同名檔顯示衝突清單。
        harness.key_press(Key::F5);
        harness.step();
        harness.step();
        harness
            .get_by_role_and_label(egui::Role::Button, "Copy")
            .click();
        harness.step();
        harness.step();
        // 衝突清單出現後視窗高度改變，多跑一幀讓按鈕版面穩定再點擊。
        harness.step();
        harness
            .get_by_role_and_label(egui::Role::Button, "Overwrite all")
            .click();
        harness.step();
        harness.step();
        wait_for_job(&mut harness);
        harness.step();
        harness.step();
        assert_eq!(
            std::fs::read_to_string(right.join("left_only.txt")).unwrap(),
            "from left"
        );
        assert_eq!(
            std::fs::read_to_string(right.join("newer.txt")).unwrap(),
            "new left"
        );
        assert_eq!(
            std::fs::read_to_string(right.join("size_diff.txt")).unwrap(),
            "left"
        );
        // 未被標記的檔案不應被複製或覆寫。
        assert_eq!(
            std::fs::read_to_string(right.join("older.txt")).unwrap(),
            "new right"
        );
        assert_eq!(
            std::fs::read_to_string(left.join("older.txt")).unwrap(),
            "old left"
        );
        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn compare_lists_with_subfolders_marks_folders_in_background() {
        let root = temp_root("comparelists_recursive");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(left.join("diff/deep")).unwrap();
        std::fs::create_dir_all(right.join("diff/deep")).unwrap();
        std::fs::create_dir_all(left.join("equal")).unwrap();
        std::fs::create_dir_all(right.join("equal")).unwrap();
        std::fs::write(left.join("diff/deep/new.txt"), b"new").unwrap();
        std::fs::write(right.join("only.txt"), b"r").unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        harness.key_press_modifiers(egui::Modifiers::ALT | egui::Modifiers::SHIFT, Key::F2);
        harness.step();
        wait_for_job(&mut harness);
        harness.step();
        let app = harness.state();
        let selected = |panel: usize| app.panels[panel].active_tab().selected.clone();
        assert_eq!(selected(LEFT), HashSet::from([left.join("diff")]));
        assert_eq!(selected(RIGHT), HashSet::from([right.join("only.txt")]));
        assert!(
            app.status
                .starts_with("Compare lists: marked 1 left, 1 right")
        );
        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn mark_newer_hide_same_hides_identical_until_f2() {
        let root = temp_root("hidesame");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(left.join("sub")).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        let base = 1_700_000_000u64;
        let write = |dir: &Path, name: &str, bytes: &[u8], secs: u64| {
            let path = dir.join(name);
            std::fs::write(&path, bytes).unwrap();
            let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
            file.set_times(
                std::fs::FileTimes::new()
                    .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs)),
            )
            .unwrap();
        };
        write(&left, "same.txt", b"same", base);
        // 不分大小寫的檔案系統上，大小寫不同也算同一個檔。
        let right_same = if crate::core::platform::CASE_INSENSITIVE_FS {
            "SAME.txt"
        } else {
            "same.txt"
        };
        write(&right, right_same, b"same", base);
        write(&left, "newer.txt", b"new left", base + 10);
        write(&right, "newer.txt", b"old right", base);
        write(&right, "right_only.txt", b"r", base);

        let names = |tab: &Tab| -> Vec<String> {
            tab.entries
                .iter()
                .filter(|e| e.name != "..")
                .map(|e| e.name.clone())
                .collect()
        };
        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        harness.key_press_modifiers(egui::Modifiers::CTRL | egui::Modifiers::SHIFT, Key::F2);
        harness.step();
        harness.step();
        {
            let app = harness.state();
            let l = app.panels[LEFT].active_tab();
            let r = app.panels[RIGHT].active_tab();
            assert!(l.in_comparison() && r.in_comparison());
            // 相同檔（大小寫不同也算）被隱藏；資料夾保留。
            assert_eq!(names(l), vec!["sub", "newer.txt"]);
            assert_eq!(names(r), vec!["newer.txt", "right_only.txt"]);
            assert_eq!(l.selected_count(), 1);
            assert_eq!(r.selected_count(), 1);
            assert!(app.status.starts_with("Comparison:"));
        }
        assert_eq!(harness.query_all_by_label("Comparison:").count(), 2);

        // F2：兩個面板都恢復正常顯示。
        harness.key_press(Key::F2);
        harness.step();
        harness.step();
        {
            let app = harness.state();
            assert!(!app.panels[LEFT].active_tab().in_comparison());
            assert!(!app.panels[RIGHT].active_tab().in_comparison());
            assert!(names(app.panels[LEFT].active_tab()).contains(&"same.txt".to_string()));
            assert!(names(app.panels[RIGHT].active_tab()).contains(&right_same.to_string()));
        }

        // 再進入比較檢視後切換目錄，也會結束該面板的比較檢視。
        harness.key_press_modifiers(egui::Modifiers::CTRL | egui::Modifiers::SHIFT, Key::F2);
        harness.step();
        harness.state_mut().navigate_panel(LEFT, &left.join("sub"));
        harness.step();
        assert!(!harness.state().panels[LEFT].active_tab().in_comparison());
        assert!(harness.state().panels[RIGHT].active_tab().in_comparison());

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn settings_dialog_sets_font_family_size_and_bold() {
        let root = temp_root("settings");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();

        // Alt+O 應開啟設定畫面，預設為內建字型與預設大小。
        harness.key_press_modifiers(egui::Modifiers::ALT, Key::O);
        harness.step();
        harness.step();
        match &harness.state().modal {
            Some(Modal::Settings(dialog)) => {
                assert_eq!(dialog.settings.family, "");
                assert_eq!(dialog.settings.size, DEFAULT_FONT_SIZE);
                assert!(!dialog.settings.bold);
                assert!(!dialog.fonts.is_empty(), "should list installed fonts");
            }
            _ => panic!("expected settings dialog"),
        }

        // 找不到的字型：顯示錯誤，且對話框不會關閉。
        if let Some(Modal::Settings(dialog)) = harness.state_mut().modal.as_mut() {
            dialog.settings.family = "NoSuchFontXYZ".to_string();
        }
        harness.step();
        harness.step();
        harness.get_by_label("Font not found: NoSuchFontXYZ");
        assert!(matches!(harness.state().modal, Some(Modal::Settings(_))));

        // 選一個確實存在的字型並調整大小與粗體後按 OK。
        let installed = fonts::installed_fonts();
        let family = [
            "Arial",
            "Consolas",
            "Segoe UI",
            "Helvetica",
            "Menlo",
            "Tahoma",
            "Verdana",
            "Calibri",
            "Courier New",
        ]
        .iter()
        .find_map(|name| fonts::find_font_file(&installed, name).map(|entry| entry.family.clone()));
        let Some(family) = family else {
            // 這台機器上找不到任何常見字型時，只驗證大小設定。
            if let Some(Modal::Settings(dialog)) = harness.state_mut().modal.as_mut() {
                dialog.settings.family.clear();
                dialog.settings.size = 18.0;
            }
            harness.step();
            harness.step();
            harness
                .get_by_role_and_label(egui::Role::Button, "OK")
                .click();
            harness.step();
            harness.step();
            assert_eq!(harness.state().font_size, 18.0);
            assert_eq!(harness.state().font_family, "");
            drop(harness);
            let _ = std::fs::remove_dir_all(&root);
            return;
        };

        if let Some(Modal::Settings(dialog)) = harness.state_mut().modal.as_mut() {
            dialog.settings.family = family.clone();
            dialog.settings.size = 18.0;
            dialog.settings.bold = true;
        }
        // 換字型後版面會在後續幾幀才穩定；先多跑幾幀，避免點擊位置落到別的按鈕。
        for _ in 0..4 {
            harness.step();
        }
        harness
            .get_by_role_and_label(egui::Role::Button, "OK")
            .click();
        harness.step();
        harness.step();

        assert_eq!(harness.state().font_family, family);
        assert_eq!(harness.state().font_size, 18.0);
        assert!(harness.state().font_bold);
        assert!(harness.state().modal.is_none());

        // 設定要寫進設定檔，重開後仍會沿用。
        let ini = std::fs::read_to_string(root.join("test.ini")).unwrap();
        assert!(ini.contains(&format!("font_family={family}")), "{ini}");
        assert!(ini.contains("font_size=18.0"), "{ini}");
        assert!(ini.contains("font_bold=1"), "{ini}");

        // 再開一次設定畫面後按 Cancel：不會改動已儲存的設定。
        harness.step();
        harness.key_press_modifiers(egui::Modifiers::ALT, Key::O);
        harness.step();
        harness.step();
        if let Some(Modal::Settings(dialog)) = harness.state_mut().modal.as_mut() {
            // 只改大小（字型家族維持有效值），避免錯誤標籤改變版面。
            dialog.settings.size = 24.0;
        }
        harness.step();
        harness.step();
        // 字型大小改變會讓整個介面重新排版，多跑幾幀讓按鈕位置穩定再點擊。
        harness.step();
        harness.step();
        harness
            .get_by_role_and_label(egui::Role::Button, "Cancel")
            .click();
        harness.step();
        harness.step();
        assert!(harness.state().modal.is_none());
        assert_eq!(harness.state().font_family, family);
        assert_eq!(harness.state().font_size, 18.0);

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn command_comma_opens_settings() {
        let root = temp_root("settings_cmd_comma");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        harness.key_press_modifiers(egui::Modifiers::COMMAND, Key::Comma);
        harness.step();
        assert!(matches!(harness.state().modal, Some(Modal::Settings(_))));

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn settings_dialog_switches_to_dark_theme_and_saves_it() {
        let root = temp_root("settings_dark");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        harness.key_press_modifiers(egui::Modifiers::ALT, Key::O);
        harness.step();
        if let Some(Modal::Settings(dialog)) = harness.state_mut().modal.as_mut() {
            dialog.tab = SettingsTab::Appearance;
        }
        harness.step();
        harness.step();
        harness
            .get_by_role_and_label(egui::Role::RadioButton, "Dark")
            .click();
        for _ in 0..4 {
            harness.step();
        }
        assert_eq!(harness.ctx.theme(), egui::Theme::Dark);
        harness
            .get_by_role_and_label(egui::Role::Button, "OK")
            .click();
        harness.step();
        harness.step();
        assert_eq!(harness.state().theme_mode, ThemeMode::Dark);

        let ini = std::fs::read_to_string(root.join("test.ini")).unwrap();
        assert!(ini.contains("theme=dark"), "{ini}");

        // 還原成淺色，避免全域外觀影響其他測試的繪製。
        skin::set_dark(false);
        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn settings_dialog_rebinds_shortcut_and_saves_it() {
        let root = temp_root("settings_shortcuts");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        harness.key_press_modifiers(egui::Modifiers::ALT, Key::O);
        harness.step();
        harness
            .get_by_role_and_label(egui::Role::Tab, "Shortcuts")
            .click();
        harness.step();
        harness.step();
        let capture = |harness: &mut egui_kittest::Harness<'static, App>| {
            if let Some(Modal::Settings(dialog)) = harness.state_mut().modal.as_mut() {
                dialog.capturing = Some(Command::RenameInPlace);
            }
            harness.step();
        };

        // Esc 只取消等待按鍵，不關閉設定畫面。
        capture(&mut harness);
        harness.key_press(Key::Escape);
        harness.step();
        match &harness.state().modal {
            Some(Modal::Settings(dialog)) => assert!(dialog.capturing.is_none()),
            _ => panic!("settings dialog closed by Esc while capturing"),
        }

        // 一般字母保留給快速搜尋，不能綁定。
        capture(&mut harness);
        harness.key_press(Key::A);
        harness.step();
        match &harness.state().modal {
            Some(Modal::Settings(dialog)) => {
                assert_eq!(dialog.capturing, Some(Command::RenameInPlace));
                assert!(dialog.keymap.is_default(Command::RenameInPlace));
            }
            _ => panic!("settings dialog closed"),
        }

        // F2 改給 Rename in place，並從 Refresh 移除。
        harness.key_press(Key::F2);
        harness.step();
        match &harness.state().modal {
            Some(Modal::Settings(dialog)) => {
                assert!(dialog.capturing.is_none());
                assert_eq!(
                    dialog.keymap.lookup(Shortcut::key(Key::F2)),
                    Some(Command::RenameInPlace)
                );
                assert_eq!(
                    dialog.notice.as_deref(),
                    Some("F2 was removed from \"Refresh\".")
                );
            }
            _ => panic!("settings dialog closed"),
        }
        // 尚未按 OK，主畫面的對照表不變。
        assert_eq!(
            harness.state().keymap.lookup(Shortcut::key(Key::F2)),
            Some(Command::Refresh)
        );
        harness.step();
        harness
            .get_by_role_and_label(egui::Role::Button, "OK")
            .click();
        harness.step();
        harness.step();
        assert!(harness.state().modal.is_none());
        assert_eq!(
            harness.state().keymap.lookup(Shortcut::key(Key::F2)),
            Some(Command::RenameInPlace)
        );
        let ini = std::fs::read_to_string(root.join("test.ini")).unwrap();
        let expected_preset = format!("keymap_preset={}\n", Keymap::default().preset().code());
        assert!(ini.contains(&expected_preset), "{ini}");
        let expected_refresh = if cfg!(target_os = "macos") {
            "shortcut.Refresh=Cmd+R Ctrl+R\n"
        } else {
            "shortcut.Refresh=Ctrl+R\n"
        };
        assert!(ini.contains(expected_refresh), "{ini}");
        assert!(
            ini.contains("shortcut.RenameInPlace=Shift+F6 F2\n"),
            "{ini}"
        );

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn settings_dialog_applies_colors_and_saves_them() {
        let root = temp_root("settings_colors");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        harness.key_press_modifiers(egui::Modifiers::ALT, Key::O);
        harness.step();
        harness.step();

        // 切到 Colors 分頁並改變配色。
        let theme = ThemeSettings {
            panel_bg: Color32::from_rgb(40, 44, 52),
            text: Color32::from_rgb(220, 223, 228),
            selection: Color32::from_rgb(224, 108, 117),
            ..ThemeSettings::default()
        };
        if let Some(Modal::Settings(dialog)) = harness.state_mut().modal.as_mut() {
            dialog.tab = SettingsTab::Appearance;
            dialog.settings.theme = theme;
            dialog.settings.icon_theme = IconTheme::MacOs3D;
            dialog.settings.app_icon = AppIconStyle::LiquidGlass;
        }
        // 外觀分頁包含多張卡片，等待 egui 視窗尺寸收斂後再點擊 OK。
        for _ in 0..4 {
            harness.step();
        }
        harness
            .get_by_role_and_label(egui::Role::Button, "OK")
            .click();
        harness.step();
        harness.step();

        assert_eq!(harness.state().theme, theme);
        assert_eq!(harness.state().icon_theme, IconTheme::MacOs3D);
        assert_eq!(harness.state().app_icon, AppIconStyle::LiquidGlass);
        assert!(harness.state().modal.is_none());

        // 配色與圖示設定要寫進設定檔。
        let ini = std::fs::read_to_string(root.join("test.ini")).unwrap();
        assert!(ini.contains("panel_bg=282c34"), "{ini}");
        assert!(ini.contains("text_color=dcdfe4"), "{ini}");
        assert!(ini.contains("selection_color=e06c75"), "{ini}");
        assert!(ini.contains("icon_theme=macos_3d"), "{ini}");
        assert!(ini.contains("app_icon=liquid_glass"), "{ini}");

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn closing_window_during_background_job_prompts_confirmation() {
        let root = temp_root("close_confirm_job");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();

        // 注入一個進行中的背景工作。
        let (_tx, rx) = mpsc::channel::<JobEvent>();
        let cancel = Arc::new(AtomicBool::new(false));
        harness.state_mut().job = Some(BackgroundJob {
            kind: JobKind::Copy,
            channel: JobChannel::Other(rx),
            cancel: cancel.clone(),
            pause_gate: Arc::new(PauseGate::new(false)),
            progress: JobProgress::default(),
            clear_cut_on_success: false,
            started: Instant::now(),
            paused_accum: Duration::ZERO,
            paused_since: None,
        });

        // 模擬視窗關閉請求：應攔截並彈出確認視窗。
        harness
            .input_mut()
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .events
            .push(egui::ViewportEvent::Close);
        harness.step();
        harness.step();

        assert!(harness.state().confirm_close_job);
        assert!(!harness.state().allow_close_with_job);
        assert!(!cancel.load(Ordering::Relaxed));

        // 點「Continue running」應關閉確認視窗並維持工作執行。
        harness
            .get_by_role_and_label(egui::Role::Button, "Continue running")
            .click();
        harness.step();
        harness.step();
        assert!(!harness.state().confirm_close_job);
        assert!(!cancel.load(Ordering::Relaxed));

        // 再次觸發關閉並點「Cancel job and exit」：應設取消旗標並放行關閉。
        harness
            .input_mut()
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .events
            .push(egui::ViewportEvent::Close);
        harness.step();
        harness.step();
        assert!(harness.state().confirm_close_job);

        harness
            .get_by_role_and_label(egui::Role::Button, "Cancel job and exit")
            .click();
        harness.step();
        harness.step();
        assert!(cancel.load(Ordering::Relaxed));
        assert!(harness.state().allow_close_with_job);
        assert!(!harness.state().confirm_close_job);

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn finder_feed_to_listbox_populates_panel_and_exits_on_refresh() {
        let root = temp_root("finder_feed");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(left.join("sub1")).unwrap();
        std::fs::create_dir_all(left.join("sub2")).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("sub1/alpha.txt"), b"alpha").unwrap();
        std::fs::write(left.join("sub2/beta.txt"), b"beta").unwrap();
        std::fs::write(left.join("ignore.log"), b"log").unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();

        // Alt+F7 開啟 Find Files，設定遮罩 *.txt 並開始搜尋。
        harness.key_press_modifiers(egui::Modifiers::ALT, Key::F7);
        harness.step();
        harness.step();
        if let Some(Modal::Finder(dialog)) = harness.state_mut().modal.as_mut() {
            dialog.mask = "*.txt".to_string();
        }
        harness.step();
        harness
            .get_by_role_and_label(egui::Role::Button, "Search")
            .click();
        // 等待背景搜尋執行緒完成。
        for _ in 0..80 {
            harness.step();
            let done = matches!(
                harness.state().modal.as_ref(),
                Some(Modal::Finder(d)) if d.finished && d.running.is_none()
            );
            if done {
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }

        // 點「Feed to listbox」送進左面板。
        harness
            .get_by_role_and_label(egui::Role::Button, "Feed to listbox")
            .click();
        harness.step();
        harness.step();

        assert!(harness.state().modal.is_none());
        let tab = harness.state().panels[LEFT].active_tab();
        assert!(tab.in_search_feed());
        assert_eq!(tab.entries.len(), 2);
        assert!(tab.tab_title().contains("*.txt"));

        // 刪除其中一個檔案後 reload，應保留在搜尋結果檢視且自動移除消失的檔案。
        std::fs::remove_file(left.join("sub1/alpha.txt")).unwrap();
        harness.state_mut().refresh_both_active_panels();
        assert!(harness.state().panels[LEFT].active_tab().in_search_feed());
        assert_eq!(harness.state().panels[LEFT].active_tab().entries.len(), 1);

        // 按 F2 退出搜尋結果清單，返回原始 left 目錄。
        harness.key_press(Key::F2);
        harness.step();
        harness.step();
        assert!(!harness.state().panels[LEFT].active_tab().in_search_feed());

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn find_files_advanced_filters_by_size_and_attributes() {
        let root = temp_root("finder_adv");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(left.join("sub")).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("small.txt"), vec![b'a'; 20]).unwrap();
        std::fs::write(left.join("big.txt"), vec![b'b'; 2048]).unwrap();
        std::fs::write(left.join("sub").join("mid.txt"), vec![b'c'; 600]).unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        harness.key_press_modifiers(egui::Modifiers::ALT, Key::F7);
        harness.step();
        harness.step();
        harness.step();

        // 切至 Advanced 分頁。
        harness
            .get_by_role_and_label(egui::Role::Button, "Advanced")
            .click();
        harness.step();
        harness.step();

        // 測試無效日期格式會阻擋搜尋並顯示錯誤。
        {
            let Some(Modal::Finder(dialog)) = harness.state_mut().modal.as_mut() else {
                panic!("expected finder dialog");
            };
            assert_eq!(dialog.tab, FinderTab::Advanced);
            dialog.advanced.use_date_range = true;
            dialog.advanced.date_from = "not-a-date".to_string();
        }
        harness.step();
        harness
            .get_by_role_and_label(egui::Role::Button, "Search")
            .click();
        harness.step();
        match &harness.state().modal {
            Some(Modal::Finder(dialog)) => {
                assert!(dialog.error.is_some());
                assert!(dialog.running.is_none());
            }
            _ => panic!("expected finder dialog"),
        }

        // 點擊「Clear advanced」重置進階條件，再改設大小範圍 [100 B, 1024 B]。
        harness
            .get_by_role_and_label(egui::Role::Button, "Clear advanced")
            .click();
        harness.step();
        {
            let Some(Modal::Finder(dialog)) = harness.state_mut().modal.as_mut() else {
                panic!("expected finder dialog");
            };
            assert!(!dialog.advanced.is_active());
            dialog.advanced.use_size = true;
            dialog.advanced.min_size = "100".to_string();
            dialog.advanced.min_size_unit = SizeUnit::Bytes;
            dialog.advanced.max_size = "1024".to_string();
            dialog.advanced.max_size_unit = SizeUnit::Bytes;
        }
        harness.step();
        harness
            .get_by_role_and_label(egui::Role::Button, "Search")
            .click();
        for _ in 0..200 {
            harness.step();
            let done = matches!(
                harness.state().modal,
                Some(Modal::Finder(FinderDialog { finished: true, .. }))
            );
            if done {
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        match &harness.state().modal {
            Some(Modal::Finder(dialog)) => {
                assert!(dialog.finished);
                assert!(dialog.error.is_none());
                assert_eq!(dialog.results.len(), 1);
                assert_eq!(dialog.results[0].name, "mid.txt");
            }
            _ => panic!("expected finder dialog"),
        }

        // 再透過 Attributes 篩選僅資料夾（停用大小篩選，點擊 Directory 切換為 Yes）。
        {
            let Some(Modal::Finder(dialog)) = harness.state_mut().modal.as_mut() else {
                panic!("expected finder dialog");
            };
            dialog.advanced.use_size = false;
            dialog.advanced.use_attributes = true;
        }
        harness.step();
        harness
            .get_by_role_and_label(egui::Role::Button, "Directory: Any")
            .click();
        harness.step();
        harness
            .get_by_role_and_label(egui::Role::Button, "Search")
            .click();
        for _ in 0..200 {
            harness.step();
            let done = matches!(
                harness.state().modal,
                Some(Modal::Finder(FinderDialog { finished: true, .. }))
            );
            if done {
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        match &harness.state().modal {
            Some(Modal::Finder(dialog)) => {
                assert!(dialog.finished);
                assert_eq!(dialog.results.len(), 1);
                assert_eq!(dialog.results[0].name, "sub");
                assert!(dialog.results[0].is_dir);
            }
            _ => panic!("expected finder dialog"),
        }

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn context_menu_on_file_renames_and_opens_folder_in_other_panel() {
        let root = temp_root("ctx_menu_file");
        let left = root.join("left");
        let right = root.join("right");
        let sub = left.join("docs");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("hello.txt"), b"hi").unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();

        // 在檔案 hello.txt 上按右鍵 → 應彈出檔案選單並可點選 Rename 開啟就地更名視窗。
        harness.get_by_label("hello.txt").click_secondary();
        harness.step();
        harness.step();
        harness
            .get_by_role_and_label(egui::Role::Button, "Rename Shift+F6")
            .click();
        harness.step();
        harness.step();
        harness.step();

        match &harness.state().modal {
            Some(Modal::Move(dialog)) => {
                assert!(dialog.rename_in_place);
                assert!(dialog.target.ends_with("hello.txt"));
            }
            _ => panic!("expected rename modal"),
        }

        // 取消更名對話框。
        harness
            .get_by_role_and_label(egui::Role::Button, "Cancel")
            .click();
        harness.step();
        harness.step();
        assert!(harness.state().modal.is_none());

        // 在資料夾 docs 上按右鍵 → 點選 Open in other panel → 右側面板應切換到 left/docs。
        harness.get_by_label("docs").click_secondary();
        harness.step();
        harness.step();
        harness
            .get_by_role_and_label(egui::Role::Button, "Open in other panel")
            .click();
        harness.step();
        harness.step();
        assert_eq!(harness.state().panels[RIGHT].active_tab().path, sub);

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 右鍵點「未選取」的檔案時，刪除與移動只能作用在該檔案，不可波及先前的選取。
    #[test]
    fn context_menu_delete_and_move_use_clicked_item_or_selection() {
        let root = temp_root("ctx_menu_targets");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        let [a, b, c] = ["a.txt", "b.txt", "c.txt"].map(|name| left.join(name));
        for path in [&a, &b, &c] {
            std::fs::write(path, b"x").unwrap();
        }

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        let select = |harness: &mut egui_kittest::Harness<'static, App>, paths: &[&PathBuf]| {
            harness.state_mut().panels[LEFT].active_tab_mut().selected =
                paths.iter().map(|p| p.to_path_buf()).collect();
            harness.step();
        };
        let pick = |harness: &mut egui_kittest::Harness<'static, App>, file: &str, item: String| {
            harness.get_by_label(file).click_secondary();
            harness.step();
            harness.step();
            harness
                .get_by_role_and_label(egui::Role::Button, &item)
                .click();
            for _ in 0..3 {
                harness.step();
            }
        };
        let press = |harness: &mut egui_kittest::Harness<'static, App>, button: &str| {
            harness
                .get_by_role_and_label(egui::Role::Button, button)
                .click();
            harness.step();
            harness.step();
        };
        let keymap = Keymap::default();
        let trash = format!("Delete (Trash) {}", keymap.label(Command::Delete));
        let permanent = format!(
            "Delete permanently {}",
            keymap.label(Command::DeletePermanently)
        );
        let mv = format!("Move / Rename... {}", keymap.label(Command::Move));

        // 已選取 b、c，在未選取的 a 上按右鍵：只刪除 a；取消後檔案都還在。
        select(&mut harness, &[&b, &c]);
        pick(&mut harness, "a.txt", trash);
        match &harness.state().modal {
            Some(Modal::Delete(dialog)) => {
                assert!(!dialog.permanent);
                assert_eq!(dialog.targets, vec![a.clone()]);
            }
            _ => panic!("expected delete modal"),
        }
        press(&mut harness, "Cancel");
        assert!(harness.state().modal.is_none());
        assert!(a.exists() && b.exists() && c.exists());

        // 在已選取的 b 上按右鍵：移動整組選取到另一面板；確認前不動檔案。
        select(&mut harness, &[&b, &c]);
        pick(&mut harness, "b.txt", mv);
        match &harness.state().modal {
            Some(Modal::Transfer(dialog)) => {
                assert!(matches!(dialog.kind, TransferKind::Move));
                assert_eq!(dialog.sources, vec![b.clone(), c.clone()]);
                assert_eq!(dialog.dest_dir, display_path(&right));
            }
            _ => panic!("expected move modal"),
        }
        press(&mut harness, "Cancel");
        assert!(harness.state().modal.is_none());
        assert!(b.exists() && c.exists());

        // 永久刪除：確認前檔案還在，確認後只刪除 a。
        select(&mut harness, &[&b, &c]);
        pick(&mut harness, "a.txt", permanent);
        match &harness.state().modal {
            Some(Modal::Delete(dialog)) => {
                assert!(dialog.permanent);
                assert_eq!(dialog.targets, vec![a.clone()]);
            }
            _ => panic!("expected permanent delete modal"),
        }
        assert!(a.exists());
        press(&mut harness, "Delete permanently");
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && (a.exists() || harness.state().job.is_some()) {
            harness.step();
            thread::sleep(Duration::from_millis(10));
        }
        assert!(!a.exists());
        assert!(b.exists() && c.exists());

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn context_menu_on_background_and_path_bar_targets_clicked_panel() {
        use egui_kittest::kittest::NodeT;

        let root = temp_root("ctx_menu_background");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(right.join("only.txt"), b"x").unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        assert_eq!(harness.state().active, LEFT);
        let right_click = |harness: &mut egui_kittest::Harness<'static, App>, pos: egui::Pos2| {
            harness.event(egui::Event::PointerMoved(pos));
            for pressed in [true, false] {
                harness.event(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Secondary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            harness.step();
            harness.step();
        };

        // 右面板檔案列下方的空白處 → New → New Folder：對話框要建在右面板。
        let row = harness.get_by_label("only.txt").rect();
        right_click(&mut harness, row.center() + egui::vec2(0.0, 120.0));
        assert_eq!(harness.state().active, RIGHT);
        harness
            .get_all_by_role(egui::Role::Button)
            .find(|n| {
                n.accesskit_node()
                    .label()
                    .is_some_and(|l| l == "New" || l.starts_with("New \u{23f5}"))
            })
            .expect("New submenu")
            .click();
        harness.step();
        harness.step();
        let new_folder = format!("New Folder {}", Keymap::default().label(Command::NewFolder));
        harness
            .get_by_role_and_label(egui::Role::Button, &new_folder)
            .click();
        for _ in 0..3 {
            harness.step();
        }
        match &harness.state().modal {
            Some(Modal::Mkdir(dialog)) => {
                assert_eq!(dialog.panel, RIGHT);
                assert_eq!(dialog.parent, right);
            }
            _ => panic!("expected mkdir modal"),
        }
        harness
            .get_by_role_and_label(egui::Role::Button, "Cancel")
            .click();
        harness.step();
        harness.step();
        assert!(harness.state().modal.is_none());

        // 左面板路徑列 → Copy current folder path：複製左面板的路徑。
        let left_text = display_path(&left);
        let find_path_bar = |harness: &egui_kittest::Harness<'static, App>| {
            let node = harness
                .get_all_by_role(egui::Role::TextInput)
                .find(|n| n.value().as_deref() == Some(left_text.as_str()))
                .expect("left path bar");
            (node.rect().center(), node.is_focused())
        };
        let (path_bar, _) = find_path_bar(&harness);
        right_click(&mut harness, path_bar);
        assert_eq!(harness.state().active, LEFT);
        harness
            .get_by_role_and_label(egui::Role::Button, "Copy current folder path")
            .click();
        harness.step();
        let copied = harness.output().platform_output.commands.iter().any(
            |cmd| matches!(cmd, egui::OutputCommand::CopyText(text) if *text == display_path(&left)),
        );
        assert!(copied, "應複製左面板的路徑");
        harness.step();

        // Edit path：焦點移到左面板的路徑列。
        right_click(&mut harness, path_bar);
        harness
            .get_by_role_and_label(egui::Role::Button, "Edit path")
            .click();
        for _ in 0..3 {
            harness.step();
        }
        assert!(find_path_bar(&harness).1, "路徑列應取得焦點");

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn context_menu_on_tab_duplicates_and_closes_other_tabs() {
        let root = temp_root("ctx_menu_tab");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.run();
        assert_eq!(harness.state().panels[LEFT].tabs.len(), 1);

        // 在左側分頁按鈕 "left" 上按右鍵 → Duplicate tab。
        harness
            .get_by_role_and_label(egui::Role::Button, "left")
            .click_secondary();
        harness.run();
        harness
            .get_by_role_and_label(egui::Role::Button, "Duplicate tab")
            .click();
        harness.run();
        assert_eq!(harness.state().panels[LEFT].tabs.len(), 2);

        // 再次右鍵第一個分頁 → Close other tabs。
        harness
            .get_all_by_role_and_label(egui::Role::Button, "left")
            .next()
            .expect("left tab button")
            .click_secondary();
        harness.run();
        harness
            .get_by_role_and_label(egui::Role::Button, "Close other tabs")
            .click();
        harness.run();
        assert_eq!(harness.state().panels[LEFT].tabs.len(), 1);

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn settings_dialog_all_seven_tabs_save_and_restore_per_tab() {
        let root = temp_root("settings_7tabs");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        harness.key_press_modifiers(egui::Modifiers::ALT, Key::O);
        harness.step();
        harness.step();

        // 逐一渲染所有 7 個分頁，確保不會發生缺字形或版面錯誤。
        for tab in [
            SettingsTab::General,
            SettingsTab::Display,
            SettingsTab::Appearance,
            SettingsTab::Operation,
            SettingsTab::Tools,
            SettingsTab::Archives,
            SettingsTab::Shortcuts,
        ] {
            if let Some(Modal::Settings(dialog)) = harness.state_mut().modal.as_mut() {
                dialog.tab = tab;
            }
            harness.step();
            harness.step();
        }

        // 修改跨分頁設定，再切到 Archives 按「Restore defaults」，驗證只還原 Archives 分頁。
        if let Some(Modal::Settings(dialog)) = harness.state_mut().modal.as_mut() {
            dialog.settings.prefs.natural_sort = true;
            dialog.settings.prefs.show_toolbar = false;
            dialog.settings.prefs.delete_to_trash = false;
            dialog.settings.prefs.external_editor = "code -g \"%1\"".to_string();
            dialog.settings.prefs.extract_to_subfolder = true;
            dialog.settings.prefs.archive_open_action = ArchiveOpenAction::Extract;
            dialog.tab = SettingsTab::Archives;
        }
        for _ in 0..3 {
            harness.step();
        }
        harness
            .get_by_role_and_label(egui::Role::Button, "Restore defaults")
            .click();
        harness.step();
        harness.step();

        if let Some(Modal::Settings(dialog)) = &harness.state().modal {
            // Archives 分頁應已還原，其他分頁保持原修改值。
            assert!(!dialog.settings.prefs.extract_to_subfolder);
            assert_eq!(
                dialog.settings.prefs.archive_open_action,
                ArchiveOpenAction::Browse
            );
            assert!(dialog.settings.prefs.natural_sort);
            assert!(!dialog.settings.prefs.show_toolbar);
            assert!(!dialog.settings.prefs.delete_to_trash);
            assert_eq!(dialog.settings.prefs.external_editor, "code -g \"%1\"");
        } else {
            panic!("expected settings dialog to stay open");
        }

        harness
            .get_by_role_and_label(egui::Role::Button, "OK")
            .click();
        harness.step();
        harness.step();

        assert!(harness.state().modal.is_none());
        assert!(harness.state().prefs.natural_sort);
        assert!(!harness.state().prefs.show_toolbar);
        assert!(!harness.state().prefs.delete_to_trash);
        assert_eq!(harness.state().prefs.external_editor, "code -g \"%1\"");

        let ini = std::fs::read_to_string(root.join("test.ini")).unwrap();
        assert!(ini.contains("natural_sort=1"), "{ini}");
        assert!(ini.contains("show_toolbar=0"), "{ini}");
        assert!(ini.contains("delete_to_trash=0"), "{ini}");
        assert!(ini.contains("external_editor=code -g \"%1\""), "{ini}");

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn checksum_create_and_verify_from_ui_reports_ok_and_mismatch() {
        let root = temp_root("checksum_ui");
        let left = root.join("left");
        let right = root.join("right");
        let sub = left.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("hello.txt"), b"hello world").unwrap();
        std::fs::write(sub.join("nested.txt"), b"nested data").unwrap();

        let mut harness = build_harness(&root, &left, &right);
        for _ in 0..3 {
            harness.step();
        }

        // 全選後點擊工具列 Checksum 開啟建立校驗檔對話框。
        harness.state_mut().panels[LEFT]
            .active_tab_mut()
            .select_all();
        harness.step();
        harness
            .get_by_role_and_label(
                egui::Role::Button,
                "Create or verify SHA-256 / MD5 checksums",
            )
            .click();
        harness.run();

        // 確認對話框開啟，預設為 SHA-256；切換 MD5 應自動把副檔名改為 .md5，再切回 SHA-256。
        assert!(matches!(
            harness.state().modal,
            Some(Modal::CreateChecksum(_))
        ));
        harness
            .get_by_role_and_label(egui::Role::Button, "MD5")
            .click();
        harness.run();
        if let Some(Modal::CreateChecksum(dialog)) = &harness.state().modal {
            assert_eq!(dialog.algo, ChecksumAlgo::Md5);
            assert!(
                dialog.output_path.ends_with(".md5"),
                "{}",
                dialog.output_path
            );
        } else {
            panic!("expected CreateChecksum dialog");
        }
        harness
            .get_by_role_and_label(egui::Role::Button, "SHA-256")
            .click();
        harness.run();
        if let Some(Modal::CreateChecksum(dialog)) = &harness.state().modal {
            assert_eq!(dialog.algo, ChecksumAlgo::Sha256);
            assert!(
                dialog.output_path.ends_with(".sha256"),
                "{}",
                dialog.output_path
            );
        } else {
            panic!("expected CreateChecksum dialog");
        }

        // 按下 Create 執行背景計算。
        harness
            .get_by_role_and_label(egui::Role::Button, "Create")
            .click();
        harness.step();
        wait_for_job(&mut harness);

        let checksum_file = left.join("left.sha256");
        assert!(
            checksum_file.is_file(),
            "expected left.sha256 to be created"
        );
        let content = std::fs::read_to_string(&checksum_file).unwrap();
        assert!(content.contains("*hello.txt\n"), "{content}");
        assert!(content.contains("*sub/nested.txt\n"), "{content}");

        // 將游標移到 left.sha256（清除選取）並點擊 Checksum（智慧驗證）。
        {
            let tab = harness.state_mut().panels[LEFT].active_tab_mut();
            tab.deselect_all();
            let idx = tab
                .entries
                .iter()
                .position(|e| e.name == "left.sha256")
                .expect("left.sha256 in panel");
            tab.set_cursor(idx);
        }
        harness.step();
        harness
            .get_by_role_and_label(
                egui::Role::Button,
                "Create or verify SHA-256 / MD5 checksums",
            )
            .click();
        harness.step();
        wait_for_job(&mut harness);
        harness.run();

        if let Some(Modal::VerifyChecksum(dialog)) = &harness.state().modal {
            assert_eq!(dialog.report.ok_count, 2);
            assert!(!dialog.report.has_failures());
        } else {
            panic!("expected VerifyChecksum dialog after verification");
        }
        harness
            .get_by_role_and_label(egui::Role::Button, "Close")
            .click();
        harness.run();
        assert!(harness.state().modal.is_none());

        // 竄改 hello.txt 後再次驗證，確認回報 1 筆不符。
        std::fs::write(left.join("hello.txt"), b"modified").unwrap();
        harness
            .get_by_role_and_label(
                egui::Role::Button,
                "Create or verify SHA-256 / MD5 checksums",
            )
            .click();
        harness.step();
        wait_for_job(&mut harness);

        if let Some(Modal::VerifyChecksum(dialog)) = &harness.state().modal {
            assert_eq!(dialog.report.ok_count, 1);
            assert_eq!(dialog.report.mismatch_count, 1);
            assert!(dialog.report.has_failures());
        } else {
            panic!("expected VerifyChecksum dialog on mismatch");
        }

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn checksum_separate_per_file_creates_md5_sidecars() {
        let root = temp_root("checksum_sep");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("a.txt"), b"aaa").unwrap();
        std::fs::write(left.join("b.txt"), b"bbb").unwrap();

        let mut harness = build_harness(&root, &left, &right);
        for _ in 0..3 {
            harness.step();
        }

        harness.state_mut().panels[LEFT]
            .active_tab_mut()
            .select_all();
        harness.step();
        harness
            .get_by_role_and_label(
                egui::Role::Button,
                "Create or verify SHA-256 / MD5 checksums",
            )
            .click();
        harness.run();

        harness
            .get_by_role_and_label(egui::Role::Button, "MD5")
            .click();
        harness.run();
        harness
            .get_by_role_and_label(
                egui::Role::CheckBox,
                "Create separate checksum file for each file",
            )
            .click();
        harness.run();
        harness
            .get_by_role_and_label(egui::Role::Button, "Create")
            .click();
        harness.step();
        wait_for_job(&mut harness);

        assert!(left.join("a.txt.md5").is_file());
        assert!(left.join("b.txt.md5").is_file());

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn split_and_combine_from_ui_roundtrips_with_crc_verification() {
        let root = temp_root("split_combine_ui");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        let payload: Vec<u8> = (0..10_000).map(|i| (i % 251) as u8).collect();
        std::fs::write(left.join("big.bin"), &payload).unwrap();

        let mut harness = build_harness(&root, &left, &right);
        for _ in 0..3 {
            harness.step();
        }

        // 左面板游標指向 big.bin，點工具列「Split」開啟分割對話框。
        let big_idx = harness.state().panels[LEFT]
            .active_tab()
            .entries
            .iter()
            .position(|e| e.name == "big.bin")
            .unwrap();
        harness.state_mut().panels[LEFT].active_tab_mut().cursor = big_idx;
        harness.step();

        harness
            .get_by_role_and_label(
                egui::Role::Button,
                "Split a file into parts or combine split parts",
            )
            .click();
        harness.run();

        assert!(matches!(harness.state().modal, Some(Modal::Split(_))));
        // 預設輸出資料夾應為對面面板（右面板）。
        if let Some(Modal::Split(dialog)) = &harness.state().modal {
            assert_eq!(dialog.dest_dir, display_path(&right));
        }

        // 切換為「依份數」並設定分成 3 份。
        harness
            .get_by_role_and_label(egui::Role::Button, "By parts")
            .click();
        harness.run();
        if let Some(Modal::Split(dialog)) = &mut harness.state_mut().modal {
            dialog.parts_input = "3".to_string();
        }
        harness.run();

        harness
            .get_by_role_and_label(egui::Role::Button, "Split")
            .click();
        harness.step();
        wait_for_job(&mut harness);

        assert!(right.join("big.bin.001").is_file());
        assert!(right.join("big.bin.002").is_file());
        assert!(right.join("big.bin.003").is_file());
        assert!(right.join("big.bin.crc").is_file());

        // 切到右面板，選取 big.bin.001，再次點工具列「Split」應智慧開啟「合併檔案」對話框。
        harness.state_mut().active = RIGHT;
        let part1_idx = harness.state().panels[RIGHT]
            .active_tab()
            .entries
            .iter()
            .position(|e| e.name == "big.bin.001")
            .unwrap();
        harness.state_mut().panels[RIGHT].active_tab_mut().cursor = part1_idx;
        harness.step();

        harness
            .get_by_role_and_label(
                egui::Role::Button,
                "Split a file into parts or combine split parts",
            )
            .click();
        harness.run();

        assert!(matches!(harness.state().modal, Some(Modal::Combine(_))));
        // 將輸出檔改名為 restored.bin 避免覆寫左面板原檔，再執行合併。
        let restored = left.join("restored.bin");
        if let Some(Modal::Combine(dialog)) = &mut harness.state_mut().modal {
            assert_eq!(dialog.plan.parts.len(), 3);
            assert!(dialog.plan.crc.is_some());
            dialog.dest_file = display_path(&restored);
        }
        harness.run();

        harness
            .get_by_role_and_label(egui::Role::Button, "Combine")
            .click();
        harness.step();
        wait_for_job(&mut harness);

        assert!(harness.state().modal.is_none());
        assert_eq!(std::fs::read(&restored).unwrap(), payload);
        assert!(harness.state().status.contains("OK"));

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn combine_from_ui_reports_crc_mismatch_on_corrupted_part() {
        let root = temp_root("split_combine_mismatch");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        let src = left.join("note.txt");
        std::fs::write(&src, b"0123456789abcdef0123456789abcdef").unwrap();

        let cancel = AtomicBool::new(false);
        let report =
            split_file_controlled(&src, &right, SplitMode::ByParts(2), false, &cancel, |_| {})
                .unwrap();
        // 竄改第二片使 CRC 不符。
        let mut p2 = std::fs::read(&report.parts[1]).unwrap();
        p2[0] ^= 0xFF;
        std::fs::write(&report.parts[1], &p2).unwrap();

        let mut harness = build_harness(&root, &left, &right);
        for _ in 0..3 {
            harness.step();
        }

        harness.state_mut().active = RIGHT;
        let crc_idx = harness.state().panels[RIGHT]
            .active_tab()
            .entries
            .iter()
            .position(|e| e.name == "note.txt.crc")
            .unwrap();
        harness.state_mut().panels[RIGHT].active_tab_mut().cursor = crc_idx;
        harness.step();

        harness.state_mut().start_combine_files();
        harness.run();
        let out_file = left.join("broken.txt");
        if let Some(Modal::Combine(dialog)) = &mut harness.state_mut().modal {
            dialog.dest_file = display_path(&out_file);
        }
        harness.run();

        harness
            .get_by_role_and_label(egui::Role::Button, "Combine")
            .click();
        harness.step();
        wait_for_job(&mut harness);

        assert!(matches!(harness.state().modal, Some(Modal::Message(_))));

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn inline_rename_selects_stem_for_files_and_full_name_for_dirs() {
        assert_eq!(inline_rename_select_len("report.pdf", false), 6);
        assert_eq!(inline_rename_select_len("archive.tar.gz", false), 11);
        assert_eq!(inline_rename_select_len("中文檔案.txt", false), 4);
        assert_eq!(inline_rename_select_len(".gitignore", false), 10);
        assert_eq!(inline_rename_select_len(".env.local", false), 4);
        assert_eq!(inline_rename_select_len("README", false), 6);
        assert_eq!(inline_rename_select_len("trailing.", false), 9);
        assert_eq!(inline_rename_select_len("v1.0.folder", true), 11);
    }

    #[test]
    fn slow_click_inline_rename_renames_file_and_respects_setting() {
        let root = temp_root("slow_click_inline_rename");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("alpha.txt"), b"hello").unwrap();
        std::fs::write(left.join("beta.txt"), b"world").unwrap();

        let mut harness = build_harness(&root, &left, &right);
        for _ in 0..3 {
            harness.step();
        }
        assert!(harness.state().prefs.slow_click_rename);

        let alpha_idx = harness.state().panels[LEFT]
            .active_tab()
            .entries
            .iter()
            .position(|e| e.name == "alpha.txt")
            .unwrap();

        // 第一次點擊設定游標；若原本游標不在該列上不預約。
        harness.state_mut().panels[LEFT].active_tab_mut().cursor = 0;
        harness.state_mut().apply_action(Action::RowClicked {
            panel: LEFT,
            idx: alpha_idx,
            on_name_col: true,
        });
        assert!(harness.state().pending_inline_rename.is_none());

        // 點在非檔名欄位也不應預約。
        harness.state_mut().apply_action(Action::RowClicked {
            panel: LEFT,
            idx: alpha_idx,
            on_name_col: false,
        });
        assert!(harness.state().pending_inline_rename.is_none());

        // 再次點擊已選中列的檔名欄位 → 預約就地編輯。
        harness.state_mut().apply_action(Action::RowClicked {
            panel: LEFT,
            idx: alpha_idx,
            on_name_col: true,
        });
        assert!(harness.state().pending_inline_rename.is_some());

        // 模擬等待雙擊視窗結束，進入就地編輯模式。
        harness
            .state_mut()
            .pending_inline_rename
            .as_mut()
            .unwrap()
            .trigger_at = Instant::now() - Duration::from_millis(10);
        harness.step();
        assert!(harness.state().pending_inline_rename.is_none());
        assert_eq!(
            harness
                .state()
                .inline_rename
                .as_ref()
                .map(|s| s.buffer.as_str()),
            Some("alpha.txt")
        );

        // 嘗試更名為已存在的 beta.txt → 顯示錯誤且保留編輯狀態。
        harness.state_mut().inline_rename.as_mut().unwrap().buffer = "beta.txt".to_string();
        harness.key_press(Key::Enter);
        harness.step();
        assert!(harness.state().inline_rename.is_some());
        assert!(harness.state().status_is_error);
        assert!(left.join("alpha.txt").exists());

        // 改為合法新檔名並按 Enter → 成功更名、游標移至新檔名。
        harness.state_mut().inline_rename.as_mut().unwrap().buffer = "renamed.txt".to_string();
        harness.key_press(Key::Enter);
        harness.step();
        assert!(harness.state().inline_rename.is_none());
        assert!(!left.join("alpha.txt").exists());
        assert!(left.join("renamed.txt").exists());
        assert_eq!(
            harness.state().panels[LEFT]
                .active_tab()
                .cursor_entry()
                .map(|e| e.name.as_str()),
            Some("renamed.txt")
        );

        // 關閉設定開關後，再次點擊已選中列檔名不會預約就地編輯。
        harness.state_mut().prefs.slow_click_rename = false;
        let renamed_idx = harness.state().panels[LEFT].active_tab().cursor;
        harness.state_mut().apply_action(Action::RowClicked {
            panel: LEFT,
            idx: renamed_idx,
            on_name_col: true,
        });
        assert!(harness.state().pending_inline_rename.is_none());

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 建立指向 `name` 的就地編輯狀態（測試用）。
    fn start_inline_rename_for(app: &mut App, panel: usize, name: &str, buffer: &str) {
        let tab_idx = app.panels[panel].active;
        let entry = app.panels[panel]
            .active_tab()
            .entries
            .iter()
            .find(|e| e.name == name)
            .unwrap()
            .clone();
        app.active = panel;
        app.inline_rename = Some(InlineRenameState {
            panel,
            tab_idx,
            path: entry.path.clone(),
            original_name: entry.name.clone(),
            buffer: buffer.to_string(),
            is_dir: entry.is_dir_like(),
            needs_init_focus: true,
            undrawn_frames: 0,
        });
    }

    #[test]
    fn inline_rename_ends_when_row_is_not_drawn() {
        let root = temp_root("inline_rename_offscreen");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        for i in 0..300 {
            std::fs::write(left.join(format!("f{i:03}.txt")), b"x").unwrap();
        }
        let mut harness = build_harness(&root, &left, &right);
        for _ in 0..3 {
            harness.step();
        }
        // 游標在最上方，編輯列（最後一個檔案）不在可視範圍內 → 不應讓鍵盤永久卡在編輯狀態。
        harness.state_mut().panels[LEFT].active_tab_mut().cursor = 0;
        start_inline_rename_for(harness.state_mut(), LEFT, "f299.txt", "f299.txt");
        for _ in 0..3 {
            harness.step();
        }
        assert!(harness.state().inline_rename.is_none());
        assert!(left.join("f299.txt").exists());

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn inline_rename_commit_keeps_cursor_clicked_elsewhere() {
        let root = temp_root("inline_rename_keep_cursor");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        for name in ["alpha.txt", "beta.txt", "gamma.txt"] {
            std::fs::write(left.join(name), b"x").unwrap();
        }
        let mut harness = build_harness(&root, &left, &right);
        for _ in 0..3 {
            harness.step();
        }
        start_inline_rename_for(harness.state_mut(), LEFT, "alpha.txt", "zeta.txt");
        // 模擬同一幀先點選了 beta.txt，再因失焦提交改名（排序會改變）。
        let beta_idx = harness.state().panels[LEFT]
            .active_tab()
            .entries
            .iter()
            .position(|e| e.name == "beta.txt")
            .unwrap();
        harness.state_mut().apply_action(Action::RowClicked {
            panel: LEFT,
            idx: beta_idx,
            on_name_col: true,
        });
        assert!(harness.state().pending_inline_rename.is_none());
        harness.state_mut().commit_inline_rename(false);
        assert!(left.join("zeta.txt").exists());
        assert_eq!(
            harness.state().panels[LEFT]
                .active_tab()
                .cursor_entry()
                .map(|e| e.name.as_str()),
            Some("beta.txt")
        );

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn inline_rename_unchanged_name_with_surrounding_spaces_is_kept() {
        let root = temp_root("inline_rename_spaces");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join(" spaced.txt"), b"x").unwrap();
        let mut harness = build_harness(&root, &left, &right);
        for _ in 0..3 {
            harness.step();
        }
        start_inline_rename_for(harness.state_mut(), LEFT, " spaced.txt", " spaced.txt");
        harness.state_mut().commit_inline_rename(true);
        assert!(harness.state().inline_rename.is_none());
        assert!(left.join(" spaced.txt").exists());
        assert!(!left.join("spaced.txt").exists());

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn sevenz_archive_can_be_browsed_and_viewed_in_ui() {
        use crate::core::archive::{PackFormat, PackOptions, create_archive};

        let root = temp_root("ui_7z");
        let left = root.join("left");
        let right = root.join("right");
        let stage = root.join("stage");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::create_dir_all(stage.join("notes")).unwrap();
        std::fs::write(stage.join("notes/hello.txt"), "hello from 7z").unwrap();

        let archive_path = left.join("pack.7z");
        let opts = PackOptions {
            format: PackFormat::SevenZ,
            compress: true,
            ..Default::default()
        };
        create_archive(&archive_path, &[stage.join("notes")], &opts).unwrap();

        let mut harness = build_harness(&root, &left, &right);
        for _ in 0..3 {
            harness.step();
        }
        // 進入 pack.7z -> notes -> 以 F3 開啟 hello.txt
        let idx = harness.state().panels[LEFT]
            .active_tab()
            .entries
            .iter()
            .position(|e| e.name == "pack.7z")
            .expect("pack.7z present");
        harness.state_mut().activate_row(LEFT, idx);
        assert!(harness.state().panels[LEFT].active_tab().is_archive());
        let dir_idx = harness.state().panels[LEFT]
            .active_tab()
            .entries
            .iter()
            .position(|e| e.name == "notes")
            .expect("notes dir inside 7z");
        harness.state_mut().activate_row(LEFT, dir_idx);
        let file_idx = harness.state().panels[LEFT]
            .active_tab()
            .entries
            .iter()
            .position(|e| e.name == "hello.txt")
            .expect("hello.txt inside 7z");
        harness.state_mut().panels[LEFT]
            .active_tab_mut()
            .set_cursor(file_idx);
        harness.state_mut().view_cursor();
        assert_eq!(harness.state().lister_windows.len(), 1);

        // 切換 Pack 格式時副檔名正確替換
        assert_eq!(
            replace_pack_extension("/tmp/demo.zip", PackFormat::TarZst),
            "/tmp/demo.tar.zst"
        );
        assert_eq!(
            replace_pack_extension("/tmp/demo.tar.zst", PackFormat::SevenZ),
            "/tmp/demo.7z"
        );
        assert_eq!(
            archive_folder_stem(Path::new("/tmp/backup.tar.zst")).as_deref(),
            Some("backup")
        );

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn directory_hotlist_add_jump_manage_and_persist() {
        let root = temp_root("hotlist_ui");
        let left = root.join("left_start");
        let right = root.join("right_start");
        let fav_a = root.join("alpha_proj");
        let fav_b = root.join("beta_deploy");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::create_dir_all(&fav_a).unwrap();
        std::fs::create_dir_all(&fav_b).unwrap();

        let mut harness = build_harness(&root, &left, &right);
        for _ in 0..3 {
            harness.step();
        }
        // 切換到 fav_a / fav_b 並用熱清單「+ Add both panels」加入
        harness.state_mut().navigate_panel(LEFT, &fav_a);
        harness.state_mut().navigate_panel(RIGHT, &fav_b);
        harness.state_mut().start_hotlist(LEFT);
        for _ in 0..4 {
            harness.step();
        }
        harness
            .get_by_role_and_label(egui::Role::Button, "+ Add both panels")
            .click();
        harness.step();
        harness.step();
        assert_eq!(harness.state().hotlist.len(), 1);
        assert!(harness.state().hotlist[0].title.contains("alpha_proj"));

        // 關閉熱清單並移回起始目錄，再重新打開並直接按 Enter 跳回雙面板目標
        harness
            .get_by_role_and_label(egui::Role::Button, "Close")
            .click();
        harness.step();
        harness.state_mut().navigate_panel(LEFT, &left);
        harness.state_mut().navigate_panel(RIGHT, &right);
        assert_eq!(
            harness.state().panels[LEFT].active_tab().path,
            crate::panel::normalize_dir(&left).unwrap()
        );

        harness.state_mut().start_hotlist(LEFT);
        harness.step();
        harness.step();
        harness.key_press(Key::Enter);
        harness.step();
        harness.step();
        assert!(harness.state().modal.is_none());
        assert_eq!(
            harness.state().panels[LEFT].active_tab().path,
            crate::panel::normalize_dir(&fav_a).unwrap()
        );
        assert_eq!(
            harness.state().panels[RIGHT].active_tab().path,
            crate::panel::normalize_dir(&fav_b).unwrap()
        );

        // 驗證確實持久化至測試設定檔
        let saved = Config::try_load(&root.join("test.ini")).unwrap();
        assert_eq!(saved.hotlist.len(), 1);

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn hotlist_imports_wincmd_ini_without_duplicates_and_persists() {
        let root = temp_root("hotlist_import");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        let ini = root.join("wincmd.ini");
        std::fs::write(
            &ini,
            format!(
                "[DirMenu]\nmenu1=&Right\ncmd1=cd {}\nmenu2=Gone\ncmd2=cd {}\nmenu3=Cfg\ncmd3=cm_Config\n",
                right.display(),
                root.join("gone").display()
            ),
        )
        .unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        harness.state_mut().start_hotlist(LEFT);
        let Some(Modal::Hotlist(dialog)) = &mut harness.state_mut().modal else {
            panic!("expected hotlist dialog");
        };
        dialog.managing = true;
        dialog.import_path = ini.display().to_string();
        for (added, duplicates) in [(2, 0), (0, 2)] {
            for _ in 0..4 {
                harness.step();
            }
            harness
                .get_by_role_and_label(egui::Role::Button, "Import")
                .click();
            harness.step();
            harness.step();
            let Some(Modal::Hotlist(dialog)) = &harness.state().modal else {
                panic!("expected hotlist dialog");
            };
            assert_eq!(dialog.missing_flags, [false, true]);
            assert_eq!(
                dialog.notice.as_deref(),
                Some(
                    format!(
                        "Imported {added} bookmark(s), skipped {duplicates} duplicate(s) and 1 unsupported item(s)"
                    )
                    .as_str()
                )
            );
        }
        let saved = Config::try_load(&root.join("test.ini")).unwrap();
        assert_eq!(saved.hotlist.len(), 2);
        assert_eq!(saved.hotlist[0].title, "Right");
        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn view_modes_and_custom_columns_switch_and_persist() {
        let root = temp_root("view_modes_ui");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("doc.txt"), "hello").unwrap();
        // 建立一張合法 2x2 PNG 驗證縮圖模式載入不會崩潰
        let img = image::RgbaImage::from_pixel(2, 2, image::Rgba([20, 120, 220, 255]));
        img.save(left.join("pic.png")).unwrap();

        let mut harness = build_harness(&root, &left, &right);
        for _ in 0..3 {
            harness.step();
        }
        assert_eq!(harness.state().panel_view_modes[LEFT], ViewMode::Full);

        // 切換左面板為 Brief、再切為 Thumbnails（右面板仍保持 Full）
        harness
            .state_mut()
            .set_panel_view_mode(LEFT, ViewMode::Brief);
        harness.step();
        assert_eq!(harness.state().panel_view_modes[LEFT], ViewMode::Brief);
        assert_eq!(harness.state().panel_view_modes[RIGHT], ViewMode::Full);

        harness
            .state_mut()
            .set_panel_view_mode(LEFT, ViewMode::Thumbnails);
        for _ in 0..4 {
            harness.step();
        }
        assert_eq!(harness.state().panel_view_modes[LEFT], ViewMode::Thumbnails);

        // 變更自訂欄位順序與欄寬並儲存設定，再重新載入驗證
        harness.state_mut().prefs.column_order = vec![
            ColumnKind::Date,
            ColumnKind::Size,
            ColumnKind::Ext,
            ColumnKind::Attr,
        ];
        harness.state_mut().prefs.col_width_size = 120.0;
        harness
            .state_mut()
            .set_panel_view_mode(LEFT, ViewMode::Full);
        harness.step();
        harness.state_mut().save_config().unwrap();

        let loaded = Config::try_load(&root.join("test.ini")).unwrap();
        assert_eq!(loaded.column_order[0], ColumnKind::Date);
        assert_eq!(loaded.col_width_size, 120.0);
        assert_eq!(loaded.left_view_mode, ViewMode::Full);

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn settings_toolbar_panel_split_and_italic_persist() {
        let root = temp_root("settings_polish");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();

        let mut harness = build_harness(&root, &left, &right);
        for _ in 0..3 {
            harness.step();
        }
        harness.state_mut().start_settings();
        harness.step();
        if let Some(Modal::Settings(dialog)) = &mut harness.state_mut().modal {
            dialog.settings.italic = true;
            dialog.settings.prefs.panel_split_ratio = 0.6;
            dialog.settings.prefs.left_view_mode = ViewMode::Brief;
            dialog.settings.prefs.right_view_mode = ViewMode::Thumbnails;
            dialog.settings.prefs.hidden_toolbar_buttons =
                vec![ToolbarButton::Help, ToolbarButton::Split];
        }
        for _ in 0..4 {
            harness.step();
        }
        // 即時預覽應反映到 effective_view_mode
        assert_eq!(harness.state().effective_view_mode(LEFT), ViewMode::Brief);
        assert_eq!(
            harness.state().effective_view_mode(RIGHT),
            ViewMode::Thumbnails
        );
        harness
            .get_by_role_and_label(egui::Role::Button, "OK")
            .click();
        harness.step();
        harness.step();
        assert!(harness.state().modal.is_none());

        assert!(harness.state().font_italic);
        assert_eq!(harness.state().panel_view_modes[LEFT], ViewMode::Brief);
        assert_eq!(
            harness.state().panel_view_modes[RIGHT],
            ViewMode::Thumbnails
        );
        assert!((harness.state().prefs.panel_split_ratio - 0.6).abs() < 0.01);

        let loaded = Config::try_load(&root.join("test.ini")).unwrap();
        assert!(loaded.font_italic);
        assert_eq!(loaded.left_view_mode, ViewMode::Brief);
        assert_eq!(loaded.right_view_mode, ViewMode::Thumbnails);
        assert!((loaded.panel_split_ratio - 0.6).abs() < 0.01);
        assert_eq!(
            loaded.hidden_toolbar_buttons,
            vec![ToolbarButton::Help, ToolbarButton::Split]
        );

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn background_transfer_queue_enqueues_multiple_jobs_and_runs_non_blocking() {
        let root = temp_root("btm_enqueue_e2e");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("one.txt"), b"first-payload").unwrap();
        std::fs::write(left.join("two.txt"), b"second-payload").unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        // 先暫停佇列，驗證可以非阻斷式連續從 F5 對話框加入多筆作業。
        harness.state_mut().transfer_queue.set_paused(true);

        let set_cursor = |harness: &mut egui_kittest::Harness<'_, App>, name: &str| {
            let tab = harness.state_mut().panels[LEFT].active_tab_mut();
            let idx = tab.entries.iter().position(|e| e.name == name).unwrap();
            tab.set_cursor(idx);
        };

        // 第一筆：F5 -> Queue (F2)
        set_cursor(&mut harness, "one.txt");
        harness.key_press(Key::F5);
        harness.step();
        harness.step();
        harness
            .get_by_role_and_label(egui::Role::Button, "Queue (F2)")
            .click();
        harness.step();
        harness.step();
        assert!(harness.state().modal.is_none());
        assert!(harness.state().job.is_none());
        assert!(harness.state().transfer_queue.open);
        assert_eq!(harness.state().transfer_queue.pending.len(), 1);

        // 第二筆：主視窗未被鎖定，直接再用 F5 -> Queue (F2) 加入第二筆。
        set_cursor(&mut harness, "two.txt");
        harness.key_press(Key::F5);
        harness.step();
        harness.step();
        harness
            .get_by_role_and_label(egui::Role::Button, "Queue (F2)")
            .click();
        harness.step();
        harness.step();
        assert_eq!(harness.state().transfer_queue.pending.len(), 2);

        // 在 BTM 視窗按 Resume，等待全部背景作業循序完成。
        harness
            .get_by_role_and_label(egui::Role::Button, "Resume")
            .click();
        let deadline = Instant::now() + Duration::from_secs(5);
        while harness.state().transfer_queue.has_unfinished() && Instant::now() < deadline {
            harness.step();
            std::thread::sleep(Duration::from_millis(10));
        }
        harness.step();

        assert!(!harness.state().transfer_queue.has_unfinished());
        assert_eq!(harness.state().transfer_queue.history.len(), 2);
        assert!(
            harness
                .state()
                .transfer_queue
                .history
                .iter()
                .all(|h| h.status == FinishedStatus::Succeeded)
        );
        assert_eq!(
            std::fs::read(right.join("one.txt")).unwrap(),
            b"first-payload"
        );
        assert_eq!(
            std::fs::read(right.join("two.txt")).unwrap(),
            b"second-payload"
        );
        assert!(
            harness.state().panels[RIGHT]
                .active_tab()
                .entries
                .iter()
                .any(|e| e.name == "two.txt")
        );

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn foreground_job_can_pause_and_move_to_background_queue() {
        let root = temp_root("btm_adopt_fg");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();

        let (_tx, rx) = mpsc::channel::<TransferWorkerEvent>();
        let cancel = Arc::new(AtomicBool::new(false));
        let pause_gate = Arc::new(PauseGate::new(false));
        harness.state_mut().job = Some(BackgroundJob {
            kind: JobKind::Copy,
            channel: JobChannel::Transfer {
                item: Box::new(QueuedTransfer {
                    id: 0,
                    kind: TransferJobKind::Copy,
                    summary: "big.bin -> right".to_string(),
                    spec: None,
                    clear_cut_on_success: false,
                }),
                receiver: rx,
            },
            cancel: cancel.clone(),
            pause_gate: pause_gate.clone(),
            progress: JobProgress::default(),
            clear_cut_on_success: false,
            started: Instant::now(),
            paused_accum: Duration::ZERO,
            paused_since: None,
        });
        harness.step();
        harness.step();

        // 在前景進度視窗按 Pause。
        harness
            .get_by_role_and_label(egui::Role::Button, "Pause")
            .click();
        harness.step();
        harness.step();
        assert!(pause_gate.is_paused());

        // 按 Background 移交給 Background Transfer Manager，主視窗 job 解除鎖定。
        harness
            .get_by_role_and_label(egui::Role::Button, "Background")
            .click();
        harness.step();
        harness.step();
        assert!(harness.state().job.is_none());
        assert!(harness.state().transfer_queue.open);
        assert!(harness.state().transfer_queue.active.is_some());
        assert!(harness.state().transfer_queue.is_paused());

        // 測試結束前主動丟棄 active 以避免 Drop 等滿 5 秒 timeout。
        harness.state_mut().transfer_queue.active = None;
        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn closing_window_with_queued_transfers_prompts_confirmation() {
        let root = temp_root("btm_close_confirm");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("queued.txt"), b"data").unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        harness.state_mut().transfer_queue.set_paused(true);
        harness
            .state_mut()
            .transfer_queue
            .enqueue(TransferSpec::Copy {
                sources: vec![left.join("queued.txt")],
                dest_dir: right.clone(),
                policy: ConflictPolicy::Overwrite,
                clear_cut: false,
                rename_to: None,
            });
        harness.step();

        // 模擬視窗關閉請求：因背景佇列有待執行作業，應跳出確認對話框。
        harness
            .input_mut()
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .events
            .push(egui::ViewportEvent::Close);
        harness.step();
        harness.step();
        assert!(harness.state().confirm_close_job);
        assert!(!harness.state().allow_close_with_job);

        // 點「Continue running」應保留佇列並取消關閉。
        harness
            .get_by_role_and_label(egui::Role::Button, "Continue running")
            .click();
        harness.step();
        harness.step();
        assert!(!harness.state().confirm_close_job);
        assert_eq!(harness.state().transfer_queue.pending.len(), 1);

        // 再次觸發關閉並點「Cancel job and exit」：應清空佇列並放行關閉。
        harness
            .input_mut()
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .events
            .push(egui::ViewportEvent::Close);
        harness.step();
        harness.step();
        harness
            .get_by_role_and_label(egui::Role::Button, "Cancel job and exit")
            .click();
        harness.step();
        assert!(harness.state().allow_close_with_job);
        assert!(!harness.state().transfer_queue.has_unfinished());

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn btm_status_badge_visible_shift_f2_ignored_and_long_name_buttons_clickable() {
        let root = temp_root("btm_review_regressions");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        let long_name = format!("{}.txt", "very_long_filename_segment_".repeat(4));
        std::fs::write(left.join(&long_name), b"long").unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        harness.state_mut().transfer_queue.set_paused(true);

        // 選取超長檔名並按 F5 開啟複製對話框。
        let idx = harness.state().panels[LEFT]
            .active_tab()
            .entries
            .iter()
            .position(|e| e.name == long_name)
            .unwrap();
        harness.state_mut().panels[LEFT]
            .active_tab_mut()
            .set_cursor(idx);
        harness.key_press(Key::F5);
        harness.step();
        harness.step();

        // 按 Shift+F2 不可誤觸發加入佇列，對話框應維持開啟。
        harness.key_press_modifiers(egui::Modifiers::SHIFT, Key::F2);
        harness.step();
        assert!(matches!(harness.state().modal, Some(Modal::Transfer(_))));
        assert!(harness.state().transfer_queue.pending.is_empty());

        // 按純 F2 應加入佇列，且因佇列已暫停，狀態列須標註 paused。
        harness.key_press(Key::F2);
        harness.step();
        harness.step();
        assert!(harness.state().modal.is_none());
        assert_eq!(harness.state().transfer_queue.pending.len(), 1);
        assert!(harness.state().status.contains("paused"));
        assert!(harness.state().transfer_queue.open);

        // 先點 Hide 收起 BTM 視窗，再確認底部狀態列的 Queue 徽章在視窗內且可點開。
        harness
            .get_by_role_and_label(egui::Role::Button, "Hide")
            .click();
        harness.step();
        harness.step();
        assert!(!harness.state().transfer_queue.open);

        let badge =
            harness.get_by_role_and_label(egui::Role::Button, "Background Transfer Manager");
        let screen = harness.ctx.content_rect();
        assert!(
            badge.rect().right() <= screen.right() + 1.0,
            "status bar queue badge clipped outside viewport: {:?} vs {:?}",
            badge.rect(),
            screen
        );
        badge.click();
        harness.step();
        harness.step();
        assert!(harness.state().transfer_queue.open);

        // 超長檔名列的右側 Remove 按鈕應保持可見且可點擊。
        harness
            .get_by_role_and_label(egui::Role::Button, "Remove")
            .click();
        harness.step();
        harness.step();
        assert!(harness.state().transfer_queue.pending.is_empty());

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn remote_manager_reorders_saved_connections() {
        let root = temp_root("remote_order");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        let mut harness = build_harness(&root, &left, &right);
        harness.state_mut().remote_profiles = ["one", "two", "three"]
            .map(|name| RemoteProfile {
                name: name.to_string(),
                host: "example.invalid".to_string(),
                ..RemoteProfile::default()
            })
            .into();
        harness.step();
        harness.key_press_modifiers(egui::Modifiers::CTRL, Key::F);
        for _ in 0..4 {
            harness.step();
        }
        let press = |harness: &mut egui_kittest::Harness<'static, App>, label: &str| {
            harness
                .get_by_role_and_label(egui::Role::Button, label)
                .click();
            harness.step();
            harness.step();
            harness
                .state()
                .remote_profiles
                .iter()
                .map(|p| p.name.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(press(&mut harness, "Move Up"), ["one", "two", "three"]);
        assert_eq!(press(&mut harness, "Move Down"), ["two", "one", "three"]);
        assert_eq!(press(&mut harness, "Move Down"), ["two", "three", "one"]);
        assert_eq!(press(&mut harness, "Move Down"), ["two", "three", "one"]);
        let ini = std::fs::read_to_string(root.join("test.ini")).unwrap();
        let pos = |name: &str| ini.find(&format!("remote_name={name}")).unwrap();
        assert!(pos("two") < pos("three") && pos("three") < pos("one"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn sftp_unknown_host_key_needs_confirmation() {
        let root = temp_root("sftp_host_key");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        let spec = crate::core::remote::mock_ssh::start(7);
        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        harness.key_press_modifiers(egui::Modifiers::CTRL, Key::F);
        harness.step();
        fn dialog(app: &mut App) -> &mut RemoteManagerDialog {
            match &mut app.modal {
                Some(Modal::RemoteManager(dialog)) => dialog,
                _ => panic!("remote manager expected"),
            }
        }
        let wait_idle = |harness: &mut egui_kittest::Harness<'static, App>| {
            for _ in 0..500 {
                harness.step();
                if !dialog(harness.state_mut()).connecting {
                    // 讓置中視窗的版面穩定後再點擊按鈕。
                    for _ in 0..4 {
                        harness.step();
                    }
                    return;
                }
                thread::sleep(Duration::from_millis(10));
            }
            panic!("connection attempt did not finish");
        };
        let d = dialog(harness.state_mut());
        d.draft = spec.profile.clone();
        d.port_input = spec.profile.port.to_string();
        d.password = "pass".to_string();
        for _ in 0..4 {
            harness.step();
        }
        harness
            .get_by_role_and_label(egui::Role::Button, "Connect")
            .click();
        harness.step();
        wait_idle(&mut harness);
        harness.get_by_label_contains("SHA256:");

        // Enter 不會信任；必須按下按鈕。
        harness.key_press(Key::Enter);
        harness.step();
        harness.step();
        assert!(dialog(harness.state_mut()).host_key.is_some());
        assert!(!dialog(harness.state_mut()).connecting);

        harness
            .get_by_role_and_label(egui::Role::Button, "Trust and Connect")
            .click();
        harness.step();
        harness.step();
        assert!(dialog(harness.state_mut()).host_key.is_none());
        wait_idle(&mut harness);
        // 金鑰已受信任，模擬伺服器接著拒絕登入。
        assert_eq!(
            dialog(harness.state_mut()).error.as_deref(),
            Some(tr!("SFTP authentication failed."))
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn remote_manager_saves_profile_connects_browses_and_disconnects() {
        use crate::core::remote::mock_ftp::MockFtpServer;

        let root = temp_root("remote_ui_connect");
        let srv_root = root.join("srv");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(srv_root.join("docs")).unwrap();
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(srv_root.join("readme.txt"), b"remote hello").unwrap();
        std::fs::write(srv_root.join("docs/guide.txt"), b"nested guide").unwrap();

        let server = MockFtpServer::start(srv_root.clone());
        let mut harness = build_harness(&root, &left, &right);
        harness.step();

        // 按 Ctrl+F 開啟遠端連線管理員。
        harness.key_press_modifiers(egui::Modifiers::CTRL, Key::F);
        harness.step();
        harness.step();
        assert!(matches!(
            harness.state().modal,
            Some(Modal::RemoteManager(_))
        ));

        // 填入模擬 FTP 伺服器設定與密碼（密碼絕不可寫入 INI）。
        if let Some(Modal::RemoteManager(dialog)) = &mut harness.state_mut().modal {
            dialog.draft = RemoteProfile {
                name: "Lab FTP".to_string(),
                protocol: RemoteProtocol::Ftp,
                host: "127.0.0.1".to_string(),
                port: server.port,
                username: "user".to_string(),
                remote_dir: String::new(),
                key_path: String::new(),
                accept_invalid_certs: false,
            };
            dialog.port_input = server.port.to_string();
            dialog.password = "pass".to_string();
        }
        // 切換協定後視窗高度變化，多跑幾幀讓置中視窗版面穩定再點擊按鈕。
        for _ in 0..4 {
            harness.step();
        }

        // 點擊 Save 儲存連線設定至 test.ini，並確認不含密碼明文。
        harness
            .get_by_role_and_label(egui::Role::Button, "Save")
            .click();
        harness.step();
        harness.step();
        assert_eq!(harness.state().remote_profiles.len(), 1);
        let ini_text = std::fs::read_to_string(root.join("test.ini")).unwrap();
        assert!(ini_text.contains("remote_name=Lab FTP"));
        assert!(ini_text.contains("remote_host=127.0.0.1"));
        assert!(!ini_text.contains("pass"));

        // 點擊 Connect 連線至模擬 FTP 伺服器並等待非同步載入完成。
        harness
            .get_by_role_and_label(egui::Role::Button, "Connect")
            .click();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            harness.step();
            if harness.state().panels[LEFT].active_tab().is_remote()
                && harness.state().modal.is_none()
            {
                break;
            }
            thread::sleep(Duration::from_millis(15));
        }
        assert!(harness.state().panels[LEFT].active_tab().is_remote());
        assert!(harness.state().modal.is_none());
        assert!(
            harness.state().panels[LEFT]
                .active_tab()
                .entries
                .iter()
                .any(|e| e.name == "readme.txt")
        );

        // 進入遠端 docs 子資料夾。
        let docs_idx = harness.state().panels[LEFT]
            .active_tab()
            .entries
            .iter()
            .position(|e| e.name == "docs")
            .unwrap();
        harness.state_mut().activate_row(LEFT, docs_idx);
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            harness.step();
            if harness.state().panels[LEFT]
                .active_tab()
                .remote_location()
                .is_some_and(|r| r.remote_dir == "/docs")
            {
                break;
            }
            thread::sleep(Duration::from_millis(15));
        }
        assert!(
            harness.state().panels[LEFT]
                .active_tab()
                .entries
                .iter()
                .any(|e| e.name == "guide.txt")
        );

        // 點擊路徑列的 Disconnect 按鈕返回本機資料夾。
        harness
            .get_by_role_and_label(egui::Role::Button, "Disconnect")
            .click();
        harness.step();
        harness.step();
        assert!(!harness.state().panels[LEFT].active_tab().is_remote());
        assert!(harness.state().remote_sessions.is_empty());

        drop(harness);
        drop(server);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn remote_panel_supports_download_upload_queue_mkdir_rename_and_delete() {
        use crate::core::remote::mock_ftp::MockFtpServer;

        let root = temp_root("remote_ui_ops");
        let srv_root = root.join("srv");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&srv_root).unwrap();
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(srv_root.join("alpha.txt"), b"from remote").unwrap();
        std::fs::write(right.join("local.txt"), b"from local").unwrap();

        let server = MockFtpServer::start(srv_root.clone());
        let mut harness = build_harness(&root, &left, &right);
        harness.step();

        // 直接以 spec 連線到左面板。
        harness
            .state_mut()
            .spawn_remote_connect(LEFT, server.spec());
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            harness.step();
            if harness.state().panels[LEFT].active_tab().is_remote() {
                break;
            }
            thread::sleep(Duration::from_millis(15));
        }
        assert!(harness.state().panels[LEFT].active_tab().is_remote());

        // 1. 遠端 F7 建立資料夾。
        harness.key_press(Key::F7);
        harness.step();
        harness.step();
        if let Some(Modal::Mkdir(dialog)) = &mut harness.state_mut().modal {
            dialog.name = "new_remote_dir".to_string();
        }
        harness.step();
        harness
            .get_by_role_and_label(egui::Role::Button, "Create")
            .click();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            harness.step();
            if srv_root.join("new_remote_dir").is_dir() && harness.state().remote_tasks.is_empty() {
                break;
            }
            thread::sleep(Duration::from_millis(15));
        }
        assert!(srv_root.join("new_remote_dir").is_dir());

        // 2. 遠端選取 alpha.txt 按 F5 → 按 Queue (F2) 透過背景佇列下載至右面板。
        let alpha_idx = harness.state().panels[LEFT]
            .active_tab()
            .entries
            .iter()
            .position(|e| e.name == "alpha.txt")
            .unwrap();
        harness.state_mut().panels[LEFT]
            .active_tab_mut()
            .set_cursor(alpha_idx);
        harness.key_press(Key::F5);
        harness.step();
        harness.step();
        assert!(matches!(
            harness.state().modal,
            Some(Modal::RemoteTransfer(_))
        ));
        harness.key_press(Key::F2);
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            harness.step();
            if right.join("alpha.txt").exists() && !harness.state().transfer_queue.has_unfinished()
            {
                break;
            }
            thread::sleep(Duration::from_millis(15));
        }
        assert_eq!(
            std::fs::read(right.join("alpha.txt")).unwrap(),
            b"from remote"
        );

        // 3. 切到右面板選取 local.txt 按 F5 → 前景 Upload 上傳至左面板遠端。
        harness.state_mut().transfer_queue.open = false;
        harness.state_mut().active = RIGHT;
        let local_idx = harness.state().panels[RIGHT]
            .active_tab()
            .entries
            .iter()
            .position(|e| e.name == "local.txt")
            .unwrap();
        harness.state_mut().panels[RIGHT]
            .active_tab_mut()
            .set_cursor(local_idx);
        harness.key_press(Key::F5);
        harness.step();
        harness.step();
        assert!(matches!(
            harness.state().modal,
            Some(Modal::RemoteTransfer(_))
        ));
        harness
            .get_by_role_and_label(egui::Role::Button, "Upload")
            .click();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            harness.step();
            if srv_root.join("local.txt").exists()
                && harness.state().job.is_none()
                && harness.state().remote_tasks.is_empty()
                && harness.state().panels[LEFT]
                    .active_tab()
                    .entries
                    .iter()
                    .any(|e| e.name == "local.txt")
            {
                break;
            }
            thread::sleep(Duration::from_millis(15));
        }
        assert_eq!(
            std::fs::read(srv_root.join("local.txt")).unwrap(),
            b"from local"
        );

        // 4. 切回左面板遠端選取 local.txt 按 Shift+F6 改名為 renamed_remote.txt。
        harness.state_mut().active = LEFT;
        let uploaded_idx = harness.state().panels[LEFT]
            .active_tab()
            .entries
            .iter()
            .position(|e| e.name == "local.txt")
            .unwrap();
        harness.state_mut().panels[LEFT]
            .active_tab_mut()
            .set_cursor(uploaded_idx);
        harness.key_press_modifiers(egui::Modifiers::SHIFT, Key::F6);
        harness.step();
        harness.step();
        assert!(matches!(
            harness.state().modal,
            Some(Modal::RemoteRename(_))
        ));
        if let Some(Modal::RemoteRename(dialog)) = &mut harness.state_mut().modal {
            dialog.new_name = "renamed_remote.txt".to_string();
        }
        harness.step();
        harness
            .get_by_role_and_label(egui::Role::Button, "Rename")
            .click();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            harness.step();
            if srv_root.join("renamed_remote.txt").exists()
                && harness.state().remote_tasks.is_empty()
            {
                break;
            }
            thread::sleep(Duration::from_millis(15));
        }
        assert!(srv_root.join("renamed_remote.txt").exists());
        assert!(!srv_root.join("local.txt").exists());

        // 5. 遠端 F8 永久刪除 renamed_remote.txt。
        let ren_idx = harness.state().panels[LEFT]
            .active_tab()
            .entries
            .iter()
            .position(|e| e.name == "renamed_remote.txt")
            .unwrap();
        harness.state_mut().panels[LEFT]
            .active_tab_mut()
            .set_cursor(ren_idx);
        harness.key_press(Key::F8);
        harness.step();
        harness.step();
        assert!(matches!(harness.state().modal, Some(Modal::Delete(_))));
        harness
            .get_by_role_and_label(egui::Role::Button, "Delete permanently")
            .click();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            harness.step();
            if !srv_root.join("renamed_remote.txt").exists()
                && harness.state().job.is_none()
                && harness.state().remote_tasks.is_empty()
            {
                break;
            }
            thread::sleep(Duration::from_millis(15));
        }
        assert!(!srv_root.join("renamed_remote.txt").exists());

        drop(harness);
        drop(server);
        let _ = std::fs::remove_dir_all(&root);
    }
    /// 回歸測試：視窗只有半寬時，工具列換行後不可把檔案面板擠出畫面。
    /// （曾因換行 layout 的交叉軸置中與巢狀 right_to_left，讓工具列撐滿整個視窗高度。）
    #[test]
    fn toolbar_does_not_swallow_window_at_half_width() {
        let root = temp_root("narrow-toolbar");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("a.txt"), b"a").unwrap();

        let startup = StartupPaths {
            left: Some(left.clone()),
            right: Some(right.clone()),
        };
        let config = root.join("test.ini");
        let height = 670.0;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::Vec2::new(604.0, height))
            .build_eframe(move |cc| App::new_with_config(&cc.egui_ctx, startup, Some(config)));
        harness.state_mut().prefs.show_menubar = false;
        // 磁碟機按鈕多時路徑列會多換一行；固定數量，結果才不受本機磁碟機影響。
        harness.state_mut().drives.truncate(1);
        harness.step();
        harness.step();

        let file_top = harness.get_by_label("a.txt").rect().top();
        assert!(
            file_top < height * 0.4,
            "檔案列從 y={file_top} 才開始，工具列佔用過多高度"
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn drag_tab_reorders_and_moves_to_other_panel() {
        let root = temp_root("tab_drag");
        let left = root.join("lefttab");
        let right = root.join("righttab");
        let extra = root.join("extratab");
        for d in [&left, &right, &extra] {
            std::fs::create_dir_all(d).unwrap();
        }
        let mut harness = build_harness(&root, &left, &right);
        harness
            .state_mut()
            .new_tab_panel(LEFT, false, Some(extra.clone()));
        harness.step();

        let drag = |harness: &mut egui_kittest::Harness<'static, App>,
                    from: egui::Pos2,
                    to: egui::Pos2,
                    button: egui::PointerButton| {
            let modifiers = egui::Modifiers::NONE;
            harness
                .input_mut()
                .events
                .push(egui::Event::PointerMoved(from));
            harness.input_mut().events.push(egui::Event::PointerButton {
                pos: from,
                button,
                pressed: true,
                modifiers,
            });
            harness.step();
            for t in [0.25, 0.5, 0.75, 1.0] {
                let pos = from.lerp(to, t);
                harness
                    .input_mut()
                    .events
                    .push(egui::Event::PointerMoved(pos));
                harness.step();
            }
            harness.input_mut().events.push(egui::Event::PointerButton {
                pos: to,
                button,
                pressed: false,
                modifiers,
            });
            harness.step();
            harness.step();
        };
        let tab_rect = |harness: &egui_kittest::Harness<'static, App>, label: &str| {
            harness
                .query_all_by_label(label)
                .map(|n| n.rect())
                .min_by(|a, b| a.left().total_cmp(&b.left()))
                .unwrap()
        };
        let paths = |harness: &egui_kittest::Harness<'static, App>, panel: usize| -> Vec<PathBuf> {
            harness.state().panels[panel]
                .tabs
                .iter()
                .map(|t| t.path.clone())
                .collect()
        };

        // 左面板：把 lefttab 拖到 extratab 右半邊，順序變成 extratab、lefttab。
        let from = tab_rect(&harness, "lefttab").left_center() + egui::vec2(12.0, 0.0);
        let to = tab_rect(&harness, "extratab").right_center() - egui::vec2(20.0, 0.0);
        drag(&mut harness, from, to, egui::PointerButton::Primary);
        assert_eq!(paths(&harness, LEFT).len(), 2);
        assert!(paths(&harness, LEFT)[0].ends_with("extratab"));
        assert!(paths(&harness, LEFT)[1].ends_with("lefttab"));
        assert_eq!(harness.state().panels[LEFT].active, 1);

        // 右鍵與中鍵拖曳不移動分頁。
        let before = paths(&harness, LEFT);
        for button in [egui::PointerButton::Secondary, egui::PointerButton::Middle] {
            let from = tab_rect(&harness, "extratab").left_center() + egui::vec2(12.0, 0.0);
            let to = tab_rect(&harness, "lefttab").right_center() - egui::vec2(20.0, 0.0);
            drag(&mut harness, from, to, button);
            assert_eq!(paths(&harness, LEFT), before, "{button:?}");
        }

        // 放在分頁列右側空白處：移到最後。
        let from = tab_rect(&harness, "extratab").left_center() + egui::vec2(12.0, 0.0);
        let to = tab_rect(&harness, "lefttab").right_center() + egui::vec2(120.0, 0.0);
        drag(&mut harness, from, to, egui::PointerButton::Primary);
        assert!(paths(&harness, LEFT)[1].ends_with("extratab"));

        // 把 extratab 拖到右面板 righttab 左半邊：從左面板移出，插到右面板最前面。
        let from = tab_rect(&harness, "extratab").left_center() + egui::vec2(12.0, 0.0);
        let to = tab_rect(&harness, "righttab").left_center() + egui::vec2(12.0, 0.0);
        drag(&mut harness, from, to, egui::PointerButton::Primary);
        assert_eq!(paths(&harness, LEFT).len(), 1);
        let right_paths = paths(&harness, RIGHT);
        assert_eq!(right_paths.len(), 2);
        assert!(right_paths[0].ends_with("extratab"));
        assert_eq!(harness.state().panels[RIGHT].active, 0);
        assert_eq!(harness.state().active, RIGHT);

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn tab_inline_close_button_and_middle_click_close_tab() {
        let root = temp_root("tab_close");
        let left = root.join("lefttab");
        let right = root.join("righttab");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        let mut harness = build_harness(&root, &left, &right);
        harness.step();

        let click = |harness: &mut egui_kittest::Harness<'static, App>,
                     pos: egui::Pos2,
                     button: egui::PointerButton| {
            let events = &mut harness.input_mut().events;
            events.push(egui::Event::PointerMoved(pos));
            for pressed in [true, false] {
                events.push(egui::Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            harness.step();
            harness.step();
        };
        let first_tab_rect = |harness: &egui_kittest::Harness<'static, App>| {
            harness
                .query_all_by_label("lefttab")
                .map(|n| n.rect())
                .min_by(|a, b| a.left().total_cmp(&b.left()))
                .unwrap()
        };
        let tab_count =
            |harness: &egui_kittest::Harness<'static, App>| harness.state().panels[LEFT].tabs.len();

        // 點分頁本體只切換分頁，不關閉。
        harness.state_mut().new_tab_panel(LEFT, true, None);
        harness.step();
        assert_eq!(tab_count(&harness), 2);
        let pos = first_tab_rect(&harness).left_center() + egui::vec2(12.0, 0.0);
        click(&mut harness, pos, egui::PointerButton::Primary);
        assert_eq!(tab_count(&harness), 2);
        assert_eq!(harness.state().panels[LEFT].active, 0);

        // 點分頁內的 × 關閉該分頁。
        let rect = first_tab_rect(&harness);
        click(
            &mut harness,
            egui::pos2(rect.right() - 16.0, rect.center().y),
            egui::PointerButton::Primary,
        );
        assert_eq!(tab_count(&harness), 1);

        // 中鍵點分頁也會關閉。
        harness.state_mut().new_tab_panel(LEFT, true, None);
        harness.step();
        assert_eq!(tab_count(&harness), 2);
        let pos = first_tab_rect(&harness).center();
        click(&mut harness, pos, egui::PointerButton::Middle);
        assert_eq!(tab_count(&harness), 1);

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }
}
