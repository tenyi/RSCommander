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

use crate::context_menu::ContextMenuAction;
use crate::core::archive::{
    ArchiveFormat, ArchiveTestReport, ExternalArchiveTools, PackFormat, PackOptions,
    archive_listing_is_slow, archive_selection_stats, detect_archive_format, inner_path_from_entry,
    is_archive_file, is_slow_archive, list_archive_directory, read_archive_entry,
    set_external_archive_tools, test_archive_controlled, warm_archive_listing,
};
use crate::core::attrs::{self, AttrChange};
use crate::core::checksum::{
    ChecksumAlgo, ChecksumCreateReport, ChecksumError, ChecksumOutput, ChecksumVerifyReport,
    create_checksums_controlled, default_checksum_path, is_checksum_file,
    verify_checksum_file_controlled,
};
use crate::core::compare::{
    CompareSource, CompareTemp, FileListComparison, compare_file_lists,
    compare_file_lists_recursive, name_key, pick_compare_pair,
};
use crate::core::config::{
    AppIconStyle, ArchiveOpenAction, BOTTOM_BUTTONS, Config, DefaultConflictPolicy, HotlistItem,
    IconTheme, MAX_FONT_SIZE, MIN_FONT_SIZE, MIN_WINDOW_HEIGHT, MIN_WINDOW_WIDTH, TabConfig,
    ThemeMode, ToolbarButton, ViewMode,
};
use crate::core::entry::FileEntry;
use crate::core::fonts::{self, FontEntry};
use crate::core::format::{
    display_path, format_attributes, format_datetime, format_size, format_size_short,
};
use crate::core::listing::{SortColumn, SortOrder};
use crate::core::ops::{
    self, ConflictPolicy, JobProgress, LinkKind, OpError, OpReport, set_verify_copies,
};
use crate::core::platform::{self, DriveInfo, path_key, same_path};
#[cfg(not(test))]
use crate::core::platform::{clipboard_clear, clipboard_read_paths, clipboard_write_paths};
use crate::core::remote::{
    self, RemoteConnectionSpec, RemoteCredentials, RemoteItem, RemoteProfile, RemoteProtocol,
    RemoteSession, format_remote_url, join_remote_path, normalize_remote_path, parent_remote_path,
    validate_remote_segment,
};
use crate::core::rename::{RenamePreset, RenameRules, build_rename_plan, execute_rename_plan};
use crate::core::search::{SearchMatch, SearchProgress};
use crate::core::smb_native::{self, NativeSmbResult, SmbUrl};
use crate::core::split::{
    CombinePlan, CombineReport, CombineVerification, SizeUnit as SplitSizeUnit, SplitError,
    SplitMode, SplitReport, combine_files_controlled, inspect_combine_target, is_combinable_file,
    split_file_controlled,
};
use crate::core::sync::{
    SyncAction, SyncProgress, SyncTask, execute_sync_controlled, validate_sync_roots,
};
use crate::core::undo::{UndoEntry, UndoStack};
use crate::core::watch::DirWatcher;
use crate::core::wincmd;
use crate::dialogs::archive::{
    ArchivePasswordDialog, ExtractDialog, PackDialog, archive_folder_stem, needs_archive_password,
    render_archive_password_dialog, render_extract_dialog, render_pack_dialog,
};
use crate::dialogs::attrs::{
    ChangeAttrsDialog, CreateLinkDialog, render_change_attrs_dialog, render_create_link_dialog,
};
use crate::dialogs::checksum::{
    CreateChecksumDialog, VerifyChecksumDialog, render_create_checksum_dialog,
    render_verify_checksum_dialog,
};
use crate::dialogs::differences::{DifferencesDialog, render_differences_dialog};
use crate::dialogs::file_ops::{
    DeleteDialog, MkdirDialog, NewFileDialog, render_delete_dialog, render_mkdir_dialog,
    render_new_file_dialog,
};
use crate::dialogs::finder::{FinderAdvanced, FinderDialog, FinderTab, render_finder_dialog};
use crate::dialogs::hotlist::{HotlistDialog, render_hotlist_dialog};
use crate::dialogs::multi_rename::{MultiRenameDialog, render_multi_rename_dialog};
use crate::dialogs::remote::{
    PendingHostKey, RemoteManagerDialog, RemoteRenameDialog, RemoteTransferDialog,
    RemoteTransferDirection, render_remote_manager_dialog, render_remote_rename_dialog,
    render_remote_transfer_dialog,
};
use crate::dialogs::simple::{
    CommandHistoryDialog, DrivesDialog, MessageDialog, SelectMaskDialog,
    render_command_history_dialog, render_drives_dialog, render_message_dialog,
    render_select_mask_dialog,
};
use crate::dialogs::split::{
    CombineDialog, SplitDialog, render_combine_dialog, render_split_dialog,
};
use crate::dialogs::sync::{SyncDialog, render_sync_dialog};
use crate::dialogs::transfer::{
    MoveDialog, TransferDialog, TransferKind, named_copy_target, render_move_dialog,
    render_transfer_dialog,
};
use crate::docview::{DocView, is_document_extension};
use crate::drag_out;
use crate::i18n::{self, Language};
use crate::icons::{self, Icon, IconSet};
use crate::keymap::{Command, Keymap, Shortcut};
use crate::lister::{
    ListerHandle, ListerRenderConfig, ListerSource, ListerWindow, MAX_IMAGE_BYTES,
    MAX_LISTER_WINDOWS, ViewerRenderOpts, is_image_extension, load_image_texture,
    quick_view_identity, read_image_file_bytes,
};
use crate::mdview::Markup;
use crate::menu::{AppAction, MenuEntry};
use crate::menubar;
use crate::panel::{ArchiveLocation, ListingContext, Panel, RemoteLocation, Tab, fallback_dir};
use crate::settings_ui::{
    AppPrefs, DisplaySettings, SettingsDialog, SettingsOutcome, SettingsSave, SettingsTab,
    ThemeSettings, color_to_hex, render_settings_dialog as render_settings_ui,
};
use crate::skin::{self, Tone};
use crate::transfer_queue::{
    FinishedStatus, PauseGate, QueuedTransfer, RunningTransfer, TransferFailure, TransferJobKind,
    TransferQueue, TransferSpec, TransferWorkerEvent, spawn_transfer_worker,
};
#[cfg(feature = "update-check")]
use crate::updates::install::{
    LaunchResult, UpdaterStage, WriteCheckError, check_target_writable, detect_install_target,
    launch_updater, relaunch_app,
};
#[cfg(feature = "update-check")]
use crate::updates::{
    DownloadEvent, ExternalUpdaterOutcome, RELEASES_URL, UpdatePoll, UpdateState, now_unix_secs,
};
use crate::viewer::{ViewerContent, content_from_bytes, load_file_prefix};

#[cfg(test)]
use fake_clipboard::{clipboard_clear, clipboard_read_paths, clipboard_write_paths};

mod command_state;
mod panel_ui;

use command_state::CommandState;

pub(crate) const LEFT: usize = 0;
const RIGHT: usize = 1;

/// 使用者自選字型在 `FontDefinitions::font_data` 裡的 key。
const USER_FONT_DATA_KEY: &str = "rsc-user-font-data";

/// 遠端文件預覽可完整下載的最大檔案大小（位元組）。
const MAX_REMOTE_DOCUMENT_BYTES: usize = 32 * 1024 * 1024;

/// 慢點兩下就地編輯檔名的等待時間（確認非雙擊開啟後才進入編輯）。
const SLOW_CLICK_RENAME_DELAY: Duration = Duration::from_millis(400);

/// 計算進入就地編輯檔名時的預設選取字元數（以 Unicode 字元計，供 `egui::text::CCursor` 使用）。
/// 檔案僅預選主檔名（不含最後一個 `.ext` 副檔名）；資料夾、無副檔名檔案、或 `.gitignore` 類隱藏檔則全選。
pub(crate) fn inline_rename_select_len(name: &str, is_dir: bool) -> usize {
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
pub(crate) fn text_gray() -> Color32 {
    by_theme(
        Color32::from_rgb(90, 90, 90),
        Color32::from_rgb(160, 164, 170),
    )
}
pub(crate) fn selected_red() -> Color32 {
    by_theme(
        Color32::from_rgb(176, 0, 0),
        Color32::from_rgb(255, 110, 100),
    )
}
pub(crate) fn error_red() -> Color32 {
    by_theme(
        Color32::from_rgb(190, 30, 30),
        Color32::from_rgb(255, 120, 110),
    )
}
pub(crate) fn accent_blue() -> Color32 {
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
    Document(Box<DocView>),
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
    TestArchive,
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
            JobKind::TestArchive => tr!("Test Archive"),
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
    /// SMB 分享已由系統原生掛載（GVFS / CIFS / UNC / smbfs），直接以本機目錄開啟。
    NativeSmbMounted {
        panel: usize,
        local_path: PathBuf,
        display_url: String,
    },
    /// SMB 網址連線需要使用者輸入帳密，預填遠端連線管理員對話框。
    SmbAuthRequired {
        panel: usize,
        profile: RemoteProfile,
        message: String,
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

/// 進行中的單一非同步遠端控制工作（連線／瀏覽／改名／檢視）。
struct PendingRemoteTask {
    receiver: Receiver<RemoteTaskEvent>,
}

/// 遞迴比對清單的結果；附上比較時的左右資料夾，供套用前確認面板未切換。
struct ListsCompared {
    left_root: PathBuf,
    right_root: PathBuf,
    comparison: FileListComparison,
    /// 標記後另外開啟差異清單。
    show_list: bool,
}

enum JobEvent {
    ListsCompared(Box<ListsCompared>),
    Progress(JobProgress),
    Finished(Result<OpReport, JobFailure>),
    ChecksumCreated(Result<ChecksumCreateReport, ChecksumError>),
    ChecksumVerified(Result<ChecksumVerifyReport, ChecksumError>),
    ArchiveTested(Result<ArchiveTestReport, JobFailure>),
    SplitDone(Result<SplitReport, SplitError>),
    CombineDone(Result<CombineReport, SplitError>),
}

/// 封存檔測試結果最多逐項列出的損壞項目數。
const MAX_LISTED_PROBLEMS: usize = 10;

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

/// 小資料夾在此期間內讀完，畫面直接更新；大資料夾轉為背景讀取，UI 不停頓。
#[cfg(not(test))]
const LISTING_GRACE: Duration = Duration::from_millis(30);
/// 測試預設等到讀完，結果才不受電腦速度影響。
#[cfg(test)]
const LISTING_GRACE: Duration = Duration::from_secs(60);

/// 目前資料夾已被刪除或改名：移到仍存在的最近上層。
fn leave_missing_folder(tab: &mut Tab, err: &std::io::Error, listing: &ListingContext) {
    // 瀏覽封存檔時 tab.path 已是封存檔所在資料夾，先試它本身再往上。
    let mut target = if tab.is_archive() {
        Some(tab.path.clone())
    } else {
        tab.path.parent().map(Path::to_path_buf)
    };
    while let Some(candidate) = target {
        if tab
            .navigate(&candidate, listing.show_hidden, listing.dirs_first)
            .is_ok()
        {
            return;
        }
        target = candidate.parent().map(Path::to_path_buf);
    }
    tab.error = Some(err.to_string());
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
    /// 背景資料夾大小計算頻道（Space / Alt+Shift+Enter），每算完一個資料夾即時寫入 Size 欄。
    dir_size_rx: Option<mpsc::Receiver<DirSizeEvent>>,
    archive_load: Option<ArchiveLoad>,
    /// 「儲存選取」記住的名稱，可在任一面板還原。
    saved_selection: HashSet<String>,
    /// 背景 Branch View（Ctrl+B）子資料夾掃描頻道。
    branch_view_rx: Option<mpsc::Receiver<BranchViewResult>>,
    /// 啟動時設定檔存在但無法讀取：關閉時不自動覆寫它。
    config_load_failed: bool,
    drives: Vec<DriveInfo>,
    /// 3D 擬物化圖示貼圖（檔案列表、磁碟機按鈕）。
    icons: IconSet,
    quick_search: String,
    quick_search_at: Option<Instant>,
    last_window_size: Vec2,
    /// 已於結束流程中寫回設定檔（避免 `on_exit` 與 `Drop` 重複寫入）。
    saved_on_exit: bool,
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
    lister_windows: Vec<ListerHandle>,
    /// 已關閉、等待清除殘留的 Lister 視窗（見 `ListerHandle::release`）。
    closing_listers: Vec<ListerHandle>,
    /// 已拖到其他程式上方、下一個畫面要交給作業系統拖放的檔案。
    os_drag: Option<Vec<PathBuf>>,
    /// 系統拖放會吃掉左鍵放開事件，下次輸入時要補給 egui。
    release_pointer: bool,
    /// 獨立 Lister 視窗遞增 ID，確保每個 ViewportId 唯一。
    next_lister_id: u64,
    /// 比對封存檔內項目時解出的暫存檔，結束程式時刪除。
    compare_temp: CompareTemp,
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
    rename_presets: Vec<RenamePreset>,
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
    /// 讀取資料夾時 UI 最多先等待的時間，超過就轉為背景讀取。
    listing_grace: Duration,
    /// 監看兩側資料夾，其他程式改動檔案時自動更新面板。
    dir_watcher: Option<DirWatcher>,
    /// 掛載或卸載磁碟後由背景送來的新磁碟清單。
    drive_watcher: Option<Receiver<Vec<DriveInfo>>>,
    /// 左／右面板各自的檢視模式（Full / Brief / Thumbnails）。
    panel_view_modes: [ViewMode; 2],
    /// 左／右面板實際可視一頁的項目數（由 `panel_ui` 每幀回寫，供 PageUp/PageDown 使用）。
    panel_page_step: [usize; 2],
    /// 左／右面板縮圖網格每列欄數（表格模式為 1，供方向鍵導覽使用）。
    panel_grid_cols: [usize; 2],
    /// 底部命令列 Tab 補全循環狀態。
    cmdline_completion: Option<CmdlineCompletion>,
    /// 命令列補全後於下一幀將文字游標移至尾端。
    cmdline_cursor_end: bool,
    /// 縮圖檢視模式用的非同步圖片縮圖快取。
    thumbnails: ThumbnailCache,
    /// 右鍵路徑列「編輯路徑」或點擊麵包屑空白區後，於下一幀將游標聚焦至指定面板的路徑輸入框。
    focus_path_input: Option<usize>,
    /// 目前處於路徑文字編輯模式的面板（`None` 時顯示可點擊麵包屑）。
    editing_path: Option<usize>,
    /// 左／右面板是否開啟底部非阻斷式即時快速篩選列。
    quick_filter_open: [bool; 2],
    /// 於下一幀聚焦指定面板的即時快速篩選輸入框。
    focus_quick_filter: Option<usize>,
    /// 安全可逆檔案操作的復原堆疊（`Ctrl+Z`）。
    undo_stack: UndoStack,
    /// 前景移動作業（無覆寫時）的預備復原紀錄，成功後寫入 `undo_stack`。
    pending_move_undo: Option<UndoEntry>,
    /// 跳過確認對話框時（例如關閉刪除／複製確認），暫存待下一幀執行的動作。
    pending_outcome: Option<Outcome>,
    /// 上一幀是否已顯示對話框，用來判斷剛開啟的時機。
    modal_shown: bool,
    /// 等待雙擊視窗結束後觸發就地編輯檔名的預約。
    pending_inline_rename: Option<PendingInlineRename>,
    /// 目前進行中的就地編輯檔名狀態。
    inline_rename: Option<InlineRenameState>,
    /// 系統匣圖示（Windows 通知區域 / macOS 選單列圖示 / Linux 狀態列圖示）。
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    tray: Option<crate::tray::Tray>,
    /// 測試使用隔離設定檔時為 true，避免建立真實 OS 系統匣圖示。
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    isolated_config: bool,
    /// 原生選單項目 ID → 應用程式動作（macOS 選單列與系統匣選單共用）。
    #[allow(dead_code)]
    native_menu_actions: HashMap<String, MenuEntry>,
    /// muda 選單事件（macOS 選單列 / 系統匣）。設了 event handler 後
    /// `MenuEvent::receiver()` 收不到事件，所以由 handler 轉送到這裡。
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    native_menu_rx: Option<Receiver<muda::MenuEvent>>,
    /// Windows 系統匣圖示點擊事件（左鍵／雙擊還原並聚焦主視窗）。
    #[cfg(target_os = "windows")]
    tray_event_rx: Option<Receiver<tray_icon::TrayIconEvent>>,
    /// macOS 原生選單列（維護檢視模式的打勾狀態）。
    #[cfg(target_os = "macos")]
    native_menu: Option<crate::menu_macos::NativeMenu>,
    /// 上次把可用指令同步到原生選單的時間。
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    native_menu_synced: Option<Instant>,
    /// Linux D-Bus 全域選單送回的選單事件。
    #[cfg(target_os = "linux")]
    dbus_menu_rx: Option<Receiver<MenuEntry>>,
    /// Linux D-Bus 全域選單服務；取得 X11 視窗 ID 後用它向桌面環境註冊。
    #[cfg(target_os = "linux")]
    dbus_menu: Option<crate::menu_dbus::DbusMenuHandle>,
    /// KDE Wayland 掛在視窗上的全域選單位址。
    #[cfg(target_os = "linux")]
    wayland_menu: Option<crate::menu_wayland::AppMenu>,
    /// 上次成功檢查更新的 Unix 時間戳（秒）；保留於設定檔中不受 feature 切換影響。
    last_update_check: u64,
    /// 使用者選擇略過的版本標籤；保留於設定檔中不受 feature 切換影響。
    skipped_update: String,
    /// 線上檢查更新狀態。
    #[cfg(feature = "update-check")]
    updates: UpdateState,
    /// 目標目錄無寫入權限時的更新選項確認對話框（Windows 提供 UAC 提權或僅下載）。
    #[cfg(feature = "update-check")]
    update_permission_prompt: Option<UpdatePermissionPrompt>,
    /// 背景作業確認取消並關閉後要接著執行的更新／重啟動作。
    #[cfg(feature = "update-check")]
    pending_update_close_action: Option<PendingUpdateCloseAction>,
    /// 測試輔助：覆寫目標寫入權限檢查結果，避免受限於執行測試的磁碟權限。
    #[cfg(all(test, feature = "update-check"))]
    update_write_check_override: Option<Result<(), WriteCheckError>>,
}

#[cfg(feature = "update-check")]
struct UpdatePermissionPrompt {
    tag: String,
    location: PathBuf,
    reason: WriteCheckError,
}

#[cfg(feature = "update-check")]
enum PendingUpdateCloseAction {
    LaunchUpdater { tag: String, elevate: bool },
    RestartInstalled,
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
        ctx.add_plugin(crate::clipboard_keys::ClipboardKeys);
        crate::mdview::warm_up_in_background();
        // 有顯式指定 config_path_override（例如測試隔離設定檔）時，不可 fallback 讀使用者真實的 user_path()。
        let config_fallback = config_path_override.is_none();
        // 測試使用隔離設定檔時不建立原生選單、系統匣圖示與 D-Bus 服務。
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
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
            external_rar: prefs.external_rar,
        });

        set_verify_copies(prefs.verify_copies);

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
        #[cfg_attr(
            not(any(target_os = "macos", target_os = "linux", target_os = "windows")),
            allow(unused_mut)
        )]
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
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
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
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        let native_menu_rx = if isolated_config {
            None
        } else {
            // 設了 handler 後 muda 不再把事件送進 MenuEvent::receiver()，
            // 因此由 handler 轉送到自己的 channel，並要求重繪避免點擊延遲到下一次輸入。
            let (tx, rx) = mpsc::channel::<muda::MenuEvent>();
            let repaint = ctx.clone();
            muda::MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |event| {
                let _ = tx.send(event);
                repaint.request_repaint();
            })));
            Some(rx)
        };
        #[cfg(target_os = "windows")]
        let tray_event_rx = if isolated_config {
            None
        } else {
            let (tx, rx) = mpsc::channel::<tray_icon::TrayIconEvent>();
            let repaint = ctx.clone();
            tray_icon::TrayIconEvent::set_event_handler(Some(move |event| {
                let _ = tx.send(event);
                repaint.request_repaint();
            }));
            Some(rx)
        };

        let mut app = App {
            panels: [
                Panel::from_tabs(left_tabs, left_active),
                Panel::from_tabs(right_tabs, right_active),
            ],
            active: LEFT,
            cmdline: String::new(),
            cmd_history: cfg.command_history.clone(),
            show_hidden,
            dirs_first,
            modal: None,
            status: tr!(
                "RSCommander {} - F1 Help | Tab switch panel | Insert/Space select",
                env!("CARGO_PKG_VERSION")
            ),
            status_is_error: font_error.is_some(),
            config_path,
            config_fallback,
            space_calc: None,
            dir_size_rx: None,
            archive_load: None,
            saved_selection: HashSet::new(),
            branch_view_rx: None,
            config_load_failed,
            drives: platform::drives(),
            icons: IconSet::new_with_theme(ctx, cfg.icon_theme),
            quick_search: String::new(),
            quick_search_at: None,
            last_window_size: Vec2::new(cfg.window_width, cfg.window_height),
            saved_on_exit: false,
            split_layout: None,
            job: None,
            transfer_queue: TransferQueue::new(),
            confirm_close_job: false,
            allow_close_with_job: false,
            clipboard: None,
            quick_view: None,
            lister_windows: Vec::new(),
            closing_listers: Vec::new(),
            os_drag: None,
            release_pointer: false,
            next_lister_id: 1,
            compare_temp: CompareTemp::default(),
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
            rename_presets: cfg.rename_presets.clone(),
            remote_profiles: cfg.remote_profiles.clone(),
            remote_sessions: HashMap::new(),
            next_remote_session_id: 1,
            remote_tasks: Vec::new(),
            repaint_ctx: None,
            listing_grace: LISTING_GRACE,
            dir_watcher: None,
            drive_watcher: None,
            panel_view_modes: [cfg.left_view_mode, cfg.right_view_mode],
            panel_page_step: [20, 20],
            panel_grid_cols: [1, 1],
            cmdline_completion: None,
            cmdline_cursor_end: false,
            thumbnails: ThumbnailCache::new(),
            focus_path_input: None,
            editing_path: None,
            quick_filter_open: [false, false],
            focus_quick_filter: None,
            undo_stack: UndoStack::new(),
            pending_move_undo: None,
            pending_outcome: None,
            modal_shown: false,
            pending_inline_rename: None,
            inline_rename: None,
            #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
            tray,
            #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
            isolated_config,
            native_menu_actions,
            #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
            native_menu_rx,
            #[cfg(target_os = "windows")]
            tray_event_rx,
            #[cfg(target_os = "macos")]
            native_menu,
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            native_menu_synced: None,
            #[cfg(target_os = "linux")]
            dbus_menu_rx,
            #[cfg(target_os = "linux")]
            dbus_menu,
            #[cfg(target_os = "linux")]
            wayland_menu: None,
            last_update_check: cfg.last_update_check,
            skipped_update: cfg.skipped_update.clone(),
            #[cfg(feature = "update-check")]
            updates: UpdateState::new(),
            #[cfg(feature = "update-check")]
            update_permission_prompt: None,
            #[cfg(feature = "update-check")]
            pending_update_close_action: None,
            #[cfg(all(test, feature = "update-check"))]
            update_write_check_override: None,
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
            auto_check_updates: self.prefs.auto_check_updates,
            update_in_background: self.prefs.update_in_background,
            last_update_check: self.last_update_check,
            skipped_update: self.skipped_update.clone(),
            show_toolbar: self.prefs.show_toolbar,
            show_menubar: self.prefs.show_menubar,
            show_tray_icon: self.prefs.show_tray_icon,
            show_drive_bar: self.prefs.show_drive_bar,
            show_command_line: self.prefs.show_command_line,
            show_function_bar: self.prefs.show_function_bar,
            hide_single_tab: self.prefs.hide_single_tab,
            show_tab_close: self.prefs.show_tab_close,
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
            hidden_bottom_buttons: self.prefs.hidden_bottom_buttons.clone(),
            toolbar_commands: self.prefs.toolbar_commands.clone(),
            name_colors: self.prefs.name_colors.clone(),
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
            verify_copies: self.prefs.verify_copies,
            single_click_open: self.prefs.single_click_open,
            slow_click_rename: self.prefs.slow_click_rename,
            right_click_select: self.prefs.right_click_select,
            left_click_clears_selection: self.prefs.left_click_clears_selection,
            builtin_editor: self.prefs.builtin_editor,
            external_editor: self.prefs.external_editor.clone(),
            builtin_compare: self.prefs.builtin_compare,
            external_compare: self.prefs.external_compare.clone(),
            external_terminal: self.prefs.external_terminal.clone(),
            viewer_word_wrap: self.prefs.viewer_word_wrap,
            viewer_font_size: self.prefs.viewer_font_size,
            viewer_tab_width: self.prefs.viewer_tab_width,
            quick_view_markdown: self.prefs.quick_view_markdown,
            quick_view_window: self.prefs.quick_view_window,
            viewer_max_mb: self.prefs.viewer_max_mb,
            default_pack_format: self.prefs.default_pack_format,
            zip_compress_default: self.prefs.zip_compress_default,
            archive_open_action: self.prefs.archive_open_action,
            extract_to_subfolder: self.prefs.extract_to_subfolder,
            rar_path: self.prefs.rar_path.clone(),
            unrar_path: self.prefs.unrar_path.clone(),
            external_rar: self.prefs.external_rar,
            keymap_preset: self.keymap.preset(),
            shortcuts: self.keymap.overrides(),
            hotlist: self.hotlist.clone(),
            rename_presets: self.rename_presets.clone(),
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

    /// 結束前依設定寫回最新視窗尺寸與分頁狀態；確保 `on_exit` 與 `Drop` 只寫入一次。
    fn save_on_exit_if_needed(&mut self) {
        if !self.saved_on_exit && !self.config_load_failed && self.prefs.save_on_exit {
            self.saved_on_exit = true;
            let _ = self.save_config();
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

    fn listing_context(&self) -> ListingContext {
        let repaint = self.repaint_ctx.clone();
        ListingContext {
            show_hidden: self.show_hidden,
            dirs_first: self.dirs_first,
            grace: self.listing_grace,
            wake: Arc::new(move || {
                if let Some(ctx) = &repaint {
                    ctx.request_repaint();
                }
            }),
        }
    }

    /// 套用已在背景讀完的資料夾清單。
    fn poll_listings(&mut self, ctx: &egui::Context) {
        let loading = |panel: &Panel| panel.tabs.iter().any(Tab::is_loading);
        if !self.panels.iter().any(loading) {
            return;
        }
        // 操作途中更新清單會讓列的位置改變，等結束後再套用。
        if self.modal.is_some()
            || self.inline_rename.is_some()
            || ctx.input(|i| i.pointer.any_down())
            || egui::Popup::is_any_open(ctx)
        {
            ctx.request_repaint_after(Duration::from_millis(300));
            return;
        }
        for panel in [LEFT, RIGHT] {
            for index in 0..self.panels[panel].tabs.len() {
                self.finish_listing(panel, index, Duration::ZERO);
            }
        }
    }

    fn finish_listing(&mut self, panel: usize, index: usize, wait: Duration) {
        let listing = self.listing_context();
        let tab = &mut self.panels[panel].tabs[index];
        let typed = (tab.path_input != tab.display_path()).then(|| tab.path_input.clone());
        let Some(done) = tab.finish_listing(wait, &listing) else {
            return;
        };
        match done.result {
            Ok(()) if done.navigated => {
                let path = display_path(&tab.path);
                self.set_status(tr!("Folder: {}", path));
            }
            // 重新整理不清掉輸入到一半的路徑。
            Ok(()) => {
                if let Some(text) = typed {
                    tab.path_input = text;
                }
            }
            Err(err) if done.navigated => self.set_error(tr!("Cannot open folder: {}", err)),
            Err(err) => leave_missing_folder(tab, &err, &listing),
        }
    }

    /// 等待作用中面板切換完資料夾，讓接下來的按鍵作用在新清單上。
    fn finish_navigation(&mut self) {
        let panel = self.active;
        while self.panels[panel].active_tab().is_navigating() {
            let index = self.panels[panel].active;
            self.finish_listing(panel, index, Duration::from_secs(1));
        }
    }

    fn navigate_panel(&mut self, panel: usize, path: &Path) {
        let listing = self.listing_context();
        let result = self.panels[panel]
            .active_tab_mut()
            .navigate_in_background(path, None, &listing);
        match result {
            Ok(true) => self.set_status(tr!(
                "Folder: {}",
                display_path(&self.panels[panel].active_tab().path)
            )),
            Ok(false) => self.set_status(tr!("Loading folder: {}", display_path(path))),
            Err(err) => {
                if panel == self.active {
                    self.panels[panel].active_tab_mut().path_input =
                        self.panels[panel].active_tab().display_path();
                }
                self.set_error(tr!("Cannot open folder: {}", err));
            }
        }
    }

    /// 切換磁碟。Windows 比照 Total Commander：另一側面板在該磁碟時切到它的資料夾；
    /// 否則目前面板已在該磁碟時留在原處，不在時才切到根目錄。
    fn switch_drive(&mut self, panel: usize, root: &Path) {
        self.active = panel;
        if cfg!(windows) {
            // 面板可能停在網路磁碟機的 UNC 路徑（例如先前存下的分頁），解析後的根目錄也要比對。
            let mut root_keys = vec![path_key(root)];
            root_keys.extend(
                std::fs::canonicalize(root)
                    .ok()
                    .map(|p| path_key(&p))
                    .filter(|key| key.starts_with(r"\\")),
            );
            let path_on_drive = |idx: usize| {
                let tab = self.panels[idx].active_tab();
                let key = path_key(&tab.path);
                (!tab.is_remote() && root_keys.iter().any(|r| Path::new(&key).starts_with(r)))
                    .then(|| tab.path.clone())
            };
            if let Some(path) = path_on_drive(1 - panel) {
                self.navigate_panel(panel, &path);
                return;
            }
            if path_on_drive(panel).is_some() {
                return;
            }
        }
        self.navigate_panel(panel, root);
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
        let listing = self.listing_context();
        let tab = self.panels[panel].active_tab_mut();
        let result = match tab.parent_folder() {
            Some(parent) => tab
                .navigate_in_background(&parent, None, &listing)
                .map(|_| ()),
            None => tab.go_up(show_hidden, dirs_first),
        };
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
        let listing = self.listing_context();
        let tab = self.panels[panel].active_tab_mut();
        let result = match tab.history_folder(false) {
            Some((index, path)) => tab
                .navigate_in_background(&path, Some(index), &listing)
                .map(|_| ()),
            None => tab.go_back(show_hidden, dirs_first),
        };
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
        let listing = self.listing_context();
        let tab = self.panels[panel].active_tab_mut();
        let result = match tab.history_folder(true) {
            Some((index, path)) => tab
                .navigate_in_background(&path, Some(index), &listing)
                .map(|_| ()),
            None => tab.go_forward(show_hidden, dirs_first),
        };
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
        let listing = self.listing_context();
        let tab = self.panels[panel].active_tab_mut();
        if let Err(err) = tab.reload_in_background(&listing) {
            leave_missing_folder(tab, &err, &listing);
        }
    }

    fn start_dir_watcher(&mut self, ctx: &egui::Context) {
        if self.dir_watcher.is_none() {
            let ctx = ctx.clone();
            self.dir_watcher = Some(DirWatcher::spawn(move || ctx.request_repaint()));
        }
    }

    #[cfg(not(test))]
    fn start_drive_watcher(&mut self, ctx: &egui::Context) {
        if self.drive_watcher.is_none() {
            let ctx = ctx.clone();
            self.drive_watcher = Some(crate::core::watch::spawn_drive_watcher(move || {
                ctx.request_repaint()
            }));
        }
    }

    /// 掛載或卸載磁碟後更新磁碟列；按住滑鼠時延後，避免按鈕在點擊途中移位。
    fn poll_drive_watcher(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.pointer.any_down()) {
            return;
        }
        if let Some(drives) = self
            .drive_watcher
            .as_ref()
            .and_then(|rx| rx.try_iter().last())
        {
            self.drives = drives;
        }
    }

    /// 其他程式改動了面板中的資料夾時重新讀取；不改變狀態列、選取與輸入中的路徑。
    fn poll_dir_watcher(&mut self, ctx: &egui::Context) {
        let Some(watcher) = &self.dir_watcher else {
            return;
        };
        let targets = [LEFT, RIGHT].map(|panel| {
            let tab = self.panels[panel].active_tab();
            (!tab.is_archive() && !tab.is_remote() && !tab.in_search_feed())
                .then_some(tab.path.as_path())
        });
        watcher.set_targets(targets);
        let states = [LEFT, RIGHT].map(|panel| {
            watcher
                .latest(panel)
                .filter(|state| targets[panel] == Some(state.path.as_path()))
        });
        // 操作途中重新讀取會讓列的位置改變，等結束後再更新。
        let busy = self.modal.is_some()
            || self.job.is_some()
            || self.inline_rename.is_some()
            || ctx.input(|i| i.pointer.any_down())
            || egui::Popup::is_any_open(ctx);
        for (panel, state) in states.into_iter().enumerate() {
            let Some(state) = state else { continue };
            let tab = self.panels[panel].active_tab_mut();
            let known = tab
                .disk_state
                .as_ref()
                .filter(|known| known.path == state.path);
            match known {
                Some(known) if *known == state => {}
                // 剛進入的資料夾：清單才讀過，只記下狀態。
                None => tab.disk_state = Some(state),
                Some(_) if busy => ctx.request_repaint_after(Duration::from_millis(300)),
                Some(_) => {
                    let typed = (tab.path_input != tab.display_path())
                        .then(|| (tab.path.clone(), tab.path_input.clone()));
                    tab.disk_state = Some(state);
                    self.refresh_panel(panel);
                    let tab = self.panels[panel].active_tab_mut();
                    if let Some((path, text)) = typed
                        && tab.path == path
                    {
                        tab.path_input = text;
                    }
                }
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
            let was_branch = self.panels[self.active].active_tab().in_branch_view();
            let show_hidden = self.show_hidden;
            let dirs_first = self.dirs_first;
            match self.panels[self.active]
                .active_tab_mut()
                .clear_search_feed(show_hidden, dirs_first)
            {
                Ok(()) => self.set_status(if was_branch {
                    tr!("Branch View closed")
                } else {
                    tr!("Refreshed (search results closed)")
                }),
                Err(err) => self.fail(tr!("Cannot open folder"), err),
            }
            return;
        }
        self.panels[self.active].active_tab_mut().clear_dir_sizes();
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
        let next = AfterPassword::Open {
            panel,
            inner_dir: inner_dir.to_string(),
            new_tab: Some(activate),
        };
        if self.defer_slow_archive(panel, zip_path, &next) {
            return;
        }
        if needs_archive_password(zip_path, &[]) {
            self.ask_archive_password(zip_path, next);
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

    /// 大型壓縮 tar 先在背景讀取清單，讀完再執行 `next`；不需要等待時傳回 `false`。
    fn defer_slow_archive(&mut self, panel: usize, zip_path: &Path, next: &AfterPassword) -> bool {
        if !archive_listing_is_slow(zip_path) {
            return false;
        }
        let (tx, rx) = mpsc::channel();
        let (path, repaint) = (zip_path.to_path_buf(), self.repaint_ctx.clone());
        thread::spawn(move || {
            let _ = tx.send(warm_archive_listing(&path));
            if let Some(ctx) = &repaint {
                ctx.request_repaint();
            }
        });
        self.archive_load = Some(ArchiveLoad {
            rx,
            panel,
            zip_path: zip_path.to_path_buf(),
            from: self.archive_load_origin(panel),
            next: next.clone(),
        });
        self.set_status(tr!("Reading archive..."));
        true
    }

    /// 執行等待密碼或背景讀取完成的封存檔動作。
    fn resume_archive_action(&mut self, zip_path: PathBuf, next: AfterPassword) {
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
            AfterPassword::Test { .. } => self.test_archive(&zip_path),
            AfterPassword::Extract { into_subfolder } => {
                self.start_extract_zip_file(into_subfolder);
            }
        }
    }

    /// 開始讀取時的位置；使用者之後移動過就不再自動開啟封存檔。
    fn archive_load_origin(&self, panel: usize) -> (PathBuf, Option<PathBuf>) {
        let tab = self.panels[panel].active_tab();
        let cursor = tab.cursor_entry().map(|entry| entry.path.clone());
        (tab.display_path().into(), cursor)
    }

    fn poll_archive_load(&mut self, ctx: &egui::Context) {
        let Some(load) = &self.archive_load else {
            return;
        };
        let result = match load.rx.try_recv() {
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(100));
                return;
            }
            Ok(result) => result,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(std::io::Error::other(tr!("Calculation failed.")))
            }
        };
        let Some(load) = self.archive_load.take() else {
            return;
        };
        self.set_status("");
        if let Err(err) = result {
            self.set_error(tr!("Cannot open archive: {}", err));
        } else if self.modal.is_none() && self.archive_load_origin(load.panel) == load.from {
            self.resume_archive_action(load.zip_path, load.next);
        }
    }

    fn open_archive_panel(&mut self, panel: usize, zip_path: &Path, inner_dir: &str) {
        let next = AfterPassword::Open {
            panel,
            inner_dir: inner_dir.to_string(),
            new_tab: None,
        };
        if self.defer_slow_archive(panel, zip_path, &next) {
            return;
        }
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
                self.ask_archive_password(zip_path, next);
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
            .iter()
            .find(|w| w.lock().matches_file(&path))
        {
            existing.lock().request_reload_and_focus();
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
            .iter()
            .find(|w| w.lock().matches_archive_entry(&zip_path, &inner_path))
        {
            existing.lock().request_reload_and_focus();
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
        if let Some(existing) = self.lister_windows.iter().find(|w| w.lock().follow_cursor) {
            existing.lock().request_focus();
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
            .push(ListerHandle::new(ListerWindow::new(
                id,
                source,
                follow_cursor,
                word_wrap,
            )));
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
            .retain(|window| window.show(ctx, active_tab, cfg));
    }

    fn close_tab_panel(&mut self, panel: usize, index: usize) {
        if self.panels[panel].tabs.get(index).is_some_and(|t| t.locked) {
            self.set_error(tr!("Cannot close a locked tab. Unlock it first."));
            return;
        }
        if self.panels[panel].tabs.len() <= 1 {
            self.set_error(tr!("At least one tab must remain open."));
            return;
        }
        if self.panels[panel].close_tab(index) {
            self.prune_unused_remote_sessions();
        }
    }

    fn toggle_lock_tab(&mut self, panel: usize, idx: usize) {
        if let Some(tab) = self.panels[panel].tabs.get_mut(idx) {
            tab.locked = !tab.locked;
            if tab.locked {
                self.set_status(tr!("Tab locked."));
            } else {
                self.set_status(tr!("Tab unlocked."));
            }
        }
    }

    fn reopen_closed_tab(&mut self, panel: usize) {
        let show_hidden = self.show_hidden;
        let dirs_first = self.dirs_first;
        if self.panels[panel].reopen_closed_tab(show_hidden, dirs_first) {
            self.sync_tab_sort_prefs();
            self.set_status(tr!("Reopened closed tab."));
        } else {
            self.set_status(tr!("No closed tab to reopen."));
        }
    }

    /// 處理應用程式內拖放或從外部系統拖入的檔案（複製／移動至 `dest_dir`）。
    fn handle_file_drop(
        &mut self,
        target_panel: usize,
        sources: Vec<PathBuf>,
        dest_dir: PathBuf,
        is_move: bool,
    ) {
        if !self.ensure_not_busy() || sources.is_empty() {
            return;
        }
        if self.panels[target_panel].active_tab().is_archive()
            || self.panels[target_panel].active_tab().is_remote()
        {
            self.set_error(tr!("Cannot drop files into an archive or remote folder."));
            return;
        }
        // 檢查是否拖放到相同目錄或資料夾拖進自己／子資料夾內。
        if sources
            .iter()
            .all(|s| s.parent().is_some_and(|p| same_path(p, &dest_dir)))
        {
            self.set_error(tr!("Source and destination folders are the same."));
            return;
        }
        for src in &sources {
            if platform::is_same_or_inside(src, &dest_dir) {
                self.set_error(tr!("Cannot drop a folder into itself or its subfolder."));
                return;
            }
        }
        self.active = target_panel;
        let kind = if is_move {
            TransferKind::Move
        } else {
            TransferKind::Copy
        };
        let base_dir = sources[0]
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| dest_dir.clone());
        if !self.prefs.confirm_transfer {
            let conflicts = ops::collect_conflicts(&sources, &dest_dir);
            let auto_policy = match self.prefs.default_conflict_policy {
                DefaultConflictPolicy::Overwrite => Some(ConflictPolicy::Overwrite),
                DefaultConflictPolicy::Skip => Some(ConflictPolicy::Skip),
                DefaultConflictPolicy::Ask => {
                    conflicts.is_empty().then_some(ConflictPolicy::Overwrite)
                }
            };
            if let Some(policy) = auto_policy {
                self.pending_outcome = Some(Outcome::Transfer {
                    kind,
                    panel: target_panel,
                    sources,
                    dest_dir,
                    policy,
                    cut_after_success: false,
                    rename_to: None,
                    enqueue: false,
                });
                return;
            }
        }
        let named_target = (kind == TransferKind::Copy)
            .then(|| named_copy_target(&sources, &dest_dir))
            .flatten();
        self.modal = Some(Modal::Transfer(TransferDialog {
            kind,
            panel: target_panel,
            sources,
            base_dir,
            target_with_name: named_target.is_some(),
            dest_dir: named_target.unwrap_or_else(|| display_path(&dest_dir)),
            conflicts: None,
            overwrite_flags: Vec::new(),
            error: None,
            cut_after_success: false,
            rename_to: None,
            queue_in_background: false,
        }));
    }

    /// 檔案拖到其他程式的視窗上方時，改由作業系統接手拖放。
    fn drag_files_out(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        if let Some(paths) = self.os_drag.take() {
            let result = drag_out::start(frame, &paths);
            self.release_pointer = true;
            ctx.request_repaint();
            if let Err(err) = result {
                self.set_error(tr!("Cannot start dragging: {}", err));
            }
        } else if egui::DragAndDrop::has_payload_of_type::<FileDragPayload>(ctx)
            && drag_out::cursor(frame).is_some_and(|cursor| !cursor.over_window)
            && let Some(payload) = egui::DragAndDrop::take_payload::<FileDragPayload>(ctx)
        {
            // Windows 拖放期間畫面不會更新；延到下一個畫面再開始，徽章才不會留在畫面上。
            self.os_drag = Some(payload.paths.clone());
            ctx.request_repaint();
        }
    }

    /// 繪製檔案拖曳中的跟隨徽章，以及處理外部作業系統拖入檔案事件。
    fn handle_drag_and_drop_overlay(
        &mut self,
        ctx: &egui::Context,
        frame: &eframe::Frame,
        left_rect: egui::Rect,
        right_rect: egui::Rect,
    ) {
        // 1. 應用程式內檔案拖曳時的游標跟隨提示徽章。
        if let Some(payload) = egui::DragAndDrop::payload::<FileDragPayload>(ctx)
            && let Some(pos) = ctx.pointer_latest_pos()
        {
            let is_move = ctx.input(|i| i.modifiers.shift);
            let text = if is_move {
                tr!("Move {} item(s)", payload.paths.len())
            } else {
                tr!("Copy {} item(s)", payload.paths.len())
            };
            egui::Area::new(egui::Id::unique("file_drag_badge"))
                .order(egui::Order::Tooltip)
                .interactable(false)
                .fixed_pos(pos + egui::vec2(14.0, 14.0))
                .show(ctx, |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        ui.label(RichText::new(text).strong());
                    });
                });
        }

        // 2. 外部作業系統拖曳檔案懸停視覺高亮。
        let hovered_external = ctx.input(|i| !i.raw.hovered_files.is_empty());
        // 系統拖放期間 egui 的游標位置不會更新，改向作業系統查詢。
        let os_drop = hovered_external || ctx.input(|i| !i.raw.dropped_files.is_empty());
        let pointer = os_drop
            .then(|| drag_out::cursor(frame))
            .flatten()
            .map(|cursor| {
                let scale = if cfg!(target_os = "macos") {
                    ctx.zoom_factor()
                } else {
                    ctx.pixels_per_point()
                };
                egui::pos2(cursor.pos.0, cursor.pos.1) / scale
            })
            .or_else(|| ctx.pointer_latest_pos());
        let target_panel = match pointer {
            Some(p) if left_rect.contains(p) => LEFT,
            Some(p) if right_rect.contains(p) => RIGHT,
            _ => self.active,
        };
        if hovered_external {
            // 懸停期間沒有移動事件，定時重繪才能跟上游標所在的面板。
            ctx.request_repaint_after(Duration::from_millis(50));
            let target_rect = if target_panel == LEFT {
                left_rect
            } else {
                right_rect
            };
            let painter = ctx.layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::unique("external_drop_overlay"),
            ));
            painter.rect_filled(target_rect, 4.0, accent_blue().linear_multiply(0.14));
            painter.rect_stroke(
                target_rect,
                4.0,
                egui::Stroke::new(2.5, accent_blue()),
                egui::StrokeKind::Inside,
            );
            painter.text(
                target_rect.center(),
                egui::Align2::CENTER_CENTER,
                tr!("Drop files here to copy (hold Shift to move)"),
                egui::FontId::proportional(15.0),
                accent_blue(),
            );
        }

        // 3. 外部作業系統放開檔案：走與內部拖放一致的複製／移動流程。
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .filter(|p| !p.as_os_str().is_empty())
                .collect()
        });
        if !dropped.is_empty() {
            let is_move = ctx.input(|i| i.modifiers.shift);
            let dest_dir = self.panels[target_panel].active_tab().path.clone();
            self.handle_file_drop(target_panel, dropped, dest_dir, is_move);
        }
    }

    fn middle_click_row(&mut self, panel: usize, idx: usize) {
        self.active = panel;
        let (entry, archive) = {
            let tab = self.panels[panel].active_tab();
            (tab.entries.get(idx).cloned(), tab.archive.clone())
        };
        let Some(entry) = entry else { return };
        if entry.is_parent() {
            return;
        }
        if entry.is_dir_like() {
            if let Some(arch) = archive {
                if let Some(inner) = inner_path_from_entry(&arch.zip_path, &entry.path) {
                    let inner_dir = format!("{}/", inner.trim_matches('/'));
                    self.new_archive_tab_panel(panel, &arch.zip_path, &inner_dir, false);
                    self.set_status(tr!("Opened in new tab: {}", entry.name));
                }
            } else if !self.panels[panel].active_tab().is_remote() {
                self.new_tab_panel(panel, false, Some(entry.path.clone()));
                self.set_status(tr!("Opened in new tab: {}", entry.name));
            }
        } else if archive.is_none()
            && !self.panels[panel].active_tab().is_remote()
            && is_archive_file(&entry.path)
        {
            self.new_archive_tab_panel(panel, &entry.path, "", false);
            self.set_status(tr!("Opened in new tab: {}", entry.name));
        }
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
        } else if !via_shell && opens_as_archive(&entry.path, new_tab) {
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
        } else if opens_as_archive(&entry.path, false) {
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

    fn toggle_select_cursor(&mut self, calc_dir_size: bool) {
        let active = self.active;
        let (cursor, dir_to_calc) = {
            let tab = self.panels[active].active_tab();
            let dir_path = if calc_dir_size && !tab.is_archive() && !tab.is_remote() {
                tab.entries
                    .get(tab.cursor)
                    .filter(|e| e.is_dir() && !e.is_parent())
                    .map(|e| e.path.clone())
            } else {
                None
            };
            (tab.cursor, dir_path)
        };
        let changed = self.panels[active].active_tab_mut().toggle_select(cursor);
        if changed.is_some() {
            self.panels[active].active_tab_mut().move_cursor(1);
        }
        if let Some(dir_path) = dir_to_calc {
            self.spawn_dir_size_calc(active, vec![dir_path], false);
        }
    }

    /// 計算作用中面板所有本機資料夾大小並即時顯示於 `Size` 欄（`Alt+Shift+Enter`）。
    fn calculate_all_dir_sizes(&mut self) {
        let active = self.active;
        if self.panels[active].active_tab().is_remote()
            || self.panels[active].active_tab().is_archive()
        {
            self.set_error(tr!(
                "Folder size calculation is not supported on remote connections."
            ));
            return;
        }
        let dirs: Vec<PathBuf> = self.panels[active]
            .active_tab()
            .entries
            .iter()
            .filter(|e| e.is_dir() && !e.is_parent())
            .map(|e| e.path.clone())
            .collect();
        if dirs.is_empty() {
            return;
        }
        self.spawn_dir_size_calc(active, dirs, true);
        self.set_status(tr!("Calculating folder sizes..."));
    }

    fn spawn_dir_size_calc(&mut self, panel: usize, dirs: Vec<PathBuf>, report_summary: bool) {
        let (tx, rx) = mpsc::channel();
        let repaint = self.repaint_ctx.clone();
        thread::spawn(move || {
            let mut total_bytes = 0u64;
            let count = dirs.len();
            for dir in dirs {
                let (_, bytes) = ops::directory_stats(&dir);
                total_bytes = total_bytes.saturating_add(bytes);
                if tx
                    .send(DirSizeEvent::Folder {
                        panel,
                        path: dir,
                        bytes,
                    })
                    .is_err()
                {
                    return;
                }
                if let Some(ctx) = &repaint {
                    ctx.request_repaint();
                }
            }
            if report_summary {
                let _ = tx.send(DirSizeEvent::Summary { count, total_bytes });
                if let Some(ctx) = &repaint {
                    ctx.request_repaint();
                }
            }
        });
        self.dir_size_rx = Some(rx);
    }

    fn poll_dir_sizes(&mut self, ctx: &egui::Context) {
        let Some(rx) = self.dir_size_rx.take() else {
            return;
        };
        let show_hidden = self.show_hidden;
        let dirs_first = self.dirs_first;
        let mut keep = true;
        loop {
            match rx.try_recv() {
                Ok(DirSizeEvent::Folder { panel, path, bytes }) => {
                    self.panels[panel].active_tab_mut().apply_dir_size(
                        &path,
                        bytes,
                        show_hidden,
                        dirs_first,
                    );
                    ctx.request_repaint();
                }
                Ok(DirSizeEvent::Summary { count, total_bytes }) => {
                    self.set_status(tr!(
                        "Calculated {} folder(s) ({})",
                        count,
                        format_size_short(total_bytes)
                    ));
                    ctx.request_repaint();
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(60));
                    break;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    keep = false;
                    break;
                }
            }
        }
        if keep {
            self.dir_size_rx = Some(rx);
        }
    }

    /// 切換 `Ctrl+B` Branch View（分支攤平檢視）：遞迴收集目前目錄及子目錄所有檔案。
    fn toggle_branch_view(&mut self) {
        let active = self.active;
        let show_hidden = self.show_hidden;
        let dirs_first = self.dirs_first;
        if self.panels[active].active_tab().in_branch_view() {
            match self.panels[active]
                .active_tab_mut()
                .clear_search_feed(show_hidden, dirs_first)
            {
                Ok(()) => self.set_status(tr!("Branch View closed")),
                Err(err) => self.fail(tr!("Cannot open folder"), err),
            }
            return;
        }
        if self.panels[active].active_tab().is_archive()
            || self.panels[active].active_tab().is_remote()
        {
            self.set_error(tr!("Branch View is only available for local folders."));
            return;
        }
        let root = self.panels[active].active_tab().path.clone();
        let (tx, rx) = mpsc::channel();
        let repaint = self.repaint_ctx.clone();
        thread::spawn(move || {
            let (items, truncated) = collect_branch_view_entries(&root, show_hidden);
            let _ = tx.send(BranchViewResult {
                panel: active,
                root,
                items,
                truncated,
            });
            if let Some(ctx) = &repaint {
                ctx.request_repaint();
            }
        });
        self.branch_view_rx = Some(rx);
        self.set_status(tr!("Scanning subfolders for Branch View..."));
    }

    fn poll_branch_view(&mut self, ctx: &egui::Context) {
        let Some(rx) = self.branch_view_rx.take() else {
            return;
        };
        match rx.try_recv() {
            Ok(res) => {
                let show_hidden = self.show_hidden;
                let dirs_first = self.dirs_first;
                let count = self.panels[res.panel].active_tab_mut().set_branch_view(
                    res.root,
                    res.items,
                    show_hidden,
                    dirs_first,
                );
                if res.truncated {
                    self.set_status(tr!("Branch View: {} file(s) (limit reached)", count));
                } else {
                    self.set_status(tr!("Branch View: {} file(s)", count));
                }
                ctx.request_repaint();
            }
            Err(mpsc::TryRecvError::Empty) => {
                self.branch_view_rx = Some(rx);
                ctx.request_repaint_after(Duration::from_millis(60));
            }
            Err(mpsc::TryRecvError::Disconnected) => {}
        }
    }

    fn view_cursor(&mut self) {
        let active = self.active;
        let entry = self.panels[active].active_tab().view_target().cloned();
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
        let entry = self.panels[active].active_tab().view_target().cloned();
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
        let started = if self.prefs.builtin_editor {
            platform::edit_file_builtin(&entry.path)
        } else {
            platform::edit_file_with(&entry.path, &self.prefs.external_editor)
        };
        match started {
            Ok(()) => self.set_status(tr!("Editing: {}", entry.name)),
            Err(err) => self.set_error(tr!("Cannot start the text editor: {}", err)),
        }
    }

    /// 顯示作用對象的屬性；勾選多項時顯示合計，游標在 `..` 時顯示上層資料夾。
    fn show_properties(&mut self) {
        let tab = self.panels[self.active].active_tab();
        let mut targets = tab.targets();
        if targets.len() > 1 {
            let files = targets.iter().filter(|e| !e.is_dir_like());
            let (count, bytes) = files.fold((0usize, 0u64), |(n, sum), e| (n + 1, sum + e.size));
            let mut text = tr!("Files: {}\n", count);
            text.push_str(&tr!("Folders: {}\n", targets.len() - count));
            text.push_str(&tr!(
                "Size of files: {} bytes ({})\n",
                format_size(bytes),
                format_size_short(bytes)
            ));
            let title = tr!("{} item(s)", targets.len());
            self.show_message(tr!("Properties - {}", title), text);
            return;
        }
        let entry = targets.pop().or_else(|| tab.cursor_entry().cloned());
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

    /// 開啟「修改屬性／權限／時間」對話框（Change Attributes / chmod）。
    fn start_change_attributes(&mut self) {
        if !self.ensure_not_busy() {
            return;
        }
        let active = self.active;
        if self.panels[active].active_tab().is_archive()
            || self.panels[active].active_tab().is_remote()
        {
            self.set_error(tr!(
                "Changing attributes is only available for local files."
            ));
            return;
        }
        let targets = self.panels[active].active_tab().targets();
        if targets.is_empty() {
            self.set_error(tr!("No file or folder selected."));
            return;
        }
        let has_dirs = targets.iter().any(|e| e.is_dir());
        let paths: Vec<PathBuf> = targets.into_iter().map(|e| e.path).collect();
        let snap = attrs::inspect_attrs(&paths[0]).ok();
        let readonly = snap.as_ref().is_some_and(|s| s.readonly);
        #[cfg(windows)]
        let (hidden, archive, system) = snap
            .as_ref()
            .map(|s| (s.hidden, s.archive, s.system))
            .unwrap_or((false, false, false));
        #[cfg(unix)]
        let unix_mode_text = snap
            .as_ref()
            .and_then(|s| s.unix_mode)
            .map(|m| format!("{m:04o}"))
            .unwrap_or_else(|| "0644".to_string());
        let modified_text = snap
            .as_ref()
            .map(|s| s.modified_text.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                format!("{}:00", format_datetime(Some(std::time::SystemTime::now())))
            });

        self.modal = Some(Modal::ChangeAttributes(ChangeAttrsDialog {
            panel: active,
            targets: paths,
            has_dirs,
            change_readonly: false,
            readonly,
            #[cfg(windows)]
            change_hidden: false,
            #[cfg(windows)]
            hidden,
            #[cfg(windows)]
            change_archive: false,
            #[cfg(windows)]
            archive,
            #[cfg(windows)]
            change_system: false,
            #[cfg(windows)]
            system,
            #[cfg(unix)]
            change_unix_mode: false,
            #[cfg(unix)]
            unix_mode_text,
            change_modified: false,
            modified_text,
            recursive: false,
            error: None,
        }));
    }

    /// 開啟「建立符號連結／硬連結」對話框（Create Link）。
    fn start_create_link(&mut self) {
        if !self.ensure_not_busy() {
            return;
        }
        let active = self.active;
        if self.panels[active].active_tab().is_archive()
            || self.panels[active].active_tab().is_remote()
        {
            self.set_error(tr!("Creating links is only available for local files."));
            return;
        }
        let Some(entry) = self.panels[active]
            .active_tab()
            .cursor_entry()
            .filter(|e| e.is_selectable())
            .cloned()
        else {
            self.set_error(tr!("No file or folder selected."));
            return;
        };
        let target_is_dir = entry.is_dir();
        let other_tab = self.panels[1 - active].active_tab();
        let dest_dir = if !other_tab.is_archive() && !other_tab.is_remote() {
            other_tab.path.clone()
        } else {
            self.panels[active].active_tab().path.clone()
        };
        let default_name = if same_path(&dest_dir, &self.panels[active].active_tab().path) {
            format!("{} - Link", entry.name)
        } else {
            entry.name.clone()
        };
        let default_link = dest_dir.join(default_name);
        self.modal = Some(Modal::CreateLink(CreateLinkDialog {
            panel: active,
            target: entry.path,
            target_is_dir,
            kind: LinkKind::Symlink,
            link_path: display_path(&default_link),
            error: None,
        }));
    }

    /// 復原最近一筆安全可逆的檔案操作（`Ctrl+Z`）。
    fn perform_undo(&mut self) {
        if !self.ensure_not_busy() {
            return;
        }
        match self.undo_stack.undo_last() {
            Ok(msg) => {
                self.refresh_both_active_panels();
                self.set_status(msg);
            }
            Err(err) => self.set_error(err),
        }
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
        let named_target = named_copy_target(&targets, &dest);
        self.modal = Some(Modal::Transfer(TransferDialog {
            kind: TransferKind::Copy,
            panel: active,
            sources: targets,
            base_dir,
            target_with_name: named_target.is_some(),
            dest_dir: named_target.unwrap_or_else(|| display_path(&dest)),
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
            target_with_name: false,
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
                target_with_name: false,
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
        let active = self.active;
        self.quick_filter_open[active] = true;
        self.focus_quick_filter = Some(active);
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
            presets: self.rename_presets.clone(),
            preset_name: String::new(),
            needs_save: false,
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
        let write_result = clipboard_write_paths(&paths, cut);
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
        let system = clipboard_read_paths();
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
        let named_target = (!cut)
            .then(|| named_copy_target(&paths, &base_dir))
            .flatten();
        self.modal = Some(Modal::Transfer(TransferDialog {
            kind: if cut {
                TransferKind::Move
            } else {
                TransferKind::Copy
            },
            panel: active,
            sources: paths,
            target_with_name: named_target.is_some(),
            dest_dir: named_target.unwrap_or_else(|| display_path(&base_dir)),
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
    /// 開啟位置（另一個面板或獨立視窗）依 `quick_view_window` 設定。
    fn toggle_quick_view(&mut self) {
        if self.quick_view.is_some() {
            self.quick_view = None;
            self.set_status(tr!("Quick View closed"));
        } else if self.lister_windows.iter().any(|w| w.lock().follow_cursor) {
            self.lister_windows.retain(|w| !w.lock().follow_cursor);
            self.set_status(tr!("Quick View closed"));
        } else if self.prefs.quick_view_window {
            self.pop_out_quick_view();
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
            mask_regex: false,
            contains_regex: false,
            duplicates: false,
            unreadable: 0,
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
        self.panels[panel].active_tab_mut().focus_name(&name);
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
        if results.iter().any(|item| item.group.is_some()) {
            // 面板會重新排序；依大小排列才能讓同一組重複檔相鄰。
            let tab = self.panels[panel].active_tab_mut();
            tab.sort_column = SortColumn::Size;
            tab.sort_order = SortOrder::Descending;
        }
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
        let Some((left, right)) = self.pick_compare_files() else {
            return;
        };
        let started = if self.prefs.builtin_compare {
            platform::compare_files_builtin(&left, &right)
        } else {
            platform::compare_files_with(&left, &right, &self.prefs.external_compare)
        };
        match started {
            Ok(()) => {
                let name = |path: &Path| {
                    path.file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned()
                };
                self.set_status(tr!("Comparing: {} <-> {}", name(&left), name(&right)));
            }
            Err(err) => self.set_error(tr!("Cannot start the compare tool: {}", err)),
        }
    }

    /// 要比對的左右檔案；封存檔內的項目會先解到暫存檔。無法比對時顯示原因並回傳 `None`。
    fn pick_compare_files(&mut self) -> Option<(PathBuf, PathBuf)> {
        if !self.ensure_not_busy() {
            return None;
        }
        if self.panels[LEFT].active_tab().is_remote() || self.panels[RIGHT].active_tab().is_remote()
        {
            self.set_error(tr!(
                "Compare by content is not available for remote panels."
            ));
            return None;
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
                return None;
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
                    return None;
                }
                Err(err) => {
                    self.set_error(tr!("Cannot open {}: {}", display_path(path), err));
                    return None;
                }
            }
        }
        let result = self
            .compare_temp
            .local_path(&left_source)
            .and_then(|left| Ok((left, self.compare_temp.local_path(&right_source)?)));
        match result {
            Ok(pair) => Some(pair),
            Err(err) => {
                self.set_error(tr!("Compare failed: {}", err));
                None
            }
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

    /// 差異清單：與 Shift+F2 相同的比較與標記，另外開啟對話框列出每個差異與原因。
    fn start_list_differences(&mut self) {
        let Some((left_root, right_root)) = self.prepare_compare_lists() else {
            return;
        };
        match compare_file_lists(&left_root, &right_root, self.show_hidden) {
            Ok(comparison) => {
                self.apply_list_comparison(&comparison, false);
                self.open_differences(&comparison, left_root, right_root, false);
            }
            Err(err) => self.set_error(tr!("Compare file lists failed: {}", err)),
        }
    }

    fn open_differences(
        &mut self,
        comparison: &FileListComparison,
        left_root: PathBuf,
        right_root: PathBuf,
        recursive: bool,
    ) {
        self.modal = Some(Modal::Differences(DifferencesDialog::new(
            comparison, left_root, right_root, recursive,
        )));
    }

    /// 把兩側面板的游標移到指定名稱的項目；沒有該項目的一側維持不動。
    fn point_panels_at(&mut self, name: &str, is_dir: bool) {
        let key = name_key(name);
        for panel in [LEFT, RIGHT] {
            let tab = self.panels[panel].active_tab_mut();
            if let Some(index) = tab.entries.iter().position(|entry| {
                !entry.is_parent() && entry.is_dir_like() == is_dir && name_key(&entry.name) == key
            }) {
                tab.set_cursor(index);
            }
        }
    }

    /// Compare file lists 含子資料夾：在背景遞迴掃描，完成後標記檔案與有差異的資料夾。
    /// `show_list` 時完成後另外開啟差異清單。
    fn spawn_compare_lists_job(&mut self, ctx: &egui::Context, show_list: bool) {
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
                    show_list,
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
        // 比較結果要標記在最新的清單上，這裡必須等到讀完。
        let listing = self.listing_context();
        for panel in [LEFT, RIGHT] {
            let tab = self.panels[panel].active_tab_mut();
            if let Err(err) = tab.reload(listing.show_hidden, listing.dirs_first) {
                leave_missing_folder(tab, &err, &listing);
            }
        }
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
                work_ratio: None,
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
    /// 若為 SMB 且指定了分享名稱，優先嘗試系統原生掛載，不可用時自動退回純 Rust `smb2`。
    fn spawn_remote_connect(&mut self, panel: usize, spec: RemoteConnectionSpec) {
        let (tx, rx) = mpsc::channel();
        let repaint = self.repaint_ctx.clone();
        self.remote_tasks.push(PendingRemoteTask { receiver: rx });
        self.set_status(tr!("Connecting to {}...", spec.profile.endpoint_label()));
        thread::spawn(move || {
            let native_event = if spec.profile.protocol == RemoteProtocol::Smb
                && let Some(smb_url) = SmbUrl::from_profile(&spec.profile)
                && smb_url.share.is_some()
            {
                match smb_native::try_connect_native(&smb_url, Some(&spec.credentials)) {
                    NativeSmbResult::Mounted(local_path) => {
                        Some(RemoteTaskEvent::NativeSmbMounted {
                            panel,
                            local_path,
                            display_url: smb_url.display_url(),
                        })
                    }
                    NativeSmbResult::AuthFailed(err) | NativeSmbResult::AuthRequired(err) => {
                        Some(RemoteTaskEvent::ConnectFailed(err))
                    }
                    NativeSmbResult::Unavailable => None,
                }
            } else {
                None
            };
            let event = match native_event {
                Some(ev) => ev,
                None => match RemoteSession::connect(spec.clone()) {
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
                },
            };
            let _ = tx.send(event);
            if let Some(ctx) = repaint {
                ctx.request_repaint();
            }
        });
    }

    /// 由路徑列或命令列輸入 `smb://...` 觸發的連線：
    /// 有原生掛載（GVFS / CIFS / UNC / smbfs）優先使用，無原生時退回內建純 Rust `smb2`。
    fn spawn_smb_url_connect(&mut self, panel: usize, smb_url: SmbUrl) {
        let (tx, rx) = mpsc::channel();
        let repaint = self.repaint_ctx.clone();
        self.remote_tasks.push(PendingRemoteTask { receiver: rx });
        let display_url = smb_url.display_url();
        self.set_status(tr!("Connecting to {}...", display_url));
        thread::spawn(move || {
            let profile = smb_url.to_remote_profile();
            let event = match smb_native::try_connect_native(&smb_url, None) {
                NativeSmbResult::Mounted(local_path) => RemoteTaskEvent::NativeSmbMounted {
                    panel,
                    local_path,
                    display_url,
                },
                NativeSmbResult::AuthRequired(message) | NativeSmbResult::AuthFailed(message) => {
                    RemoteTaskEvent::SmbAuthRequired {
                        panel,
                        profile,
                        message,
                    }
                }
                NativeSmbResult::Unavailable => {
                    if smb_url.username.is_some() {
                        RemoteTaskEvent::SmbAuthRequired {
                            panel,
                            profile,
                            message: tr!("Enter credentials to connect to {}", display_url),
                        }
                    } else {
                        let spec = RemoteConnectionSpec {
                            profile: profile.clone(),
                            credentials: RemoteCredentials::default(),
                        };
                        match RemoteSession::connect(spec) {
                            Ok((session, initial_dir)) => match session.list_dir(&initial_dir) {
                                Ok(entries) => RemoteTaskEvent::Connected {
                                    panel,
                                    session,
                                    remote_dir: initial_dir,
                                    entries,
                                },
                                Err(err) => {
                                    session.disconnect();
                                    if err.kind() == std::io::ErrorKind::PermissionDenied {
                                        RemoteTaskEvent::SmbAuthRequired {
                                            panel,
                                            profile,
                                            message: err.to_string(),
                                        }
                                    } else {
                                        RemoteTaskEvent::ConnectFailed(err.to_string())
                                    }
                                }
                            },
                            Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
                                RemoteTaskEvent::SmbAuthRequired {
                                    panel,
                                    profile,
                                    message: err.to_string(),
                                }
                            }
                            Err(err) => RemoteTaskEvent::ConnectFailed(err.to_string()),
                        }
                    }
                }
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
        } else if is_document_extension(&display_name)
            && total_size <= MAX_REMOTE_DOCUMENT_BYTES as u64
        {
            // 文件必須完整才能解析；太大的檔案退回一般的開頭預覽。
            MAX_REMOTE_DOCUMENT_BYTES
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
                RemoteTaskEvent::NativeSmbMounted {
                    panel,
                    local_path,
                    display_url,
                } => {
                    if matches!(self.modal, Some(Modal::RemoteManager(_))) {
                        self.modal = None;
                    }
                    self.drives = platform::drives();
                    if self.panels[panel].active_tab().is_remote() {
                        let show_hidden = self.show_hidden;
                        let dirs_first = self.dirs_first;
                        let _ = self.panels[panel]
                            .active_tab_mut()
                            .leave_remote(show_hidden, dirs_first);
                        self.prune_unused_remote_sessions();
                    }
                    self.active = panel;
                    self.navigate_panel(panel, &local_path);
                    self.set_status(tr!("Connected to {} (native)", display_url));
                }
                RemoteTaskEvent::SmbAuthRequired {
                    panel,
                    profile,
                    message,
                } => {
                    let matched = self.remote_profiles.iter().position(|p| {
                        p.protocol == RemoteProtocol::Smb
                            && p.host.eq_ignore_ascii_case(&profile.host)
                            && p.port == profile.port
                            && p.remote_dir.eq_ignore_ascii_case(&profile.remote_dir)
                    });
                    let mut draft = profile;
                    if let Some(idx) = matched
                        && draft.username.is_empty()
                    {
                        draft.username = self.remote_profiles[idx].username.clone();
                    }
                    let port_input = draft.port.to_string();
                    self.modal = Some(Modal::RemoteManager(RemoteManagerDialog {
                        panel,
                        profiles: self.remote_profiles.clone(),
                        selected: matched,
                        draft,
                        port_input,
                        password: String::new(),
                        connecting: false,
                        host_key: None,
                        error: Some(message.clone()),
                        needs_save: false,
                    }));
                    self.set_status(message);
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
        // 若是無覆寫的本機移動作業，預備復原紀錄，待移動成功時寫入 undo_stack。
        self.pending_move_undo = match &spec {
            TransferSpec::MoveSingle {
                source,
                target,
                overwrite: false,
            } if !target.exists() => Some(UndoEntry::Rename {
                from: source.clone(),
                to: target.clone(),
            }),
            TransferSpec::MoveToDir {
                sources, dest_dir, ..
            } if ops::collect_conflicts(sources, dest_dir).is_empty() => {
                let pairs: Vec<(PathBuf, PathBuf)> = sources
                    .iter()
                    .filter_map(|s| s.file_name().map(|n| (s.clone(), dest_dir.join(n))))
                    .collect();
                (!pairs.is_empty()).then_some(UndoEntry::Move { pairs })
            }
            _ => None,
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
                    let _ = clipboard_clear();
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
            ArchiveTested(Result<ArchiveTestReport, JobFailure>),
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
                        Ok(JobEvent::ArchiveTested(result)) => {
                            finished = Some((
                                job.kind,
                                JobDone::ArchiveTested(result),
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
                if kind == JobKind::Move
                    && report.skipped == 0
                    && let Some(entry) = self.pending_move_undo.take()
                {
                    self.undo_stack.push(entry);
                } else {
                    self.pending_move_undo = None;
                }
                if clear_cut {
                    let had_system = self
                        .clipboard
                        .as_ref()
                        .map(|clip| clip.system)
                        .unwrap_or(false);
                    self.clipboard = None;
                    if had_system {
                        let _ = clipboard_clear();
                    }
                }
                self.set_status(format_job_success(kind, &report));
            }
            JobDone::ArchiveTested(Ok(report)) if report.problems.is_empty() => {
                self.set_status(tr!(
                    "Archive is OK: {} file(s), {}",
                    report.files,
                    format_size(report.bytes)
                ));
            }
            JobDone::ArchiveTested(Ok(report)) => {
                let mut lines: Vec<String> = report
                    .problems
                    .iter()
                    .take(MAX_LISTED_PROBLEMS)
                    .map(|(name, error)| format!("{name}: {error}"))
                    .collect();
                if report.problems.len() > MAX_LISTED_PROBLEMS {
                    lines.push(tr!(
                        "... and {} more",
                        report.problems.len() - MAX_LISTED_PROBLEMS
                    ));
                }
                self.fail(tr!("The archive is damaged"), lines.join("\n"));
            }
            JobDone::ArchiveTested(Err(JobFailure::Cancelled(_))) => {
                self.set_status(tr!("{} cancelled", kind.title()));
            }
            JobDone::ArchiveTested(Err(JobFailure::Message(message))) => {
                self.fail(tr!("{} failed", kind.title()), message);
            }
            JobDone::Standard(Err(JobFailure::Cancelled(report))) => {
                self.pending_move_undo = None;
                self.set_status(format_job_cancelled(kind, &report));
            }
            JobDone::Standard(Err(JobFailure::Message(message))) => {
                self.pending_move_undo = None;
                self.fail(tr!("{} failed", kind.title()), message);
            }
            JobDone::ListsCompared(result) => {
                if self.panels[LEFT].active_tab().path == result.left_root
                    && self.panels[RIGHT].active_tab().path == result.right_root
                {
                    self.apply_list_comparison(&result.comparison, false);
                    if result.show_list && self.modal.is_none() {
                        self.open_differences(
                            &result.comparison,
                            result.left_root,
                            result.right_root,
                            true,
                        );
                    }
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
                    let base = tr!("{}/{} items", progress.items_done, progress.items_total);
                    if let Some(ratio) = progress.work_ratio {
                        format!(
                            "{} ({}%)",
                            base,
                            (ratio.clamp(0.0, 1.0) * 100.0).round() as u32
                        )
                    } else {
                        base
                    }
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
            reveal_main_window(ctx);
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
                    let keep = skin::button(ui, tr!("Continue running"));
                    if keep.clicked() {
                        keep_running = true;
                    }
                    let exit = ui
                        .with_layout(Layout::right_to_left(Align::Center), |ui| {
                            skin::button_tone(ui, tr!("Cancel job and exit"), skin::Tone::Red)
                        })
                        .inner;
                    if exit.clicked() {
                        cancel_and_exit = true;
                    }
                    crate::dialogs::focus::focus_buttons(ui, &[&keep, &exit], 0);
                });
            });
        if cancel_and_exit {
            if let Some(job) = self.job.as_ref() {
                job.cancel_and_wake();
            }
            self.transfer_queue.cancel_all();
            self.confirm_close_job = false;
            #[cfg(feature = "update-check")]
            if let Some(action) = self.pending_update_close_action.take() {
                match action {
                    PendingUpdateCloseAction::LaunchUpdater { tag, elevate } => {
                        self.execute_launch_updater(ctx, tag, elevate);
                    }
                    PendingUpdateCloseAction::RestartInstalled => {
                        self.execute_restart_installed(ctx);
                    }
                }
                return;
            }
            self.allow_close_with_job = true;
            self.set_status(tr!("Cancelling..."));
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else if keep_running {
            self.confirm_close_job = false;
            #[cfg(feature = "update-check")]
            {
                self.pending_update_close_action = None;
            }
        }
    }

    fn show_help(&mut self) {
        let text = self.keymap.help_text();
        self.show_message(tr!("RSCommander Help - Keyboard & Commands"), text);
    }

    /// 顯示關於對話框（包含應用程式名稱、目前版本號、簡介與專案網址）。
    fn show_about(&mut self) {
        let text = format!(
            "RSCommander {}\n\n{}\nMIT License\nhttps://github.com/tenyi/RSCommander",
            env!("CARGO_PKG_VERSION"),
            tr!("Cross-platform dual-pane file manager built with Rust."),
        );
        self.show_message(tr!("About RSCommander"), text);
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
            if let Some(smb_url) = SmbUrl::parse(arg) {
                self.spawn_smb_url_connect(self.active, smb_url);
                return;
            }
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
        #[cfg(feature = "update-check")]
        let update_prompt_open = self.update_permission_prompt.is_some();
        #[cfg(not(feature = "update-check"))]
        let update_prompt_open = false;
        if self.modal.is_some()
            || self.job.is_some()
            || self.inline_rename.is_some()
            || self.confirm_close_job
            || update_prompt_open
        {
            return;
        }
        let events = ctx.input(|i| i.events.clone());
        let wants_kb = ctx.egui_wants_keyboard_input();
        // Alt+字母的快速鍵會另外送出文字事件，不可再當成快速搜尋輸入。
        let mut shortcut_text = false;
        for event in events {
            match event {
                egui::Event::Text(text) => {
                    if std::mem::take(&mut shortcut_text) || wants_kb {
                        continue;
                    }
                    if text.trim().is_empty() || text.chars().any(|c| c.is_control()) {
                        continue;
                    }
                    self.pending_inline_rename = None;
                    self.finish_navigation();
                    self.handle_quick_search(&text);
                }
                egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => {
                    self.pending_inline_rename = None;
                    if !wants_kb {
                        self.finish_navigation();
                    }
                    shortcut_text = modifiers.alt
                        && self
                            .keymap
                            .lookup(Shortcut::from_event(key, modifiers))
                            .is_some();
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
                    // egui 也會用 Tab 移動焦點；取消它，否則焦點跑到命令列，方向鍵會失效。
                    ctx.memory_mut(|m| m.move_focus(egui::FocusDirection::None));
                }
            }
            Key::Escape => {
                if !self.quick_search.is_empty() {
                    self.quick_search.clear();
                    self.quick_search_at = None;
                    self.set_status(tr!("Quick search cleared"));
                } else {
                    let active = self.active;
                    if !self.panels[active].active_tab().filter.is_empty()
                        || self.quick_filter_open[active]
                    {
                        let show_hidden = self.show_hidden;
                        let dirs_first = self.dirs_first;
                        self.quick_filter_open[active] = false;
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
                if (m.ctrl || m.command) && !m.alt {
                    self.insert_cursor_to_cmdline(m.shift);
                } else {
                    self.open_cursor(false, m.shift);
                }
            }
            Key::Backspace => {
                self.go_up_panel(self.active);
            }
            Key::Delete => {
                self.start_delete(m.shift);
            }
            Key::Insert => {
                self.toggle_select_cursor(false);
            }
            Key::Space => {
                self.toggle_select_cursor(true);
            }
            Key::ArrowDown
            | Key::ArrowUp
            | Key::ArrowLeft
            | Key::ArrowRight
            | Key::PageDown
            | Key::PageUp
            | Key::Home
            | Key::End => {
                if m.ctrl || m.command {
                    return;
                }
                let active = self.active;
                let view_mode = self.effective_view_mode(active);
                let cols = if view_mode == ViewMode::Thumbnails {
                    self.panel_grid_cols[active].max(1) as isize
                } else {
                    1
                };
                let page_step = self.panel_page_step[active].max(1) as isize;
                let tab = self.panels[active].active_tab_mut();
                let len = tab.entries.len();
                if len == 0 {
                    return;
                }
                let target = match key {
                    Key::ArrowDown => {
                        (tab.cursor as isize + cols).clamp(0, len as isize - 1) as usize
                    }
                    Key::ArrowUp => {
                        (tab.cursor as isize - cols).clamp(0, len as isize - 1) as usize
                    }
                    Key::ArrowRight => {
                        if view_mode != ViewMode::Thumbnails {
                            return;
                        }
                        (tab.cursor as isize + 1).clamp(0, len as isize - 1) as usize
                    }
                    Key::ArrowLeft => {
                        if view_mode != ViewMode::Thumbnails {
                            return;
                        }
                        (tab.cursor as isize - 1).clamp(0, len as isize - 1) as usize
                    }
                    Key::PageDown => {
                        (tab.cursor as isize + page_step).clamp(0, len as isize - 1) as usize
                    }
                    Key::PageUp => {
                        (tab.cursor as isize - page_step).clamp(0, len as isize - 1) as usize
                    }
                    Key::Home => 0,
                    Key::End => len - 1,
                    _ => unreachable!(),
                };
                if m.shift {
                    tab.select_range_to(target, false, false);
                } else {
                    tab.set_cursor(target);
                }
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
            Command::GoToRoot => self.go_to_root_panel(active),
            Command::OpenCursor => self.open_cursor(false, false),
            Command::OpenInNewTab => self.open_cursor(true, false),
            Command::SyncToLeft => self.sync_panel_to_side(LEFT),
            Command::SyncToRight => self.sync_panel_to_side(RIGHT),
            Command::SameFolder => self.sync_other_panel_to_active(),
            Command::SwapDirs => self.swap_dirs(),
            Command::SwapPanels => self.swap_panels(),
            Command::NewTab => self.new_tab_panel(active, true, None),
            Command::NewTabBackground => self.new_tab_panel(active, false, None),
            Command::CloseTab => {
                let idx = self.panels[active].active;
                self.close_tab_panel(active, idx);
            }
            Command::ToggleLockTab => {
                let idx = self.panels[active].active;
                self.toggle_lock_tab(active, idx);
            }
            Command::ReopenClosedTab => self.reopen_closed_tab(active),
            Command::NextTab => self.panels[active].next_tab(),
            Command::PrevTab => self.panels[active].prev_tab(),
            Command::DirectoryHotlist => self.start_hotlist(active),
            Command::SelectAll => self.panels[active].active_tab_mut().select_all(),
            Command::DeselectAll => self.panels[active].active_tab_mut().deselect_all(),
            Command::SaveSelection => {
                let names = self.panels[active].active_tab().selected_names();
                self.set_status(tr!("Selection saved: {} item(s)", names.len()));
                self.saved_selection = names;
            }
            Command::RestoreSelection => {
                if self.saved_selection.is_empty() {
                    self.set_error(tr!("There is no saved selection."));
                    return;
                }
                let tab = self.panels[active].active_tab_mut();
                let restored = tab.select_names(&self.saved_selection);
                self.set_status(tr!(
                    "Selection restored: {} of {} item(s)",
                    restored,
                    self.saved_selection.len()
                ));
            }
            Command::InvertSelection => self.panels[active].active_tab_mut().invert_selection(),
            Command::SelectMask => self.start_select_mask(true),
            Command::DeselectMask => self.start_select_mask(false),
            Command::SelectSameExt => self.panels[active]
                .active_tab_mut()
                .select_same_extension(true),
            Command::DeselectSameExt => self.panels[active]
                .active_tab_mut()
                .select_same_extension(false),
            Command::QuickFilter => self.start_quick_filter(),
            Command::ToggleShowHidden => self.toggle_show_hidden(),
            Command::ToggleDirsFirst => {
                self.dirs_first = !self.dirs_first;
                self.refresh_both_active_panels();
            }
            Command::SortName => self.sort_active(SortColumn::Name),
            Command::SortExt => self.sort_active(SortColumn::Ext),
            Command::SortDate => self.sort_active(SortColumn::Date),
            Command::SortSize => self.sort_active(SortColumn::Size),
            Command::Refresh => self.refresh_active_panel(),
            Command::QuickView => self.toggle_quick_view(),
            Command::QuickViewWindow => self.pop_out_quick_view(),
            Command::CompareLists => self.start_compare_lists(false),
            Command::CompareListsRecursive => self.spawn_compare_lists_job(ctx, false),
            Command::ListDifferences => self.start_list_differences(),
            Command::HideSame => self.start_compare_lists(true),
            Command::CopyPathToCommandLine => {
                self.cmdline = self.active_path().display().to_string();
                self.set_status(tr!("Current path copied to command line."));
            }
            Command::CalculateSpace => self.calculate_space(),
            Command::CalculateAllDirSizes => self.calculate_all_dir_sizes(),
            Command::BranchView => self.toggle_branch_view(),
            Command::ViewModeBrief => self.set_panel_view_mode(active, ViewMode::Brief),
            Command::ViewModeFull => self.set_panel_view_mode(active, ViewMode::Full),
            Command::ViewModeThumbnails => self.set_panel_view_mode(active, ViewMode::Thumbnails),
            Command::View => self.view_cursor(),
            Command::Edit => self.edit_cursor(),
            Command::NewFile => self.start_new_file(),
            Command::Copy => self.start_copy(),
            Command::CopyInPlace => self.start_copy_in_place(),
            Command::Pack => self.start_pack(),
            Command::ExtractToOtherPanel => self.start_extract_zip_file(false),
            Command::ExtractHere => self.start_extract_zip_file(true),
            Command::OpenWithDefaultApp => self.open_cursor_with_default_app(),
            Command::RevealInFileManager => self.reveal_cursor(),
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
            Command::Undo => self.perform_undo(),
            Command::CopyFileName => self.copy_cursor_name(ctx),
            Command::CopyFullPath => self.copy_cursor_path(ctx),
            Command::CopyParentPath => self.copy_parent_path(ctx),
            Command::CopySelectedPaths => self.copy_selected_paths(ctx),
            Command::Properties => self.show_properties(),
            Command::ChangeAttributes => self.start_change_attributes(),
            Command::CreateLink => self.start_create_link(),
            Command::Help => self.show_help(),
            Command::Settings => self.start_settings(),
            Command::FindFiles => self.start_finder(),
            Command::Compare => self.start_compare(),
            Command::SyncDirs => self.start_sync_dirs(),
            Command::CreateChecksum => self.start_create_checksum(),
            Command::VerifyChecksum => self.start_verify_checksum(ctx),
            Command::TestArchive => self.start_test_archive(ctx),
            Command::SplitFile => self.start_split_file(),
            Command::CombineFiles => self.start_combine_files(),
            Command::CommandHistory => self.show_command_history(),
            Command::OpenTerminal => self.open_terminal_panel(active),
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
                self.undo_stack.push(UndoEntry::Rename {
                    from: state.path.clone(),
                    to: new_path.clone(),
                });
                self.refresh_both_active_panels();
                if cursor_on_renamed
                    && let Some(tab) = self.panels[panel].tabs.get_mut(tab_idx)
                    && let Some(name) = new_path.file_name()
                {
                    tab.focus_name(&name.to_string_lossy());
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
            Action::SwitchDrive { panel, root } => self.switch_drive(panel, &root),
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
            Action::BeginPathEdit(panel) => {
                self.active = panel;
                self.panels[panel].active_tab_mut().path_input =
                    self.panels[panel].active_tab().display_path();
                self.editing_path = Some(panel);
                self.focus_path_input = Some(panel);
            }
            Action::EndPathEdit(panel) => {
                if self.editing_path == Some(panel) {
                    self.editing_path = None;
                }
            }
            Action::NavigateBreadcrumb { panel, target } => {
                self.active = panel;
                self.editing_path = None;
                match target {
                    panel_ui::BreadcrumbTarget::Fs(path) => {
                        self.navigate_panel(panel, &path);
                    }
                    panel_ui::BreadcrumbTarget::Archive {
                        zip_path,
                        inner_dir,
                    } => {
                        self.open_archive_panel(panel, &zip_path, &inner_dir);
                    }
                    panel_ui::BreadcrumbTarget::Remote(dir) => {
                        if let Some(rem) = self.panels[panel].active_tab().remote.clone()
                            && rem.remote_dir != dir
                        {
                            self.spawn_remote_list_dir(panel, rem, dir, true, None, None, None);
                        }
                    }
                }
            }
            Action::SetQuickFilter { panel, mask } => {
                self.active = panel;
                let show_hidden = self.show_hidden;
                let dirs_first = self.dirs_first;
                self.panels[panel].active_tab_mut().set_filter(
                    mask.clone(),
                    show_hidden,
                    dirs_first,
                );
                if mask.trim().is_empty() {
                    self.set_status(tr!("Filter cleared"));
                } else {
                    self.set_status(tr!("Filter: {}", mask.trim()));
                }
            }
            Action::CloseQuickFilter { panel, clear } => {
                self.quick_filter_open[panel] = false;
                if clear {
                    let show_hidden = self.show_hidden;
                    let dirs_first = self.dirs_first;
                    self.panels[panel].active_tab_mut().set_filter(
                        String::new(),
                        show_hidden,
                        dirs_first,
                    );
                    self.set_status(tr!("Filter cleared"));
                }
            }
            Action::NavigateText { panel, text } => {
                self.active = panel;
                let trimmed = text.trim();
                if let Some(smb_url) = SmbUrl::parse(trimmed) {
                    // 若已在同一個 SMB 遠端連線中，直接切換目錄避免重連。
                    if let Some(rem) = self.panels[panel].active_tab().remote_location().cloned()
                        && rem.protocol == RemoteProtocol::Smb
                        && let Some(rest) = trimmed.strip_prefix(&rem.endpoint)
                    {
                        let next_dir = normalize_remote_path(rest);
                        self.panels[panel].active_tab_mut().path_input =
                            self.panels[panel].active_tab().display_path();
                        if next_dir != rem.remote_dir {
                            self.spawn_remote_list_dir(
                                panel, rem, next_dir, true, None, None, None,
                            );
                        }
                        return;
                    }
                    self.panels[panel].active_tab_mut().path_input =
                        self.panels[panel].active_tab().display_path();
                    self.spawn_smb_url_connect(panel, smb_url);
                    return;
                }
                if let Some(rem) = self.panels[panel].active_tab().remote_location().cloned() {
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
            Action::RowRangeSelected {
                panel,
                idx,
                additive,
            } => {
                self.active = panel;
                self.panels[panel]
                    .active_tab_mut()
                    .select_range_to(idx, additive, true);
            }
            Action::RowToggled { panel, idx } => {
                self.active = panel;
                let tab = self.panels[panel].active_tab_mut();
                tab.set_cursor_from_click(idx);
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
                let tab = self.panels[panel].active_tab_mut();
                if self.prefs.left_click_clears_selection && !tab.selected.is_empty() {
                    tab.deselect_all();
                }
                tab.set_cursor_from_click(idx);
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
                    tab.set_cursor_from_click(idx);
                    let _ = tab.toggle_select(idx);
                } else if let Some(entry) = tab.entries.get(idx) {
                    let keep_selection =
                        entry.is_selectable() && tab.selected.contains(&entry.path);
                    if !keep_selection {
                        tab.deselect_all();
                    }
                    tab.set_cursor_from_click(idx);
                }
            }
            Action::RowActivated { panel, idx } => {
                self.activate_row(panel, idx);
            }
            Action::MiddleClickRow { panel, idx } => {
                self.middle_click_row(panel, idx);
            }
            Action::DropFiles {
                target_panel,
                sources,
                dest_dir,
                is_move,
            } => {
                self.handle_file_drop(target_panel, sources, dest_dir, is_move);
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
                self.open_cursor_with_default_app();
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
                self.reveal_cursor();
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
                self.copy_cursor_name(ctx);
            }
            ContextMenuAction::CopyFullPath { panel } => {
                self.active = panel;
                self.copy_cursor_path(ctx);
            }
            ContextMenuAction::CopyParentDir { panel } => {
                self.active = panel;
                self.copy_parent_path(ctx);
            }
            ContextMenuAction::CopySelectedPaths { panel } => {
                self.active = panel;
                self.copy_selected_paths(ctx);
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
            ContextMenuAction::TestArchive { panel } => {
                self.active = panel;
                self.start_test_archive(ctx);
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
            ContextMenuAction::ToggleLockTab { panel, idx } => {
                self.active = panel;
                self.toggle_lock_tab(panel, idx);
            }
            ContextMenuAction::ReopenClosedTab { panel } => {
                self.active = panel;
                self.reopen_closed_tab(panel);
            }
            ContextMenuAction::CloseOtherTabs { panel, idx } => {
                self.active = panel;
                self.panels[panel].close_other_tabs(idx);
                self.prune_unused_remote_sessions();
            }
            ContextMenuAction::CloseTabsToRight { panel, idx } => {
                self.active = panel;
                self.panels[panel].close_tabs_to_right(idx);
                self.prune_unused_remote_sessions();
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

    /// 游標所在的檔案或資料夾；游標在 `..` 或清單為空時顯示原因並回傳 `None`。
    fn cursor_item(&mut self) -> Option<FileEntry> {
        let entry = self.panels[self.active]
            .active_tab()
            .cursor_entry()
            .filter(|entry| entry.is_selectable())
            .cloned();
        if entry.is_none() {
            self.set_error(tr!("No file or folder selected."));
        }
        entry
    }

    /// 作用中面板的項目是否為真實的本機檔案；封存檔與遠端項目顯示原因並回傳 `false`。
    fn ensure_local_files(&mut self) -> bool {
        let tab = self.panels[self.active].active_tab();
        let local = !tab.is_archive() && !tab.is_remote();
        if !local {
            self.set_error(tr!("Only available for local files."));
        }
        local
    }

    /// 以系統預設程式開啟游標所在項目。
    fn open_cursor_with_default_app(&mut self) {
        if !self.ensure_local_files() {
            return;
        }
        let Some(entry) = self.cursor_item() else {
            return;
        };
        match platform::open_file(&entry.path) {
            Ok(()) => self.set_status(tr!("Opened: {}", entry.name)),
            Err(err) => self.set_error(tr!("Cannot open {}: {}", entry.name, err)),
        }
    }

    /// 在系統檔案管理器中顯示游標所在項目。
    fn reveal_cursor(&mut self) {
        if !self.ensure_local_files() {
            return;
        }
        let Some(entry) = self.cursor_item() else {
            return;
        };
        match platform::reveal_in_file_manager(&entry.path) {
            Ok(()) => self.set_status(tr!("Revealed: {}", entry.name)),
            Err(err) => self.set_error(tr!("Cannot reveal {}: {}", entry.name, err)),
        }
    }

    /// 複製游標所在項目的名稱。
    fn copy_cursor_name(&mut self, ctx: &egui::Context) {
        if let Some(entry) = self.cursor_item() {
            let status = tr!("Copied name: {}", entry.name);
            self.copy_text_to_clipboard(ctx, entry.name, status);
        }
    }

    /// 複製游標所在項目的完整路徑。
    fn copy_cursor_path(&mut self, ctx: &egui::Context) {
        if let Some(entry) = self.cursor_item() {
            let path_text = display_path(&entry.path);
            let status = tr!("Copied path: {}", path_text);
            self.copy_text_to_clipboard(ctx, path_text, status);
        }
    }

    /// 複製游標所在項目的上層資料夾路徑；游標在 `..` 或清單為空時複製目前資料夾。
    fn copy_parent_path(&mut self, ctx: &egui::Context) {
        if !self.ensure_local_files() {
            return;
        }
        let tab = self.panels[self.active].active_tab();
        let dir = tab
            .cursor_entry()
            .filter(|entry| entry.is_selectable())
            .and_then(|entry| entry.path.parent())
            .unwrap_or(&tab.path);
        let path_text = display_path(dir);
        let status = tr!("Copied folder path: {}", path_text);
        self.copy_text_to_clipboard(ctx, path_text, status);
    }

    /// 複製所有已選項目的路徑（每行一個）；沒有勾選時複製游標所在項目。
    fn copy_selected_paths(&mut self, ctx: &egui::Context) {
        let paths: Vec<String> = self.panels[self.active]
            .active_tab()
            .target_paths()
            .iter()
            .map(|path| display_path(path))
            .collect();
        if paths.is_empty() {
            self.set_error(tr!("No file or folder selected."));
            return;
        }
        let status = tr!("Copied {} path(s) to clipboard", paths.len());
        self.copy_text_to_clipboard(ctx, paths.join("\n"), status);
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

    /// 切換顯示／隱藏系統隱藏檔，並同步刷新兩側面板。
    fn toggle_show_hidden(&mut self) {
        self.show_hidden = !self.show_hidden;
        self.refresh_both_active_panels();
        if self.show_hidden {
            self.set_status(tr!("Hidden files: shown"));
        } else {
            self.set_status(tr!("Hidden files: hidden"));
        }
    }

    /// 在指定面板目前目錄開啟系統或自訂終端機。
    fn open_terminal_panel(&mut self, panel: usize) {
        if self.panels[panel].active_tab().is_remote() {
            self.set_error(tr!("Cannot open a terminal in a remote folder."));
            return;
        }
        let dir = self.panels[panel].active_tab().path.clone();
        match platform::open_terminal_with(&dir, &self.prefs.external_terminal) {
            Ok(()) => self.set_status(tr!("Opened terminal in {}", display_path(&dir))),
            Err(err) => self.set_error(tr!("Cannot open terminal: {}", err)),
        }
    }

    /// 回到目前磁碟／根目錄（遠端回 `/`；封存檔內先回封存根層，再回磁碟根目錄）。
    fn go_to_root_panel(&mut self, panel: usize) {
        if let Some(rem) = self.panels[panel].active_tab().remote.clone() {
            if rem.remote_dir != "/" {
                self.spawn_remote_list_dir(panel, rem, "/".to_string(), true, None, None, None);
            }
            return;
        }
        if let Some(arch) = self.panels[panel].active_tab().archive.clone()
            && !arch.inner_dir.is_empty()
        {
            self.open_archive_panel(panel, &arch.zip_path, "");
            return;
        }
        let current = self.panels[panel].active_tab().path.clone();
        if let Some(root) = current.ancestors().last().map(Path::to_path_buf)
            && (root != current
                || self.panels[panel].active_tab().is_archive()
                || self.panels[panel].active_tab().in_search_feed())
        {
            self.navigate_panel(panel, &root);
        }
    }

    /// 同步 `target_panel` 的位置為來源面板 `source_panel` 的目前位置（支援本機／封存／遠端）。
    fn sync_panel_from(&mut self, source_panel: usize, target_panel: usize) {
        let (remote, archive, path) = {
            let tab = self.panels[source_panel].active_tab();
            (tab.remote.clone(), tab.archive.clone(), tab.path.clone())
        };
        if let Some(rem) = remote {
            let dir = rem.remote_dir.clone();
            self.spawn_remote_list_dir(target_panel, rem, dir, true, None, None, None);
        } else if let Some(arch) = archive {
            self.open_archive_panel(target_panel, &arch.zip_path, &arch.inner_dir);
        } else {
            self.navigate_panel(target_panel, &path);
        }
    }

    /// `Ctrl+Left` / `Ctrl+Right`：把作用中游標資料夾（或封存檔）開到目標側；
    /// 若游標不是資料夾或目標側即為作用中面板，則將目標側同步為另一側的目前目錄。
    fn sync_panel_to_side(&mut self, target_panel: usize) {
        let active = self.active;
        if active == target_panel {
            self.sync_panel_from(1 - target_panel, target_panel);
            return;
        }
        let (entry, archive, remote) = {
            let tab = self.panels[active].active_tab();
            (
                tab.cursor_entry().cloned(),
                tab.archive.clone(),
                tab.remote.clone(),
            )
        };
        if let Some(entry) = entry {
            if entry.is_parent() {
                // `..` 上按 Ctrl+Left/Right：把目前目錄同步至目標側。
                self.sync_panel_from(active, target_panel);
                return;
            }
            if entry.is_dir_like() {
                if let Some(rem) = remote {
                    let next_dir = join_remote_path(&rem.remote_dir, &entry.name);
                    self.spawn_remote_list_dir(target_panel, rem, next_dir, true, None, None, None);
                    return;
                }
                if let Some(arch) = archive {
                    if let Some(inner) = inner_path_from_entry(&arch.zip_path, &entry.path) {
                        let inner_dir = format!("{}/", inner.trim_matches('/'));
                        self.open_archive_panel(target_panel, &arch.zip_path, &inner_dir);
                        return;
                    }
                } else {
                    self.navigate_panel(target_panel, &entry.path);
                    return;
                }
            } else if remote.is_none() && archive.is_none() && is_archive_file(&entry.path) {
                self.open_archive_panel(target_panel, &entry.path, "");
                return;
            }
        }
        self.sync_panel_from(active, target_panel);
    }

    /// 使對面面板切換至與目前作用中面板相同的目錄。
    fn sync_other_panel_to_active(&mut self) {
        let active = self.active;
        self.sync_panel_from(active, 1 - active);
    }

    /// 將目前游標項目名稱（或完整路徑）插入底部命令列。
    fn insert_cursor_to_cmdline(&mut self, full_path: bool) {
        let tab = self.panels[self.active].active_tab();
        let Some(entry) = tab.cursor_entry().filter(|e| e.is_selectable()) else {
            return;
        };
        let raw = if full_path {
            if tab.is_remote() {
                entry.path.to_string_lossy().into_owned()
            } else {
                display_path(&entry.path)
            }
        } else {
            entry.name.clone()
        };
        let formatted = quote_cmdline_arg(&raw);
        if !self.cmdline.is_empty() && !self.cmdline.ends_with(char::is_whitespace) {
            self.cmdline.push(' ');
        }
        self.cmdline.push_str(&formatted);
        self.cmdline.push(' ');
        self.cmdline_completion = None;
        self.set_status(tr!("Inserted into command line: {}", raw));
    }

    /// 底部命令列按 `Tab`／`Shift+Tab` 依目前作用中面板目錄補全路徑或檔名。
    fn complete_command_line(&mut self, reverse: bool) {
        if let Some(comp) = self.cmdline_completion.as_mut()
            && comp.last_result == self.cmdline
            && !comp.candidates.is_empty()
        {
            let len = comp.candidates.len();
            comp.index = if reverse {
                (comp.index + len - 1) % len
            } else {
                (comp.index + 1) % len
            };
            let next = comp.candidates[comp.index].clone();
            comp.last_result = next.clone();
            self.cmdline = next;
            self.cmdline_cursor_end = true;
            return;
        }
        let base_dir = self.panels[self.active].active_tab().path.clone();
        let candidates = complete_cmdline_candidates(&self.cmdline, &base_dir);
        if candidates.is_empty() {
            self.cmdline_completion = None;
            return;
        }
        let first = candidates[0].clone();
        self.cmdline = first.clone();
        self.cmdline_completion = Some(CmdlineCompletion {
            last_result: first,
            candidates,
            index: 0,
        });
        self.cmdline_cursor_end = true;
    }

    fn start_extract_zip_file(&mut self, into_subfolder: bool) {
        if !self.ensure_not_busy() {
            return;
        }
        let active = self.active;
        let tab = self.panels[active].active_tab();
        let entry = match tab.targets().as_slice() {
            [entry] if !tab.is_archive() && !tab.is_remote() && is_archive_file(&entry.path) => {
                entry.clone()
            }
            _ => {
                self.set_error(tr!("Select one archive to extract."));
                return;
            }
        };
        let next = AfterPassword::Extract { into_subfolder };
        if self.defer_slow_archive(active, &entry.path, &next) {
            return;
        }
        let entries = match list_archive_directory(&entry.path, "") {
            Ok(list) => list,
            Err(err)
                if err.kind() == std::io::ErrorKind::PermissionDenied
                    && needs_archive_password(&entry.path, &[]) =>
            {
                self.ask_archive_password(&entry.path, next);
                return;
            }
            Err(err) => {
                self.set_error(tr!("Cannot open archive {}: {}", entry.name, err));
                return;
            }
        };
        let selections = archive_root_selections(&entries);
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

    /// 測試游標所在（或目前瀏覽中）的封存檔是否損壞。
    fn start_test_archive(&mut self, ctx: &egui::Context) {
        if !self.ensure_not_busy() {
            return;
        }
        self.repaint_ctx = Some(ctx.clone());
        let tab = self.panels[self.active].active_tab();
        let path = match (&tab.archive, tab.targets().as_slice()) {
            (Some(archive), _) => archive.zip_path.clone(),
            (None, [entry]) if !tab.is_remote() && is_archive_file(&entry.path) => {
                entry.path.clone()
            }
            _ => {
                self.set_error(tr!("Select one archive to test."));
                return;
            }
        };
        self.test_archive(&path);
    }

    fn test_archive(&mut self, path: &Path) {
        // tar 與單檔壓縮沒有密碼，不必先讀清單。
        let may_be_encrypted = !matches!(
            detect_archive_format(path),
            Some(ArchiveFormat::Tar(_) | ArchiveFormat::Single(_))
        );
        if may_be_encrypted {
            let selections = match list_archive_directory(path, "") {
                Ok(entries) => archive_root_selections(&entries),
                // 清單讀不出來時交由測試回報原因。
                Err(_) => Vec::new(),
            };
            if needs_archive_password(path, &selections) {
                self.ask_archive_password(path, AfterPassword::Test { selections });
                return;
            }
        }
        let (tx, cancel, pause_gate) =
            self.begin_job(JobKind::TestArchive, false, tr!("Testing"), 0, 0);
        let (path, repaint) = (path.to_path_buf(), self.repaint_ctx.clone());
        thread::spawn(move || {
            let wake = || {
                if let Some(ctx) = &repaint {
                    ctx.request_repaint();
                }
            };
            let mut last_emit: Option<Instant> = None;
            let result = test_archive_controlled(&path, &cancel, &mut |p| {
                pause_gate.wait_if_paused(&cancel);
                if last_emit.is_none_or(|at| at.elapsed() >= Duration::from_millis(50)) {
                    last_emit = Some(Instant::now());
                    let _ = tx.send(JobEvent::Progress(p.clone()));
                    wake();
                }
            });
            let result = result.map_err(|err| match err {
                OpError::Cancelled(report) => JobFailure::Cancelled(report),
                OpError::Io(err) => JobFailure::Message(err.to_string()),
            });
            let _ = tx.send(JobEvent::ArchiveTested(result));
            wake();
        });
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
            // 選單展開時才需要計算，且每次繪製只算一次。
            let commands = std::cell::OnceCell::new();
            let state = menubar::MenubarState {
                keymap: &self.keymap,
                active_view_mode: self.effective_view_mode(active),
                show_hidden: self.show_hidden,
                dirs_first: self.dirs_first,
                disabled_reason: &|cmd| {
                    commands
                        .get_or_init(|| CommandState::new(self))
                        .disabled_reason(cmd)
                },
            };
            menubar::draw(ui, &state)
        };
        if let Some(entry) = picked {
            self.run_menu_entry(ui.ctx(), entry);
        }
    }

    /// 取出原生選單（Windows 系統匣 / macOS 選單列與系統匣 / Linux 系統匣與 D-Bus）送回的事件並執行。
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    fn poll_native_menu(&mut self, ctx: &egui::Context) {
        let mut picked = Vec::new();
        if let Some(rx) = &self.native_menu_rx {
            while let Ok(event) = rx.try_recv() {
                if let Some(entry) = self.native_menu_actions.get(&event.id().0).copied() {
                    picked.push(entry);
                }
            }
        }
        #[cfg(target_os = "windows")]
        if let Some(rx) = &self.tray_event_rx {
            let mut activate = false;
            while let Ok(event) = rx.try_recv() {
                if crate::tray::is_activate_event(&event) {
                    activate = true;
                }
            }
            if activate {
                picked.push(MenuEntry::Action(AppAction::ShowWindow));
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

    /// 把目前不能執行的指令同步到 macOS 原生選單與 Linux 全域選單。
    ///
    /// 「比對」要掃過兩側清單，因此限制頻率；間隔內的變更由稍後的重繪補上。
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn sync_native_menu(&mut self, ctx: &egui::Context) {
        const INTERVAL: Duration = Duration::from_millis(200);
        #[cfg(target_os = "macos")]
        let menu = &self.native_menu;
        #[cfg(target_os = "linux")]
        let menu = &self.dbus_menu;
        let Some(menu) = menu else {
            return;
        };
        if let Some(elapsed) = self.native_menu_synced.map(|at| at.elapsed())
            && elapsed < INTERVAL
        {
            ctx.request_repaint_after(INTERVAL - elapsed);
            return;
        }
        let state = CommandState::new(self);
        menu.set_disabled(
            Command::ALL
                .into_iter()
                .filter(|cmd| state.disabled_reason(*cmd).is_some())
                .collect(),
        );
        self.native_menu_synced = Some(Instant::now());
    }

    /// 設定儲存後同步系統匣顯示狀態、圖示樣式與選單語系。
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    fn sync_tray_after_settings(&mut self, icon_changed: bool, language_changed: bool) {
        if self.isolated_config {
            return;
        }
        if !self.prefs.show_tray_icon {
            self.tray = None;
            return;
        }
        if let Some(tray) = &self.tray {
            if icon_changed {
                tray.set_icon(self.app_icon);
            }
            if language_changed {
                let actions = tray.rebuild_menu();
                self.native_menu_actions.extend(actions);
            }
        } else if let Some((tray, actions)) = crate::tray::install(self.app_icon) {
            self.native_menu_actions.extend(actions);
            self.tray = Some(tray);
        }
    }

    /// 向桌面環境註冊全域選單：X11 用視窗 ID，Wayland 用 KDE 的 appmenu 協定。
    #[cfg(target_os = "linux")]
    fn register_global_menu(&mut self, frame: &eframe::Frame) {
        use raw_window_handle::{
            HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle,
        };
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
        if let Some(id) = crate::menu_x11::window_id(window.as_raw()) {
            handle.register_window(id);
            return;
        }
        let (RawWindowHandle::Wayland(window), Ok(display)) =
            (window.as_raw(), frame.display_handle())
        else {
            handle.give_up();
            return;
        };
        let RawDisplayHandle::Wayland(display) = display.as_raw() else {
            handle.give_up();
            return;
        };
        // D-Bus 還沒連上時下一格再試；服務執行緒連上後會要求重繪。
        let Some(bus_name) = handle.bus_name() else {
            return;
        };
        // SAFETY: 指標來自 eframe 主視窗，視窗與連線在 App 結束前都有效。
        let attached = unsafe {
            crate::menu_wayland::attach(
                display.display.as_ptr(),
                window.surface.as_ptr(),
                bus_name,
                crate::menu_dbus::MENU_PATH,
            )
        };
        // 非 KDE 的 compositor 沒有這個協定，失敗屬正常，不重試。
        self.wayland_menu = attached.ok();
        handle.give_up();
    }

    /// 執行選單項目：既有指令走 run_command，應用程式層級動作另外處理。
    fn run_menu_entry(&mut self, ctx: &egui::Context, entry: MenuEntry) {
        match entry {
            MenuEntry::Command(cmd) => {
                reveal_main_window(ctx);
                self.run_command(ctx, cmd);
            }
            MenuEntry::Action(AppAction::ShowWindow) => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
            #[cfg(feature = "update-check")]
            MenuEntry::Action(AppAction::CheckForUpdates) => {
                reveal_main_window(ctx);
                self.start_update_check(ctx, true);
            }
            MenuEntry::Action(AppAction::About) => {
                reveal_main_window(ctx);
                self.show_about();
            }
            MenuEntry::Action(AppAction::Quit) => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            MenuEntry::Separator => {}
        }
    }

    /// 啟動線上更新檢查（背景執行緒透過 `/releases/latest` 轉址查詢）。
    #[cfg(feature = "update-check")]
    fn start_update_check(&mut self, ctx: &egui::Context, manual: bool) {
        if self.updates.busy() {
            return;
        }
        if manual {
            self.set_status(tr!("Checking for updates..."));
        }
        self.updates.start_network(ctx, manual);
    }

    /// 輪詢自動與手動更新檢查、下載進度，並在成功時記錄檢查時間或開啟已下載檔案。
    #[cfg(feature = "update-check")]
    fn poll_updates(&mut self, ctx: &egui::Context) {
        if self
            .updates
            .should_auto_check(self.prefs.auto_check_updates, self.last_update_check)
        {
            self.start_update_check(ctx, false);
        }
        if let Some(outcome) = self.updates.poll() {
            match outcome {
                UpdatePoll::Available { tag, manual } => {
                    self.last_update_check = now_unix_secs();
                    if !self.config_load_failed {
                        let _ = self.save_config();
                    }
                    if manual || tag != self.skipped_update {
                        self.updates.available = Some(tag);
                    }
                }
                UpdatePoll::UpToDate { manual } => {
                    self.last_update_check = now_unix_secs();
                    if !self.config_load_failed {
                        let _ = self.save_config();
                    }
                    if manual {
                        self.set_status(tr!("Already up to date."));
                        self.show_message(
                            tr!("Check for Updates"),
                            tr!(
                                "RSCommander {} is already up to date.",
                                env!("CARGO_PKG_VERSION")
                            ),
                        );
                    }
                }
                UpdatePoll::Failed { error, manual } => {
                    // 失敗時不更新 `last_update_check`，下次啟動可重新嘗試。
                    if manual {
                        self.set_error(format!("{}: {error}", tr!("Failed to check for updates")));
                    }
                }
            }
        }
        if let Some(event) = self.updates.poll_download() {
            match event {
                DownloadEvent::Done { path, filename } => {
                    self.updates.available = None;
                    self.open_downloaded_update_in_panel(&path, &filename);
                }
                DownloadEvent::Cancelled => {
                    self.set_status(tr!("Update download cancelled."));
                }
                DownloadEvent::Failed(error) => {
                    self.set_error(format!("{}: {error}", tr!("Update download failed")));
                }
                DownloadEvent::Progress { .. } => {}
            }
        }
        if let Some(outcome) = self.updates.poll_external_updater(ctx) {
            match outcome {
                ExternalUpdaterOutcome::Installed { tag } => {
                    self.set_status(tr!(
                        "Update {} installed. Restart RSCommander to use the new version.",
                        tag
                    ));
                }
                ExternalUpdaterOutcome::RestartRequested => {
                    self.begin_restart_installed(ctx);
                }
                ExternalUpdaterOutcome::Cancelled => {
                    self.set_status(tr!("Update cancelled."));
                }
                ExternalUpdaterOutcome::Failed(error) => {
                    self.set_error(format!("{}: {error}", tr!("Update failed")));
                }
            }
        }
    }

    /// 檢查目標目錄寫入權限並啟動獨立更新器行程。
    #[cfg(feature = "update-check")]
    fn begin_update_install(&mut self, ctx: &egui::Context, tag: String) {
        if self.updates.updating_externally() || self.updates.downloading() {
            return;
        }
        let Ok(current_exe) = std::env::current_exe() else {
            self.set_error(tr!("Cannot locate current executable."));
            return;
        };
        let target = detect_install_target(&current_exe);
        let write_check = {
            #[cfg(test)]
            {
                self.update_write_check_override
                    .clone()
                    .unwrap_or_else(|| check_target_writable(&target))
            }
            #[cfg(not(test))]
            {
                check_target_writable(&target)
            }
        };
        if let Err(reason) = write_check {
            self.update_permission_prompt = Some(UpdatePermissionPrompt {
                tag,
                location: target.display_location(),
                reason,
            });
            return;
        }
        self.request_launch_updater(ctx, tag, false);
    }

    /// 啟動更新器前：若需要關閉主程式（Windows 或未啟用背景更新模式），先確認沒有進行中的背景傳輸作業。
    #[cfg(feature = "update-check")]
    fn request_launch_updater(&mut self, ctx: &egui::Context, tag: String, elevate: bool) {
        let needs_exit = cfg!(windows) || !self.prefs.update_in_background;
        if needs_exit && (self.job.is_some() || self.transfer_queue.has_unfinished()) {
            self.pending_update_close_action =
                Some(PendingUpdateCloseAction::LaunchUpdater { tag, elevate });
            self.confirm_close_job = true;
            return;
        }
        self.execute_launch_updater(ctx, tag, elevate);
    }

    /// 實際啟動獨立更新器行程；關閉重啟模式會先存檔並關閉自己，背景更新模式則保持開啟並追蹤狀態檔。
    #[cfg(feature = "update-check")]
    fn execute_launch_updater(&mut self, ctx: &egui::Context, tag: String, elevate: bool) {
        let Ok(current_exe) = std::env::current_exe() else {
            self.set_error(tr!("Cannot locate current executable."));
            return;
        };
        let target = detect_install_target(&current_exe);
        let needs_exit = cfg!(windows) || !self.prefs.update_in_background;
        if needs_exit && !self.config_load_failed && self.prefs.save_on_exit {
            let _ = self.save_config();
        }
        match launch_updater(&tag, &target, elevate, self.prefs.update_in_background) {
            Ok(LaunchResult::ShouldExitSelf) => {
                self.allow_close_with_job = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Ok(LaunchResult::RunningInBackground { status_file }) => {
                self.updates.start_external_updater(tag, status_file);
                self.set_status(tr!("Updater window started."));
            }
            Err(err) => {
                self.set_error(format!("{}: {err}", tr!("Failed to start updater")));
            }
        }
    }

    /// macOS / Linux 更新安裝完成後，由主程式橫幅觸發重新啟動新版。
    #[cfg(feature = "update-check")]
    fn begin_restart_installed(&mut self, ctx: &egui::Context) {
        if self.job.is_some() || self.transfer_queue.has_unfinished() {
            self.pending_update_close_action = Some(PendingUpdateCloseAction::RestartInstalled);
            self.confirm_close_job = true;
            return;
        }
        self.execute_restart_installed(ctx);
    }

    #[cfg(feature = "update-check")]
    fn execute_restart_installed(&mut self, ctx: &egui::Context) {
        let Ok(current_exe) = std::env::current_exe() else {
            self.set_error(tr!("Cannot locate current executable."));
            return;
        };
        let target = detect_install_target(&current_exe);
        self.updates.clear_restart_signal_file();
        if !self.config_load_failed && self.prefs.save_on_exit {
            let _ = self.save_config();
        }
        match relaunch_app(&target, None) {
            Ok(()) => {
                self.allow_close_with_job = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Err(err) => {
                self.set_error(format!(
                    "{}: {err}",
                    tr!("Could not relaunch automatically")
                ));
            }
        }
    }

    /// 目標安裝目錄無法寫入時的提示對話框（Windows 提供 UAC 提權或改為僅下載）。
    #[cfg(feature = "update-check")]
    fn update_permission_prompt_ui(&mut self, ctx: &egui::Context) {
        let Some(prompt) = self.update_permission_prompt.as_ref() else {
            return;
        };
        let tag = prompt.tag.clone();
        let location = prompt.location.to_string_lossy().into_owned();
        #[cfg(windows)]
        let is_translocated = matches!(prompt.reason, WriteCheckError::AppTranslocated);
        let detail = match &prompt.reason {
            WriteCheckError::AppTranslocated => tr!(
                "RSCommander is running from a read-only macOS App Translocation path. Move RSCommander.app to /Applications before updating, or download the update package instead."
            )
            .to_string(),
            WriteCheckError::NotWritable(err) => {
                if cfg!(windows) {
                    tr!(
                        "Cannot write to \"{}\" ({}). You can update with administrator privileges (UAC) or download the package only.",
                        location,
                        err
                    )
                } else {
                    tr!(
                        "Cannot write to \"{}\" ({}). You can download the update package and install it manually.",
                        location,
                        err
                    )
                }
            }
        };

        let mut choice: Option<u8> = if ctx.input(|i| i.key_pressed(Key::Escape)) {
            Some(0)
        } else {
            None
        };
        egui::Window::new(tr!("Cannot update in place"))
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .order(egui::Order::Foreground)
            .default_width(440.0)
            .show(ctx, |ui| {
                ui.label(&detail);
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    #[cfg(windows)]
                    if !is_translocated {
                        let elevate_btn =
                            skin::button_tone(ui, tr!("Update as administrator"), Tone::Blue);
                        let download_btn = skin::button(ui, tr!("Download only"));
                        let cancel_btn = skin::button(ui, tr!("Cancel"));
                        if elevate_btn.clicked() {
                            choice = Some(1);
                        }
                        if download_btn.clicked() {
                            choice = Some(2);
                        }
                        if cancel_btn.clicked() {
                            choice = Some(0);
                        }
                        crate::dialogs::focus::focus_buttons(
                            ui,
                            &[&elevate_btn, &download_btn, &cancel_btn],
                            0,
                        );
                        return;
                    }
                    let download_btn = skin::button_tone(ui, tr!("Download only"), Tone::Blue);
                    let cancel_btn = skin::button(ui, tr!("Cancel"));
                    if download_btn.clicked() {
                        choice = Some(2);
                    }
                    if cancel_btn.clicked() {
                        choice = Some(0);
                    }
                    crate::dialogs::focus::focus_buttons(ui, &[&download_btn, &cancel_btn], 0);
                });
            });

        match choice {
            Some(0) => {
                self.update_permission_prompt = None;
            }
            Some(1) => {
                self.update_permission_prompt = None;
                self.request_launch_updater(ctx, tag, true);
            }
            Some(2) => {
                self.update_permission_prompt = None;
                self.updates.start_download(ctx, tag);
            }
            _ => {}
        }
    }

    /// 將通過 SHA-256 驗證的更新檔在作用中面板開啟目錄並將游標定位至該檔案。
    #[cfg(feature = "update-check")]
    fn open_downloaded_update_in_panel(&mut self, path: &Path, filename: &str) {
        if let Some(parent) = path.parent() {
            let panel = self.active;
            self.navigate_panel(panel, parent);
            self.panels[panel].active_tab_mut().focus_name(filename);
        }
        self.set_status(tr!("Downloaded {} (SHA-256 verified)", filename));
    }

    /// 偵測到較新版本或下載進行中時，顯示於工具列下方的非侵入式提示橫幅。
    #[cfg(feature = "update-check")]
    fn update_banner_ui(&mut self, ui: &mut egui::Ui) {
        if self.updates.download.is_some() {
            let mut cancel_clicked = false;
            egui::Panel::top("rscommander_update_banner")
                .resizable(false)
                .frame(egui::Frame::new().inner_margin(egui::Margin::same(4)))
                .show(ui, |ui| {
                    skin::with_toolbar_background(ui, 4.0, false, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            if let Some(dl) = &self.updates.download {
                                let progress_text = match dl.total {
                                    Some(total) => format!(
                                        "{} {} ({} / {})",
                                        tr!("Downloading update"),
                                        dl.tag,
                                        format_size_short(dl.downloaded),
                                        format_size_short(total),
                                    ),
                                    None => format!(
                                        "{} {} ({})",
                                        tr!("Downloading update"),
                                        dl.tag,
                                        format_size_short(dl.downloaded),
                                    ),
                                };
                                ui.label(RichText::new(progress_text).strong());
                                if let Some(frac) = dl.fraction() {
                                    ui.add(
                                        egui::ProgressBar::new(frac)
                                            .desired_width(140.0)
                                            .show_percentage(),
                                    );
                                }
                                if skin::button(ui, tr!("Cancel")).clicked() {
                                    cancel_clicked = true;
                                }
                            }
                        });
                    });
                });
            if cancel_clicked && let Some(dl) = &self.updates.download {
                dl.request_cancel();
            }
            return;
        }

        if let Some(ext) = &self.updates.external_updater {
            let tag = ext.tag.clone();
            let status = ext.status.clone();
            egui::Panel::top("rscommander_update_banner")
                .resizable(false)
                .frame(egui::Frame::new().inner_margin(egui::Margin::same(4)))
                .show(ui, |ui| {
                    skin::with_toolbar_background(ui, 4.0, false, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            let summary = match status.stage {
                                UpdaterStage::Downloading => match status.total {
                                    Some(total) => format!(
                                        "{} {} ({} / {})",
                                        tr!("Updating to"),
                                        tag,
                                        format_size_short(status.downloaded),
                                        format_size_short(total),
                                    ),
                                    None => format!(
                                        "{} {} ({})",
                                        tr!("Updating to"),
                                        tag,
                                        format_size_short(status.downloaded),
                                    ),
                                },
                                UpdaterStage::Verifying => {
                                    format!("{} {} ({})", tr!("Updating to"), tag, tr!("verifying"))
                                }
                                UpdaterStage::Installing => {
                                    format!(
                                        "{} {} ({})",
                                        tr!("Updating to"),
                                        tag,
                                        tr!("installing")
                                    )
                                }
                                _ => format!("{} {}...", tr!("Updating to"), tag),
                            };
                            ui.label(RichText::new(summary).strong());
                            if let Some(frac) = status.fraction()
                                && status.stage == UpdaterStage::Downloading
                            {
                                ui.add(
                                    egui::ProgressBar::new(frac)
                                        .desired_width(140.0)
                                        .show_percentage(),
                                );
                            }
                        });
                    });
                });
            return;
        }

        if let Some(tag) = self.updates.installed_pending_restart.clone() {
            let mut restart_clicked = false;
            let mut later_clicked = false;
            egui::Panel::top("rscommander_update_banner")
                .resizable(false)
                .frame(egui::Frame::new().inner_margin(egui::Margin::same(4)))
                .show(ui, |ui| {
                    skin::with_toolbar_background(ui, 4.0, false, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new(tr!(
                                    "Update {} installed. Restart RSCommander to use the new version.",
                                    &tag
                                ))
                                .strong(),
                            );
                            if skin::button_tone(ui, tr!("Restart now"), Tone::Blue).clicked() {
                                restart_clicked = true;
                            }
                            if skin::button(ui, tr!("Later")).clicked() {
                                later_clicked = true;
                            }
                        });
                    });
                });
            if restart_clicked {
                self.begin_restart_installed(ui.ctx());
            } else if later_clicked {
                self.updates.installed_pending_restart = None;
            }
            return;
        }

        let Some(tag) = self.updates.available.clone() else {
            return;
        };
        let mut start_update = false;
        egui::Panel::top("rscommander_update_banner")
            .resizable(false)
            .frame(egui::Frame::new().inner_margin(egui::Margin::same(4)))
            .show(ui, |ui| {
                skin::with_toolbar_background(ui, 4.0, false, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(format!("{} {tag}", tr!("New version available:")))
                                .strong(),
                        );
                        if skin::button_tone(ui, tr!("Update now"), Tone::Blue).clicked() {
                            start_update = true;
                        }
                        if ui.link(tr!("Open Releases")).clicked()
                            && let Err(err) = platform::open_url(RELEASES_URL)
                        {
                            self.status = tr!("Cannot open: {}", err);
                        }
                        if skin::button(ui, tr!("Skip this version")).clicked() {
                            self.skipped_update = tag.clone();
                            if !self.config_load_failed {
                                let _ = self.save_config();
                            }
                            self.updates.available = None;
                        }
                        if skin::button(ui, tr!("Remind me later")).clicked() {
                            self.updates.available = None;
                        }
                    });
                });
            });
        if start_update {
            self.begin_update_install(ui.ctx(), tag);
        }
    }

    /// 在作用中面板的資料夾執行自訂工具列命令。
    fn run_toolbar_command(&mut self, command: &str) {
        let tab = self.panels[self.active].active_tab();
        if !tab.is_local_folder() {
            self.set_error(tr!("Only available in local folders."));
            return;
        }
        let other = self.panels[1 - self.active].active_tab();
        let paths = platform::CommandPaths {
            cursor: tab
                .cursor_entry()
                .filter(|entry| entry.is_selectable())
                .map(|entry| entry.path.clone()),
            selected: tab.targets().into_iter().map(|entry| entry.path).collect(),
            dir: tab.path.clone(),
            target: other.is_local_folder().then(|| other.path.clone()),
        };
        match platform::run_custom_command(command, &paths) {
            Ok(()) => self.set_status(tr!("Started: {}", command)),
            Err(err) => self.set_error(err),
        }
    }

    fn top_summary_ui(&mut self, ui: &mut egui::Ui) {
        let icons = &self.icons;
        let mut clicked: Option<Icon> = None;
        let mut clicked_command: Option<String> = None;
        let commands = self.effective_prefs().toolbar_commands.clone();
        // 封存檔、遠端與結果清單的項目沒有共同的本機資料夾。
        let active_tab = self.panels[self.active].active_tab();
        let is_local = active_tab.is_local_folder();
        let can_go_back = active_tab.can_go_back();
        let can_go_forward = active_tab.can_go_forward();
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
                        ToolbarButton::Back,
                        Icon::Back,
                        tr!("Back"),
                        keymap.hint(Command::Back),
                        3u8,
                    ),
                    (
                        ToolbarButton::Forward,
                        Icon::Forward,
                        tr!("Forward"),
                        keymap.hint(Command::Forward),
                        3,
                    ),
                    (
                        ToolbarButton::Help,
                        Icon::Help,
                        tr!("Help"),
                        keymap.hint(Command::Help),
                        0,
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
                    (
                        ToolbarButton::Terminal,
                        Icon::Terminal,
                        tr!("Terminal"),
                        keymap.hint(Command::OpenTerminal),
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
                    let enabled = match btn {
                        ToolbarButton::Back => can_go_back,
                        ToolbarButton::Forward => can_go_forward,
                        _ => true,
                    };
                    // 直接 `add`：包在子 `Ui` 裡的按鈕放不下時不會換行。
                    if ui
                        .add_enabled(enabled, |ui: &mut egui::Ui| {
                            skin::tool_item(ui, icons, icon, label, &tip)
                        })
                        .on_hover_text(&tip)
                        .on_disabled_hover_text(&tip)
                        .clicked()
                    {
                        clicked = Some(icon);
                    }
                }
                let mut first = true;
                for item in &commands {
                    let command = item.command.trim();
                    if command.is_empty() {
                        continue;
                    }
                    if std::mem::take(&mut first) {
                        skin::separator(ui, 44.0);
                    }
                    let title = match item.title.trim() {
                        "" => command,
                        title => title,
                    };
                    // 直接 `add`：包在子 `Ui` 裡的按鈕放不下時不會換行。
                    if ui
                        .add_enabled(is_local, |ui: &mut egui::Ui| {
                            skin::tool_item(ui, icons, Icon::Run, title, title)
                        })
                        .on_hover_text(command)
                        .on_disabled_hover_text(tr!("Only available in local folders."))
                        .clicked()
                    {
                        clicked_command = Some(command.to_string());
                    }
                }
            });
        });
        if let Some(command) = clicked_command {
            self.run_toolbar_command(&command);
        }
        match clicked {
            Some(Icon::Back) => self.go_back_panel(self.active),
            Some(Icon::Forward) => self.go_forward_panel(self.active),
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
            Some(Icon::Terminal) => self.open_terminal_panel(self.active),
            _ => {}
        }
    }

    fn bottom_ui(&mut self, ui: &mut egui::Ui) {
        skin::with_toolbar_background(ui, 4.0, true, |ui| self.bottom_bar_contents(ui));
    }

    fn bottom_bar_contents(&mut self, ui: &mut egui::Ui) {
        let show_function_bar = self.effective_prefs().show_function_bar;
        let show_command_line = self.effective_prefs().show_command_line;

        // Function key bar
        let hidden = self.effective_prefs().hidden_bottom_buttons.clone();
        let visible = |command: Command| !hidden.contains(&command);
        if show_function_bar && BOTTOM_BUTTONS.into_iter().any(visible) {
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
                // 目前最後一個按鈕的分組；換組時才畫分隔線，整組隱藏時不留多餘的線。
                let mut last_group = None;
                for (icon, command, tone) in keys {
                    if !visible(command) {
                        continue;
                    }
                    last_group = Some(0);
                    let label = format!("{} {}", keymap.label(command), command.name());
                    if skin::bar_button(ui, icons, Some(icon), &label, tone, &label).clicked() {
                        clicked = Some(icon);
                    }
                }
                // (分組, 指令, 圖示, 顯示文字, 無障礙標籤 / 提示)；選取與剪貼簿類只顯示圖示，讓整列放得下。
                let hint = |command| keymap.hint(command);
                let select_none = tr!("Select None").to_string();
                let invert = tr!("Invert selection").to_string();
                let extras = [
                    (
                        1,
                        Command::SelectAll,
                        Icon::SelectAll,
                        "",
                        hint(Command::SelectAll),
                    ),
                    (1, Command::DeselectAll, Icon::SelectNone, "", select_none),
                    (1, Command::InvertSelection, Icon::Invert, "", invert),
                    (2, Command::CutFiles, Icon::Cut, "", hint(Command::CutFiles)),
                    (
                        2,
                        Command::CopyFiles,
                        Icon::CopyClip,
                        "",
                        hint(Command::CopyFiles),
                    ),
                    (
                        2,
                        Command::PasteFiles,
                        Icon::Paste,
                        "",
                        hint(Command::PasteFiles),
                    ),
                    (
                        3,
                        Command::MultiRename,
                        Icon::Rename,
                        tr!("Rename"),
                        hint(Command::MultiRename),
                    ),
                    (
                        3,
                        Command::Pack,
                        Icon::Archive,
                        tr!("Pack"),
                        hint(Command::Pack),
                    ),
                ];
                for (group, command, icon, label, tip) in extras {
                    if !visible(command) {
                        continue;
                    }
                    if last_group.is_some_and(|last| last != group) {
                        skin::separator(ui, 22.0);
                    }
                    last_group = Some(group);
                    if skin::bar_button(ui, icons, Some(icon), label, Tone::Silver, &tip)
                        .on_hover_text(tip)
                        .clicked()
                    {
                        clicked = Some(icon);
                    }
                }
                let show_dirs_first = visible(Command::ToggleDirsFirst);
                let show_hidden = visible(Command::ToggleShowHidden);
                if !show_dirs_first && !show_hidden {
                    return;
                }
                // 靠右的版面不會自動換行；剩餘寬度不足時先換行，以免蓋住前面的按鈕。
                let labels = [
                    (show_dirs_first, tr!("Folders first")),
                    (show_hidden, tr!("Hidden")),
                ];
                let needed: f32 = labels
                    .iter()
                    .filter(|(shown, _)| *shown)
                    .map(|(_, text)| skin::checkbox_width(ui, text) + ui.spacing().item_spacing.x)
                    .sum();
                if ui.available_size_before_wrap().x < needed {
                    ui.end_row();
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if show_dirs_first
                        && skin::checkbox(ui, &mut self.dirs_first, tr!("Folders first")).changed()
                    {
                        self.refresh_both_active_panels();
                    }
                    if show_hidden
                        && skin::checkbox(ui, &mut self.show_hidden, tr!("Hidden")).changed()
                    {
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
                let cmdline_id = ui.make_persistent_id("bottom_cmdline_input");
                // 在繪製 TextEdit 前攔截 Tab／Shift+Tab，防止 egui 將焦點移離命令列。
                let mut tab_completed = false;
                if ui.memory(|m| m.has_focus(cmdline_id)) {
                    let shift_tab =
                        ui.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, Key::Tab));
                    let plain_tab = !shift_tab
                        && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Tab));
                    if shift_tab || plain_tab {
                        self.complete_command_line(shift_tab);
                        tab_completed = true;
                    }
                }
                let resp = skin::field_sized(
                    ui,
                    [width, 22.0],
                    egui::TextEdit::singleline(&mut self.cmdline)
                        .id(cmdline_id)
                        .font(TextStyle::Monospace)
                        .hint_text(tr!(
                            "Command line: cd <dir>, md <name>, rd <empty dir>, or a program to run"
                        )),
                );
                if tab_completed {
                    resp.request_focus();
                }
                if self.cmdline_cursor_end {
                    self.cmdline_cursor_end = false;
                    if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), cmdline_id) {
                        let end = egui::text::CCursor::new(self.cmdline.chars().count());
                        state
                            .cursor
                            .set_char_range(Some(egui::text::CCursorRange::one(end)));
                        state.store(ui.ctx(), cmdline_id);
                    }
                }
                let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                if resp.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
                    self.cmdline.clear();
                    self.cmdline_completion = None;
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
            if let Modal::MultiRename(dialog) = &mut modal
                && dialog.needs_save
            {
                dialog.needs_save = false;
                self.rename_presets = dialog.presets.clone();
                if let Err(err) = self.save_config() {
                    self.set_error(tr!("Failed to save rename presets: {}", err));
                } else {
                    self.set_status(tr!("Rename presets saved."));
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
            } else if matches!(
                outcome,
                Outcome::SearchView { .. } | Outcome::ShowDifference { .. }
            ) {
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
                        target_with_name: false,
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
                            self.undo_stack
                                .push(UndoEntry::NewFolder { path: path.clone() });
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
                for window in &self.lister_windows {
                    let mut window = window.lock();
                    if window.follow_cursor {
                        window.request_reload();
                    }
                }
                self.resume_archive_action(zip_path, next);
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
            Outcome::SwitchDrive { panel, root } => self.switch_drive(panel, &root),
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
            Outcome::MultiRename { panel, plan } => {
                self.active = panel;
                match execute_rename_plan(&plan) {
                    Ok(report) => {
                        if report.moved > 0 {
                            let pairs: Vec<(PathBuf, PathBuf)> = plan
                                .iter()
                                .filter(|item| !item.unchanged)
                                .map(|item| (item.from.clone(), item.to.clone()))
                                .collect();
                            if !pairs.is_empty() {
                                self.undo_stack.push(UndoEntry::MultiRename { pairs });
                            }
                        }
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
            Outcome::ChangeAttributes {
                panel,
                targets,
                change,
            } => {
                self.active = panel;
                match attrs::apply_attributes(&targets, &change) {
                    Ok(count) => {
                        self.refresh_both_active_panels();
                        self.set_status(tr!("Updated attributes on {} item(s)", count));
                    }
                    Err(err) => self.set_error(tr!("Change attributes failed: {}", err)),
                }
            }
            Outcome::CreateLink {
                panel,
                target,
                link_path,
                kind,
            } => {
                self.active = panel;
                let base_dir = self.panels[panel].active_tab().path.clone();
                let resolved = resolve_typed_path(&base_dir, &link_path.to_string_lossy());
                match ops::create_link(&target, &resolved, kind) {
                    Ok(created) => {
                        self.undo_stack.push(UndoEntry::CreateLink {
                            path: created.clone(),
                        });
                        self.refresh_both_active_panels();
                        self.set_status(tr!("Created link: {}", display_path(&created)));
                    }
                    Err(err) => self.fail(tr!("Create link failed"), err),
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
            Outcome::ShowDifference { name, is_dir } => self.point_panels_at(&name, is_dir),
            Outcome::ListDifferences { recursive } => {
                if recursive {
                    self.spawn_compare_lists_job(ctx, true);
                } else {
                    self.start_list_differences();
                }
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
                #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
                let tray_icon_changed = self.app_icon != settings.app_icon;
                #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
                let tray_language_changed = self.language != settings.language;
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
                #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
                self.sync_tray_after_settings(tray_icon_changed, tray_language_changed);
                set_external_archive_tools(ExternalArchiveTools {
                    rar_path: self.prefs.rar_path.clone(),
                    unrar_path: self.prefs.unrar_path.clone(),
                    external_rar: self.prefs.external_rar,
                });
                set_verify_copies(self.prefs.verify_copies);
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

/// 主視窗最小化或被完全遮住時叫到最前面，讓使用者看得到對話框或指令結果。
fn reveal_main_window(ctx: &egui::Context) {
    let hidden = ctx.input(|i| {
        let v = i.viewport();
        v.minimized == Some(true) || v.visible() == Some(false)
    });
    if hidden {
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }
}

impl eframe::App for App {
    /// 每次 `ui` 之前呼叫；主視窗最小化或被完全遮住時 eframe 只呼叫這裡，不呼叫 `ui`。
    /// 不看畫面也必須持續的工作放在這裡：背景佇列接續下一項、關閉確認與系統匣選單。
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_transfer_queue(ctx);
        self.handle_close_request(ctx);
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        self.poll_native_menu(ctx);
    }

    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        if raw_input.viewport_id == egui::ViewportId::ROOT
            && std::mem::take(&mut self.release_pointer)
        {
            // 位置放在視窗外，避免被當成點擊；排在最前面，不蓋掉之後的游標移動。
            let release = egui::Event::PointerButton {
                pos: egui::pos2(-1.0, -1.0),
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            };
            raw_input
                .events
                .splice(0..0, [release, egui::Event::PointerGone]);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        #[cfg(target_os = "linux")]
        self.register_global_menu(frame);
        self.repaint_ctx = Some(ui.ctx().clone());
        let minimized = ui.ctx().input(|i| i.viewport().minimized) == Some(true);
        let window_size = ui.max_rect().size() * ui.ctx().zoom_factor();
        if !minimized
            && window_size.x.is_finite()
            && window_size.y.is_finite()
            && window_size.x >= MIN_WINDOW_WIDTH
            && window_size.y >= MIN_WINDOW_HEIGHT
        {
            self.last_window_size = window_size;
        }
        self.follow_system_theme(ui.ctx());
        // 主視窗隱藏期間關閉的 Lister 先移除，避免接下來的按鍵又找到它。
        self.closing_listers.extend(
            self.lister_windows
                .extract_if(.., |window| window.lock().is_closed()),
        );
        self.closing_listers
            .retain(|window| !window.release(ui.ctx()));
        self.poll_job();
        // 測試預設不監看，避免背景重新讀取影響其他測試。
        #[cfg(not(test))]
        {
            self.start_dir_watcher(ui.ctx());
            self.start_drive_watcher(ui.ctx());
        }
        self.poll_listings(ui.ctx());
        self.poll_dir_watcher(ui.ctx());
        self.poll_drive_watcher(ui.ctx());
        self.poll_remote_task(ui.ctx());
        self.poll_space_calc(ui.ctx());
        self.poll_archive_load(ui.ctx());
        self.poll_dir_sizes(ui.ctx());
        self.poll_branch_view(ui.ctx());
        self.poll_inline_rename(ui.ctx());
        #[cfg(feature = "update-check")]
        self.poll_updates(ui.ctx());
        self.thumbnails.poll(ui.ctx());
        self.handle_keyboard(ui.ctx());
        // 關閉確認視窗優先，避免兩個視窗互搶焦點與 Esc。
        if self.job.is_none() && !self.confirm_close_job {
            if self.modal.is_some() && !self.modal_shown {
                crate::dialogs::focus::dialog_opened(ui.ctx());
            }
            self.modal_ui(ui.ctx());
            if self.modal_shown && self.modal.is_none() {
                crate::dialogs::focus::clear_focus(ui.ctx());
            }
            self.modal_shown = self.modal.is_some();
        }
        self.job_ui(ui.ctx());
        self.transfer_queue_ui(ui.ctx());
        self.close_confirm_ui(ui.ctx());
        #[cfg(feature = "update-check")]
        self.update_permission_prompt_ui(ui.ctx());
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
                .show(ui, |ui| {
                    // 不畫底色會露出接近黑色的視窗清除色，淺色主題的文字就看不見。
                    skin::with_toolbar_background(ui, 2.0, false, |ui| self.menubar_ui(ui));
                });
        }

        if self.effective_prefs().show_toolbar {
            egui::Panel::top("rscommander_top")
                .resizable(false)
                .frame(egui::Frame::new().inner_margin(egui::Margin::same(4)))
                .show(ui, |ui| self.top_summary_ui(ui));
        }

        #[cfg(feature = "update-check")]
        self.update_banner_ui(ui);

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
        let right_response = egui::CentralPanel::default()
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

        self.drag_files_out(ui.ctx(), frame);
        self.handle_drag_and_drop_overlay(
            ui.ctx(),
            frame,
            left_response.response.rect,
            right_response.response.rect,
        );

        // 在主視窗所有面板繪製完成後渲染獨立 Lister／Quick View 視窗。
        self.render_lister_windows(ui.ctx());

        // 放在最後，本次畫面造成的選取變更才會反映到原生選單。
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        self.sync_native_menu(ui.ctx());
    }

    fn on_exit(&mut self) {
        // eframe 原生關閉路徑（例如 Cmd+Q 或 process::exit）可能不會執行 Drop，
        // 必須在此先儲存設定檔，確保最後的視窗尺寸不會遺失。
        #[cfg(feature = "update-check")]
        self.updates.clear_restart_signal_file();
        self.save_on_exit_if_needed();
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
        self.save_on_exit_if_needed();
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

/// 讓編輯器視窗沿用檔案管理器的語言、字型、配色與圖示；`first` 以外只在深淺色改變時重新套用。
pub(crate) fn apply_editor_look(ctx: &egui::Context, cfg: &Config, first: bool) {
    if first {
        configure_style(ctx);
        i18n::set_language(cfg.language);
        let family = cfg.font_family.trim();
        let installed = if family.is_empty() {
            Vec::new()
        } else {
            fonts::installed_fonts()
        };
        // 找不到字型時主程式已提示過，這裡直接使用內建字型。
        if apply_font_settings(
            ctx,
            &installed,
            family,
            cfg.font_size,
            cfg.font_bold,
            cfg.font_italic,
        )
        .is_err()
        {
            install_builtin_font(ctx, cfg.font_size);
        }
        apply_app_icon(ctx, cfg.app_icon);
    } else if resolve_dark(ctx, cfg.theme) == skin::is_dark() {
        return;
    }
    let light = ThemeSettings::from_hex(
        &cfg.panel_bg,
        &cfg.text_color,
        &cfg.selection_color,
        &cfg.marked_color,
        ThemeSettings::default(),
    );
    let dark = ThemeSettings::from_hex(
        &cfg.dark_panel_bg,
        &cfg.dark_text_color,
        &cfg.dark_selection_color,
        &cfg.dark_marked_color,
        ThemeSettings::dark_default(),
    );
    apply_appearance(ctx, cfg.theme, &light, &dark);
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

/// 把等寬字型換成指定字型；`None` 還原成內建等寬字型。只能在畫面更新期間呼叫。
pub(crate) fn set_monospace_font(ctx: &egui::Context, data: Option<Vec<u8>>) {
    const KEY: &str = "compare_font";
    let mut defs = ctx.fonts(|fonts| fonts.definitions().clone());
    defs.font_data.remove(KEY);
    let family = defs
        .families
        .entry(egui::FontFamily::Monospace)
        .or_default();
    family.retain(|name| name != KEY);
    if let Some(data) = data {
        family.insert(0, KEY.to_string());
        let data = Arc::new(egui::FontData::from_owned(data));
        defs.font_data.insert(KEY.to_string(), data);
    }
    ctx.set_fonts(defs);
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

pub(crate) fn resolve_typed_path(base: &Path, text: &str) -> PathBuf {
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

/// 檔案列表／縮圖拖放的 egui payload。
#[derive(Clone, Debug)]
pub(super) struct FileDragPayload {
    pub(super) source_panel: usize,
    pub(super) paths: Vec<PathBuf>,
}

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
    SwitchDrive {
        panel: usize,
        root: PathBuf,
    },
    OpenHotlist(usize),
    DisconnectRemote(usize),
    CycleViewMode(usize),
    BeginPathEdit(usize),
    EndPathEdit(usize),
    NavigateBreadcrumb {
        panel: usize,
        target: panel_ui::BreadcrumbTarget,
    },
    SetQuickFilter {
        panel: usize,
        mask: String,
    },
    CloseQuickFilter {
        panel: usize,
        clear: bool,
    },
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
    RowRangeSelected {
        panel: usize,
        idx: usize,
        additive: bool,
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
    MiddleClickRow {
        panel: usize,
        idx: usize,
    },
    DropFiles {
        target_panel: usize,
        sources: Vec<PathBuf>,
        dest_dir: PathBuf,
        is_move: bool,
    },
}

/// 背景資料夾大小計算事件。
enum DirSizeEvent {
    Folder {
        panel: usize,
        path: PathBuf,
        bytes: u64,
    },
    Summary {
        count: usize,
        total_bytes: u64,
    },
}

/// 背景 Branch View（`Ctrl+B`）掃描結果。
struct BranchViewResult {
    panel: usize,
    root: PathBuf,
    items: Vec<crate::core::entry::FileEntry>,
    truncated: bool,
}

/// 遞迴收集 `root` 下所有一般檔案供 Branch View 顯示（不追蹤目錄 symlink 以防迴圈）。
fn collect_branch_view_entries(
    root: &Path,
    show_hidden: bool,
) -> (Vec<crate::core::entry::FileEntry>, bool) {
    const MAX_BRANCH_ITEMS: usize = 100_000;
    let normalized_root = crate::panel::normalize_dir(root).unwrap_or_else(|_| root.to_path_buf());
    let mut out = Vec::new();
    let mut stack = vec![normalized_root.clone()];
    let mut truncated = false;

    while let Some(dir) = stack.pop() {
        let Ok(read_dir) = std::fs::read_dir(&dir) else {
            continue;
        };
        for item in read_dir.flatten() {
            let Ok(ft) = item.file_type() else {
                continue;
            };
            let name = item.file_name().to_string_lossy().into_owned();
            let path = item.path();
            let is_symlink = ft.is_symlink();
            let meta = if is_symlink {
                std::fs::metadata(&path).ok()
            } else {
                item.metadata().ok()
            };
            let is_dir = ft.is_dir() || (is_symlink && path.is_dir());
            let attributes = crate::core::listing::entry_attributes(
                &name,
                &path,
                is_dir,
                is_symlink,
                meta.as_ref(),
            );
            let hidden = attributes & crate::core::entry::FILE_ATTRIBUTE_HIDDEN != 0;
            if hidden && !show_hidden {
                continue;
            }
            if is_dir {
                // 不深入 symlink 目錄避免無限迴圈。
                if !is_symlink {
                    stack.push(path);
                }
                continue;
            }
            let rel_name = path
                .strip_prefix(&normalized_root)
                .ok()
                .map(|rel| rel.to_string_lossy().into_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| name.clone());
            let ext = crate::core::listing::extension_of(&name);
            out.push(crate::core::entry::FileEntry {
                name: rel_name,
                path,
                kind: if is_symlink {
                    crate::core::entry::EntryKind::Symlink
                } else {
                    crate::core::entry::EntryKind::File
                },
                size: meta.as_ref().map(|m| m.len()).unwrap_or(0),
                modified: meta.as_ref().and_then(|m| m.modified().ok()),
                attributes,
                extension: ext,
            });
            if out.len() >= MAX_BRANCH_ITEMS {
                truncated = true;
                return (out, truncated);
            }
        }
    }
    (out, truncated)
}

/// 底部命令列 Tab 補全循環狀態。
struct CmdlineCompletion {
    last_result: String,
    candidates: Vec<String>,
    index: usize,
}

/// 視需要為含空白的命令列參數補上雙引號。
fn quote_cmdline_arg(arg: &str) -> String {
    if arg.contains(char::is_whitespace) && !arg.starts_with('"') {
        format!("\"{arg}\"")
    } else {
        arg.to_string()
    }
}

/// 依 `base_dir` 計算底部命令列最後一個 token 的 Tab 補全候選完整命令字串清單。
fn complete_cmdline_candidates(cmdline: &str, base_dir: &Path) -> Vec<String> {
    // 找出最後一個 token 的起點（支援未閉合雙引號）。
    let mut in_quotes = false;
    let mut token_start = 0usize;
    for (idx, ch) in cmdline.char_indices() {
        if ch == '"' {
            in_quotes = !in_quotes;
        } else if ch.is_whitespace() && !in_quotes {
            token_start = idx + ch.len_utf8();
        }
    }
    let prefix_cmd = &cmdline[..token_start];
    let raw_token = &cmdline[token_start..];
    let quoted = raw_token.starts_with('"');
    let unquoted = raw_token.trim_start_matches('"').trim_end_matches('"');

    // 拆出 token 內的資料夾前綴與檔名前綴。
    let (dir_part, name_prefix) = match unquoted.rfind(['/', '\\']) {
        Some(pos) => (&unquoted[..=pos], &unquoted[pos + 1..]),
        None => ("", unquoted),
    };
    let search_dir = if dir_part.is_empty() {
        base_dir.to_path_buf()
    } else {
        let p = Path::new(dir_part);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            base_dir.join(p)
        }
    };
    let Ok(read_dir) = std::fs::read_dir(&search_dir) else {
        return Vec::new();
    };
    let prefix_lower = name_prefix.to_lowercase();
    let sep = if dir_part.contains('/') {
        '/'
    } else {
        std::path::MAIN_SEPARATOR
    };
    let mut matches: Vec<(bool, String)> = Vec::new();
    for entry in read_dir.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.to_lowercase().starts_with(&prefix_lower) {
            continue;
        }
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        matches.push((is_dir, name));
    }
    // 資料夾優先，其次依名稱不分大小寫排序。
    matches.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase()))
    });
    matches
        .into_iter()
        .map(|(is_dir, name)| {
            let mut full_token = format!("{dir_part}{name}");
            if is_dir {
                full_token.push(sep);
            }
            let rendered = if quoted || full_token.contains(char::is_whitespace) {
                format!("\"{full_token}\"")
            } else {
                full_token
            };
            format!("{prefix_cmd}{rendered}")
        })
        .collect()
}

/// 背景讀取中的大型封存檔，見 [`App::defer_slow_archive`]。
struct ArchiveLoad {
    rx: mpsc::Receiver<std::io::Result<()>>,
    panel: usize,
    zip_path: PathBuf,
    from: (PathBuf, Option<PathBuf>),
    next: AfterPassword,
}

/// 封存檔根目錄的所有項目，作為「全部」的選取。
fn archive_root_selections(entries: &[FileEntry]) -> Vec<String> {
    entries
        .iter()
        .filter(|e| e.is_selectable())
        .map(|e| {
            if e.is_dir_like() {
                format!("{}/", e.name.trim_matches('/'))
            } else {
                e.name.clone()
            }
        })
        .collect()
}

/// 封存檔密碼驗證成功，或背景讀完清單後要繼續的動作。
#[derive(Clone)]
pub(crate) enum AfterPassword {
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
    /// 測試封存檔；`selections` 供驗證密碼，檔名清單已加密時為空。
    Test { selections: Vec<String> },
    /// 對游標所在、檔名清單已加密的封存檔開啟解壓對話框。
    Extract { into_subfolder: bool },
}

enum Modal {
    Transfer(TransferDialog),
    Move(MoveDialog),
    Mkdir(MkdirDialog),
    NewFile(NewFileDialog),
    Delete(DeleteDialog),
    SelectMask(SelectMaskDialog),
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
    Differences(DifferencesDialog),
    Sync(SyncDialog),
    Settings(Box<SettingsDialog>),
    RemoteManager(RemoteManagerDialog),
    RemoteTransfer(RemoteTransferDialog),
    RemoteRename(RemoteRenameDialog),
    ChangeAttributes(ChangeAttrsDialog),
    CreateLink(CreateLinkDialog),
}

pub(crate) enum Outcome {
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
        /// 複製單一來源時的新檔名；None 表示沿用來源檔名。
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
    SwitchDrive {
        panel: usize,
        root: PathBuf,
    },
    SelectMask {
        panel: usize,
        mask: String,
        select: bool,
    },
    MultiRename {
        panel: usize,
        plan: Vec<crate::core::rename::RenamePlanItem>,
    },
    ChangeAttributes {
        panel: usize,
        targets: Vec<PathBuf>,
        change: AttrChange,
    },
    CreateLink {
        panel: usize,
        target: PathBuf,
        link_path: PathBuf,
        kind: LinkKind,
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
    /// 差異清單選取了一列：兩側面板的游標移過去，對話框保持開啟。
    ShowDifference {
        name: String,
        is_dir: bool,
    },
    /// 重新比較並開啟差異清單。
    ListDifferences {
        recursive: bool,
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

/// 開啟檔案時是否當成封存檔處理。
///
/// Office 文件本身是 ZIP，但一般開啟時交給系統預設程式；明確要求開新分頁時仍可瀏覽內容。
fn opens_as_archive(path: &Path, new_tab: bool) -> bool {
    let is_document = path
        .file_name()
        .is_some_and(|name| is_document_extension(&name.to_string_lossy()))
        // 舊版格式無法預覽，但副檔名為 .doc 的檔案內容可能其實是 docx（ZIP）。
        || path.extension().is_some_and(|ext| {
            ["doc", "dot", "ppt", "pps", "pot"]
                .iter()
                .any(|legacy| ext.eq_ignore_ascii_case(legacy))
        });
    (new_tab || !is_document) && is_archive_file(path)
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
    // OOXML 檔案本身是 ZIP，須先於封存檔摘要判斷。
    if is_document_extension(&entry.name) {
        let view = if let Some(arch) = &tab.archive {
            let Some(inner) = inner_path_from_entry(&arch.zip_path, &entry.path) else {
                return (
                    key,
                    QuickPreview::Empty(tr!("Cannot resolve archive entry").to_string()),
                );
            };
            DocView::open_archive_entry(arch.zip_path.clone(), inner, &entry.name)
        } else {
            DocView::open_file(entry.path.clone(), &entry.name)
        };
        return (key, QuickPreview::Document(Box::new(view)));
    }
    if !tab.is_archive()
        && let Some(format) = detect_archive_format(&entry.path)
    {
        let format_title = format.title();
        if archive_listing_is_slow(&entry.path) {
            return (
                key,
                QuickPreview::Folder(slow_archive_summary(entry, format_title)),
            );
        }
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

    if tab
        .archive
        .as_ref()
        .is_some_and(|arch| is_slow_archive(&arch.zip_path))
    {
        // 每移動一次游標就要解碼一大段資料，畫面會卡住。
        return (
            key,
            QuickPreview::Empty(tr!("Large archive. Press F3 to view this file.").to_string()),
        );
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

    let read = if let Some(arch) = &tab.archive {
        match inner_path_from_entry(&arch.zip_path, &entry.path) {
            Some(inner) => read_archive_entry(
                &arch.zip_path,
                &inner,
                Some(max_text_bytes.max(64 * 1024) as u64),
            )
            .map(|data| (data.bytes, data.size))
            .map_err(|err| tr!("Cannot read archive entry: {}", err)),
            None => Err(tr!("Cannot resolve archive entry.").to_string()),
        }
    } else {
        load_file_prefix(&entry.path, max_text_bytes).map(|loaded| (loaded.bytes, loaded.file_size))
    };
    let markup = Markup::from_name(&entry.name);
    let content = match read {
        Ok((bytes, size)) => {
            let encoding = markup.and_then(|markup| markup.encoding(&bytes));
            content_from_bytes(bytes, size, encoding)
        }
        Err(err) => ViewerContent::Message(err),
    };
    if render_markdown
        && let ViewerContent::Text { text, .. } = &content
        && let Some(markup) = markup
    {
        return (key, QuickPreview::Markdown(markup.view(ctx, text)));
    }
    (key, QuickPreview::Content(content))
}

/// 還沒讀過清單的大型壓縮 tar 只顯示基本資訊，不為了預覽解碼整份檔案。
pub(crate) fn slow_archive_summary(entry: &FileEntry, title: &str) -> String {
    [
        title.to_string(),
        display_path(&entry.path),
        format_size(entry.size),
        String::new(),
        tr!("Large archive. Open it to list its contents.").to_string(),
    ]
    .join("\n")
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
        QuickPreview::Document(view) => view.ui(ui, height),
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
        | JobKind::TestArchive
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
        Modal::Differences(dialog) => render_differences_dialog(ctx, dialog),
        Modal::Sync(dialog) => render_sync_dialog(ctx, dialog),
        Modal::Settings(dialog) => render_settings_dialog(ctx, dialog, icons),
        Modal::RemoteManager(dialog) => render_remote_manager_dialog(ctx, dialog),
        Modal::RemoteTransfer(dialog) => render_remote_transfer_dialog(ctx, dialog),
        Modal::RemoteRename(dialog) => render_remote_rename_dialog(ctx, dialog),
        Modal::ChangeAttributes(dialog) => render_change_attrs_dialog(ctx, dialog),
        Modal::CreateLink(dialog) => render_create_link_dialog(ctx, dialog),
    }
}

/// 僅於無任何修飾鍵時偵測 `F2`（避免 Shift+F2 / Ctrl+F2 / Alt+F2 誤觸發加入佇列）。
pub(crate) fn is_plain_f2_pressed(ctx: &egui::Context) -> bool {
    ctx.input(|i| i.key_pressed(Key::F2) && i.modifiers.is_none())
}

pub(crate) fn policy_from_flags(conflicts: &[PathBuf], flags: &[bool]) -> ConflictPolicy {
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

/// 測試用的假系統剪貼簿：避免測試讀寫使用者真正的剪貼簿，各執行緒內容互不影響。
#[cfg(test)]
mod fake_clipboard {
    use std::cell::RefCell;
    use std::io;
    use std::path::PathBuf;

    type Content = (Vec<PathBuf>, Option<bool>);

    thread_local! {
        static CONTENT: RefCell<Content> = const { RefCell::new((Vec::new(), None)) };
    }

    pub(super) fn clipboard_clear() -> io::Result<()> {
        CONTENT.take();
        Ok(())
    }

    pub(super) fn clipboard_write_paths(paths: &[PathBuf], cut: bool) -> io::Result<()> {
        CONTENT.replace((paths.to_vec(), Some(cut)));
        Ok(())
    }

    pub(super) fn clipboard_read_paths() -> io::Result<Content> {
        Ok(CONTENT.with_borrow(Clone::clone))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::config::{ColumnKind, DEFAULT_FONT_SIZE};
    use crate::core::remote::RemoteProtocol;
    use crate::core::rename::CaseMode;
    use crate::core::search::SizeUnit;
    use crate::dialogs::archive::{accept_archive_password, replace_pack_extension};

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
    fn column_separators_follow_pointer() {
        let root = temp_root("column_separator_follow");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        let mut harness = build_harness(&root, &left, &right);
        for _ in 0..4 {
            harness.step();
        }
        let header = |h: &egui_kittest::Harness<'static, App>, label: &str| {
            h.query_all_by_label_contains(label)
                .map(|n| n.rect())
                .min_by(|a, b| a.min.x.total_cmp(&b.min.x))
                .unwrap()
        };
        // (分隔線左欄, 右欄, 位移)；Name 與 Ext 之間往左拖即縮小 Name。
        for (a, b, dx) in [
            ("Name", "Ext", -60.0),
            ("Name", "Ext", 30.0),
            ("Ext", "Size", 20.0),
            ("Size", "Date", -25.0),
        ] {
            let (a0, b0) = (header(&harness, a), header(&harness, b));
            let sep = egui::pos2((a0.max.x + b0.min.x) * 0.5, a0.center().y);
            drag_horizontally(&mut harness, sep, dx);
            let (a1, b1) = (header(&harness, a), header(&harness, b));
            assert!(
                (a1.width() - a0.width() - dx).abs() <= 1.5,
                "{a}|{b} 拖曳 {dx}：左欄寬 {} 變為 {}",
                a0.width(),
                a1.width()
            );
            assert!((b1.width() - b0.width() + dx).abs() <= 1.5);
            assert!((b1.max.x - b0.max.x).abs() <= 1.0, "右側欄位不應移動");
        }
        // 放開後寫入設定檔，另一面板同步。
        let prefs = harness.state().prefs.clone();
        let saved = Config::parse(&std::fs::read_to_string(root.join("test.ini")).unwrap());
        assert_eq!(saved.col_width_ext, prefs.col_width_ext);
        assert_eq!(saved.col_width_size, prefs.col_width_size);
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
    fn toolbar_terminal_button_runs_configured_terminal() {
        let root = temp_root("toolbar_terminal");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        let mut harness = build_harness(&root, &left, &right);
        // 以會在面板目錄留下檔案的命令代替終端機，證明按鈕用了設定的命令與目錄。
        #[cfg(not(windows))]
        let command = r#"touch "%d/opened""#;
        // Windows 另外確認終端機有自己的主控台：同一主控台只有它一個行程，
        // 且標準輸出沒有被導向本程式時，才留下檔案。
        #[cfg(windows)]
        let command = concat!(
            r#"powershell -NoProfile -Command "$q = [string][char]34; "#,
            r#"$k = Add-Type -PassThru -Name K -MemberDefinition ('[DllImport(' + $q + 'kernel32' + $q + ')] "#,
            r#"public static extern uint GetConsoleProcessList(uint[] p, uint n);'); "#,
            r#"if ($k::GetConsoleProcessList((New-Object uint32[] 8), 8) -eq 1 -and -not [Console]::IsOutputRedirected) { New-Item opened }""#,
        );
        harness.state_mut().prefs.external_terminal = command.to_string();
        for _ in 0..4 {
            harness.step();
        }
        let hint = harness.state().keymap.hint(Command::OpenTerminal);
        harness
            .get_by_role_and_label(egui::Role::Button, &hint)
            .click();
        harness.step();
        let opened = left.join("opened");
        for _ in 0..1000 {
            if opened.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(opened.exists());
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
        // 比較兩側同一欄標題的距離，不受 egui 版本間的內距差異影響。
        let left_x = harness
            .query_all_by_label_contains("Name")
            .map(|n| n.rect().min.x)
            .fold(f32::MAX, f32::min);
        let distance = right_panel_x(&harness) - left_x;
        assert!(
            (distance - 380.0).abs() <= 2.0,
            "左右面板應平分，實際距離 {distance}"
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
        harness.get_by_label("b").click();
        harness.step();
        let tab = harness.state().panels[LEFT].active_tab();
        assert_eq!(tab.entries[tab.cursor].name, "b.txt");
    }

    #[test]
    fn clicking_visible_row_does_not_scroll_list() {
        let root = temp_root("click_no_scroll");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        for i in 0..200 {
            std::fs::write(left.join(format!("f{i:03}.txt")), b"x").unwrap();
        }
        let mut harness = build_harness(&root, &left, &right);
        harness.run();
        let tab = harness.state_mut().panels[LEFT].active_tab_mut();
        tab.scroll_offset_y = 1000.0;
        tab.restore_scroll_offset();
        harness.run();
        let offset = |h: &egui_kittest::Harness<'static, App>| {
            h.state().panels[LEFT].active_tab().scroll_offset_y
        };
        let before = offset(&harness);
        assert!(before > 0.0);

        // 取可視範圍上、下緣附近的列，置中捲動時一定會位移。
        let visible: Vec<String> = (0..200)
            .map(|i| format!("f{i:03}.txt"))
            .filter(|name| {
                harness
                    .query_by_label(name.trim_end_matches(".txt"))
                    .is_some()
            })
            .collect();
        let top = visible[3].clone();
        let bottom = visible[visible.len() - 4].clone();
        let check = |h: &egui_kittest::Harness<'static, App>, name: &str| {
            let tab = h.state().panels[LEFT].active_tab();
            assert_eq!(tab.entries[tab.cursor].name, name);
            assert_eq!(offset(h), before, "點擊 {name} 不應捲動清單");
        };

        harness.get_by_label(top.trim_end_matches(".txt")).click();
        harness.run();
        check(&harness, &top);
        harness
            .get_by_label(bottom.trim_end_matches(".txt"))
            .click_modifiers(egui::Modifiers::COMMAND);
        harness.run();
        check(&harness, &bottom);
        harness
            .get_by_label(top.trim_end_matches(".txt"))
            .click_secondary();
        harness.run();
        check(&harness, &top);

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn entering_scrolls_to_top_and_going_up_keeps_position() {
        let root = temp_root("nav_scroll");
        let left = root.join("left");
        let right = root.join("right");
        let sub = left.join("d100");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        for i in 0..200 {
            std::fs::create_dir_all(left.join(format!("d{i:03}"))).unwrap();
            std::fs::write(left.join(format!("f{i:03}.txt")), b"x").unwrap();
            std::fs::write(sub.join(format!("s{i:03}.txt")), b"x").unwrap();
        }
        let zip = left.join("f100.zip");
        crate::core::archive::create_zip(&zip, std::slice::from_ref(&sub), true).unwrap();

        let offset = |h: &egui_kittest::Harness<'static, App>| {
            h.state().panels[LEFT].active_tab().scroll_offset_y
        };
        for mode in [ViewMode::Full, ViewMode::Thumbnails] {
            let mut harness = build_harness(&root, &left, &right);
            harness.state_mut().set_panel_view_mode(LEFT, mode);
            harness.run();
            let scroll_to = |h: &mut egui_kittest::Harness<'static, App>, name: &str| {
                let tab = h.state_mut().panels[LEFT].active_tab_mut();
                let pos = tab.entries.iter().position(|e| e.name == name);
                tab.set_cursor(pos.unwrap());
                h.run();
                // 再多捲一點，讓該項目不在可視範圍邊緣。
                let tab = h.state_mut().panels[LEFT].active_tab_mut();
                tab.scroll_offset_y += 100.0;
                tab.restore_scroll_offset();
                h.run();
                offset(h)
            };

            for name in ["d100", "f100.zip"] {
                let before = scroll_to(&mut harness, name);
                assert!(before > 0.0);
                // 進入後從頂端開始。
                if name == "d100" {
                    harness.state_mut().navigate_panel(LEFT, &sub);
                } else {
                    let tab = harness.state_mut().panels[LEFT].active_tab_mut();
                    tab.open_archive(&zip, "", true, true).unwrap();
                }
                harness.run();
                assert_eq!(offset(&harness), 0.0, "{mode:?} {name}");
                // 在裡面捲動過也不影響回上一層的位置。
                let tab = harness.state_mut().panels[LEFT].active_tab_mut();
                tab.set_cursor(150);
                harness.run();
                harness.state_mut().go_up_panel(LEFT);
                harness.run();
                assert_eq!(offset(&harness), before, "{mode:?} {name}");
                let tab = harness.state().panels[LEFT].active_tab();
                assert_eq!(tab.entries[tab.cursor].name, name);
            }

            // 直接從子目錄開始、首次回上一層：剛離開的資料夾必須可見。
            let mut harness = build_harness(&root, &sub, &right);
            harness.state_mut().set_panel_view_mode(LEFT, mode);
            harness.run();
            harness.state_mut().go_up_panel(LEFT);
            harness.run();
            let tab = harness.state().panels[LEFT].active_tab();
            assert_eq!(tab.entries[tab.cursor].name, "d100");
            assert!(
                harness.query_by_label_contains("d100").is_some(),
                "{mode:?}"
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn going_up_shows_left_folder_at_once_with_scroll_animation() {
        let root = temp_root("nav_anim");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&right).unwrap();
        for i in 0..200 {
            std::fs::create_dir_all(left.join(format!("d{i:03}"))).unwrap();
        }
        let sub = left.join("d110");
        // 子目錄從空的、略長於一頁到很長：捲動範圍都與上一層不同。
        for count in [0, 30, 150] {
            for i in 0..count {
                std::fs::write(sub.join(format!("s{i:03}.txt")), b"x").unwrap();
            }
            for mode in [ViewMode::Full, ViewMode::Thumbnails] {
                let startup = StartupPaths {
                    left: Some(sub.clone()),
                    right: Some(right.clone()),
                };
                let config = root.join("test.ini");
                // 以 60 fps 逐幀執行並開啟捲動動畫，與實際 App 相同（測試預設會關閉動畫）。
                let mut harness = egui_kittest::Harness::builder()
                    .with_size(egui::Vec2::new(1200.0, 760.0))
                    .with_step_dt(1.0 / 60.0)
                    .build_eframe(move |cc| {
                        App::new_with_config(&cc.egui_ctx, startup, Some(config))
                    });
                harness.state_mut().set_panel_view_mode(LEFT, mode);
                harness.run_steps(10);
                harness.ctx.all_styles_mut(|s| {
                    s.scroll_animation = egui::style::ScrollAnimation::default()
                });

                // 第一輪上一層沒有舊位置可還原，之後則還原進入前的位置。
                let mut last = None;
                for round in 0..3 {
                    let case = format!("{mode:?} count={count} round={round}");
                    harness.state_mut().go_up_panel(LEFT);
                    harness.run_steps(2);
                    let offset = |h: &egui_kittest::Harness<'static, App>| {
                        h.state().panels[LEFT].active_tab().scroll_offset_y
                    };
                    let landed = offset(&harness);
                    assert!(landed > 0.0, "{case}");
                    assert_eq!(landed, *last.get_or_insert(landed), "{case}");
                    let row = |h: &egui_kittest::Harness<'static, App>| {
                        h.query_all_by_label("d110")
                            .map(|n| n.rect())
                            .find(|r| r.top() > 160.0 && r.bottom() < 700.0)
                    };
                    assert!(row(&harness).is_some(), "{case}");
                    harness.run_steps(60);
                    assert_eq!(offset(&harness), landed, "{case} 之後不應再捲動");
                    assert!(row(&harness).is_some(), "{case}");
                    harness.state_mut().navigate_panel(LEFT, &sub);
                    harness.run_steps(2);
                    assert_eq!(offset(&harness), 0.0, "{case}");
                }
            }
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn arrow_keys_scroll_only_when_cursor_leaves_view() {
        let root = temp_root("arrow_min_scroll");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        for i in 0..200 {
            std::fs::write(left.join(format!("f{i:03}.txt")), b"x").unwrap();
        }
        let offset = |h: &egui_kittest::Harness<'static, App>| {
            h.state().panels[LEFT].active_tab().scroll_offset_y
        };
        for (mode, start) in [(ViewMode::Full, 1000.0), (ViewMode::Thumbnails, 1050.0)] {
            // 完整模式有副檔名欄，檔名欄只顯示主檔名；縮圖模式顯示完整檔名。
            let label = |name: &str| match mode {
                ViewMode::Full => name.trim_end_matches(".txt").to_string(),
                _ => name.to_string(),
            };
            let mut harness = build_harness(&root, &left, &right);
            harness.state_mut().set_panel_view_mode(LEFT, mode);
            harness.run();
            let tab = harness.state_mut().panels[LEFT].active_tab_mut();
            tab.scroll_offset_y = start;
            tab.restore_scroll_offset();
            harness.run();
            let before = offset(&harness);
            assert!(before > 0.0);

            // 點可視範圍上緣附近的列，再按向下鍵：下一個項目仍可見，不應捲動。
            let visible: Vec<String> = (0..200)
                .map(|i| format!("f{i:03}.txt"))
                .filter(|name| harness.query_by_label(&label(name)).is_some())
                .collect();
            harness
                .get_by_label(&label(&visible[visible.len() / 3]))
                .click();
            harness.run();
            let step = harness.state().panel_grid_cols[LEFT];
            harness.key_press(Key::ArrowDown);
            harness.run();
            let tab = harness.state().panels[LEFT].active_tab();
            let name = tab.entries[tab.cursor].name.clone();
            assert_eq!(name, visible[visible.len() / 3 + step], "{mode:?}");
            assert_eq!(offset(&harness), before, "{mode:?}");

            // 持續往下超出可視範圍才捲動，且每次只捲到游標剛好可見。
            let mut last = before;
            let mut max_step = 0.0_f32;
            for _ in 0..visible.len() {
                harness.key_press(Key::ArrowDown);
                harness.run();
                max_step = max_step.max(offset(&harness) - last);
                last = offset(&harness);
                let tab = harness.state().panels[LEFT].active_tab();
                let name = tab.entries[tab.cursor].name.clone();
                assert!(
                    harness.query_by_label(&label(&name)).is_some(),
                    "{mode:?} {name}"
                );
            }
            assert!(last > before, "{mode:?}");
            assert!(max_step < 220.0, "{mode:?} 一次捲動 {max_step}");

            // Home 往回跳到開頭，清單必須跟著回到頂端。
            harness.key_press(Key::Home);
            harness.run();
            assert_eq!(offset(&harness), 0.0, "{mode:?}");
        }
        let _ = std::fs::remove_dir_all(&root);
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
                .get_by_label(name.trim_end_matches(".txt"))
                .click_modifiers(egui::Modifiers::COMMAND);
            harness.run();
        }
        let tab = harness.state().panels[LEFT].active_tab();
        assert_eq!(selected_names(tab), ["a.txt", "c.txt"]);
        assert_eq!(tab.entries[tab.cursor].name, "c.txt");

        // 再次 Ctrl／Cmd 點擊取消選取。
        harness
            .get_by_label("a")
            .click_modifiers(egui::Modifiers::COMMAND);
        harness.run();
        assert_eq!(
            selected_names(harness.state().panels[LEFT].active_tab()),
            ["c.txt"]
        );

        // 此時游標停在 a.txt，單擊 a.txt 觸發慢點預約後，Ctrl／Cmd 點擊必須立即取消預約。
        harness.get_by_label("a").click();
        harness.step();
        assert!(harness.state().pending_inline_rename.is_some());
        // 延後到期時間：機器忙碌時，不可在下一次點擊前就真的進入改名。
        if let Some(pending) = &mut harness.state_mut().pending_inline_rename {
            pending.trigger_at += std::time::Duration::from_secs(600);
        }
        harness
            .get_by_label("b")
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
    fn f5_single_file_can_be_renamed_while_copying() {
        let root = temp_root("f5rename");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(left.join("docs")).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("a.txt"), b"hello").unwrap();
        std::fs::write(left.join("b.txt"), b"bbb").unwrap();
        std::fs::write(right.join("taken.txt"), b"old").unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        let open = |harness: &mut egui_kittest::Harness<'_, App>, name: &str| {
            let tab = harness.state_mut().panels[LEFT].active_tab_mut();
            let idx = tab.entries.iter().position(|e| e.name == name).unwrap();
            tab.set_cursor(idx);
            harness.key_press(Key::F5);
            harness.step();
            harness.step();
        };
        fn dialog<'a>(harness: &'a mut egui_kittest::Harness<'_, App>) -> &'a mut TransferDialog {
            match harness.state_mut().modal.as_mut() {
                Some(Modal::Transfer(dialog)) => dialog,
                _ => panic!("expected transfer dialog"),
            }
        }
        let press = |harness: &mut egui_kittest::Harness<'_, App>, label: &str| {
            harness.step();
            harness
                .get_by_role_and_label(egui::Role::Button, label)
                .click();
            harness.step();
            harness.step();
        };

        // 預設目標含檔名；改檔名後以新名稱複製，來源保留。
        open(&mut harness, "a.txt");
        assert_eq!(
            dialog(&mut harness).dest_dir,
            display_path(&right.join("a.txt"))
        );
        dialog(&mut harness).dest_dir = display_path(&right.join("new.txt"));
        press(&mut harness, "Copy");
        wait_for_job(&mut harness);
        harness.step();
        assert_eq!(std::fs::read(right.join("new.txt")).unwrap(), b"hello");
        assert!(!right.join("a.txt").exists());
        assert!(left.join("a.txt").exists());

        // 新名稱已存在：先列出衝突，確認後才覆寫。
        open(&mut harness, "a.txt");
        dialog(&mut harness).dest_dir = display_path(&right.join("taken.txt"));
        press(&mut harness, "Copy");
        assert_eq!(
            dialog(&mut harness).conflicts,
            Some(vec![right.join("taken.txt")])
        );
        assert_eq!(std::fs::read(right.join("taken.txt")).unwrap(), b"old");
        press(&mut harness, "Overwrite all");
        wait_for_job(&mut harness);
        harness.step();
        assert_eq!(std::fs::read(right.join("taken.txt")).unwrap(), b"hello");

        // 結尾是分隔符的不存在路徑是資料夾，不可當成新檔名。
        open(&mut harness, "a.txt");
        dialog(&mut harness).dest_dir = format!(
            "{}{}",
            display_path(&right.join("missing")),
            std::path::MAIN_SEPARATOR
        );
        press(&mut harness, "Copy");
        assert!(dialog(&mut harness).error.is_some());
        assert!(!right.join("missing").exists());

        // 只填既有資料夾時沿用原檔名。
        dialog(&mut harness).dest_dir = display_path(&right);
        press(&mut harness, "Copy");
        wait_for_job(&mut harness);
        harness.step();
        assert_eq!(std::fs::read(right.join("a.txt")).unwrap(), b"hello");

        // 資料夾與多選維持只填目標資料夾。
        open(&mut harness, "docs");
        assert!(!dialog(&mut harness).target_with_name);
        assert_eq!(dialog(&mut harness).dest_dir, display_path(&right));
        press(&mut harness, "Cancel");
        harness.state_mut().panels[LEFT]
            .active_tab_mut()
            .select_by_mask("*.txt", true);
        open(&mut harness, "a.txt");
        assert_eq!(dialog(&mut harness).sources.len(), 2);
        assert_eq!(dialog(&mut harness).dest_dir, display_path(&right));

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

    /// 在左面板選取檔案並執行「剪下」。
    fn cut_left_file(harness: &mut egui_kittest::Harness<'static, App>, name: &str) {
        let app = harness.state_mut();
        app.active = LEFT;
        app.panels[LEFT]
            .active_tab_mut()
            .select_files_by_names(&[name.to_string()]);
        harness.key_press_modifiers(egui::Modifiers::CTRL, Key::X);
        harness.step();
        harness.step();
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

        clipboard_clear().unwrap();
        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        cut_left_file(&mut harness, "move_me.txt");
        assert_eq!(
            clipboard_read_paths().unwrap(),
            (vec![src.clone()], Some(true))
        );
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
        assert!(clipboard_read_paths().unwrap().0.is_empty());
        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn paste_prefers_newer_system_clipboard_over_earlier_cut() {
        let root = temp_root("paste_newer");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("cut_me.txt"), b"cut").unwrap();
        let other = root.join("other.txt");
        std::fs::write(&other, b"other").unwrap();

        clipboard_clear().unwrap();
        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        cut_left_file(&mut harness, "cut_me.txt");
        // 剪下之後，使用者又在別的程式複製了另一個檔案。
        clipboard_write_paths(std::slice::from_ref(&other), false).unwrap();
        harness.state_mut().active = RIGHT;
        harness.key_press_modifiers(egui::Modifiers::CTRL, Key::V);
        harness.step();
        harness.step();
        match &harness.state().modal {
            Some(Modal::Transfer(dialog)) => {
                assert_eq!(dialog.kind, TransferKind::Copy);
                assert_eq!(dialog.sources, vec![other]);
                assert!(!dialog.cut_after_success);
            }
            _ => panic!("expected copy transfer dialog"),
        }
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
        // 兩個面板的狀態列都顯示剩餘空間。
        assert_eq!(harness.query_all_by_label_contains(" free").count(), 2);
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
        // 壓縮檔內沒有剩餘空間資訊，只剩右面板顯示。
        assert_eq!(harness.query_all_by_label_contains(" free").count(), 1);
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
    fn office_documents_open_with_the_default_app() {
        let root = temp_root("open_docs");
        for (name, bytes) in crate::docview::tests::samples() {
            std::fs::write(root.join(name), bytes).unwrap();
        }
        std::fs::copy(root.join("a.docx"), root.join("a.zip")).unwrap();
        assert!(!opens_as_archive(&root.join("a.docx"), false));
        assert!(!opens_as_archive(&root.join("a.xlsx"), false));
        assert!(opens_as_archive(&root.join("a.docx"), true));
        assert!(!opens_as_archive(&root.join("a.pdf"), true));
        assert!(opens_as_archive(&root.join("a.zip"), false));
        for name in ["old.doc", "old.PPT"] {
            // 真正的舊版格式（OLE 檔頭）與改名的 docx 都交給預設程式。
            std::fs::write(root.join(name), b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1").unwrap();
            assert!(!opens_as_archive(&root.join(name), false));
            std::fs::copy(root.join("a.docx"), root.join(name)).unwrap();
            assert!(!opens_as_archive(&root.join(name), false));
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn quick_view_unlocks_an_encrypted_document() {
        let root = temp_root("quickview_password");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        let [_, (name, plain), _] = crate::docview::tests::samples();
        let bytes = msoffice_crypto::encrypt_ooxml(&plain, "ui-pass").unwrap();
        std::fs::write(left.join(name), bytes).unwrap();
        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        let tab = harness.state_mut().panels[LEFT].active_tab_mut();
        let idx = tab.entries.iter().position(|e| e.name == name).unwrap();
        tab.set_cursor(idx);
        harness.key_press_modifiers(egui::Modifiers::CTRL, Key::Y);
        let wait_for = |harness: &mut egui_kittest::Harness<'static, App>, label: &str| {
            let found = (0..500).any(|_| {
                harness.step();
                thread::sleep(Duration::from_millis(10));
                harness.query_by_label(label).is_some()
            });
            assert!(found, "{label}");
        };
        wait_for(&mut harness, "This document is password protected.");
        harness
            .get_by_role_and_label(egui::Role::PasswordInput, "Password:")
            .click();
        harness.step();
        harness.step();
        assert!(harness.ctx.egui_wants_keyboard_input());
        harness.event(egui::Event::Text("ui-pass".to_string()));
        harness.step();
        // 輸入密碼時，打字不可觸發面板的快速搜尋。
        assert!(harness.state().quick_search.is_empty());
        harness.get_by_label("Unlock").click();
        wait_for(&mut harness, "Bolt");
        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn quick_view_renders_documents() {
        let root = temp_root("quickview_docs");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        for (name, bytes) in crate::docview::tests::samples() {
            std::fs::write(left.join(name), bytes).unwrap();
        }
        let mut harness = build_harness(&root, &left, &right);
        // 測試字型沒有中文字；文件內容本來就可能含有字型缺少的字元。
        harness
            .ctx
            .set_missing_glyph_policy(egui::MissingGlyphPolicy::Tofu);
        harness.step();
        harness.key_press_modifiers(egui::Modifiers::CTRL, Key::Y);
        harness.step();
        // 每種格式各檢查一個只會出現在文件內容中的標籤。
        for (name, label) in [
            ("a.docx", "Bold plain+new"),
            ("a.xlsx", "Bolt"),
            ("a.pdf", "Page 1 / 1"),
        ] {
            let tab = harness.state_mut().panels[LEFT].active_tab_mut();
            let idx = tab.entries.iter().position(|e| e.name == name).unwrap();
            tab.set_cursor(idx);
            let found = (0..500).any(|_| {
                harness.step();
                thread::sleep(Duration::from_millis(10));
                harness.query_by_label(label).is_some()
            });
            assert!(found, "{name}: {label}");
        }
        drop(harness);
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
        harness.key_press_modifiers(egui::Modifiers::CTRL, Key::Y);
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
        // Ctrl+Y toggles Quick View off.
        harness.key_press_modifiers(egui::Modifiers::CTRL, Key::Y);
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
        assert_eq!(
            harness.state().lister_windows[0].lock().mode,
            ListerMode::Text
        );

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
        assert_eq!(
            harness.state().lister_windows[0].lock().mode,
            ListerMode::Hex
        );
        match &harness.state().lister_windows[0].lock().doc {
            ListerDoc::Loaded(loaded) => assert!(loaded.hex.is_some()),
            _ => panic!("expected loaded doc"),
        }

        harness
            .get_by_role_and_label(egui::Role::Button, "Text")
            .click();
        harness.step();
        harness.step();
        assert_eq!(
            harness.state().lister_windows[0].lock().mode,
            ListerMode::Text
        );

        // 展開搜尋列並測試大小寫不敏感與區分大小寫搜尋＋循環跳轉。
        harness
            .get_by_role_and_label(egui::Role::Button, "Find")
            .click();
        harness.step();
        {
            let mut win = harness.state().lister_windows[0].lock();
            win.find_query = "hello".to_string();
            win.step_search(true);
        }
        harness.step();
        assert_eq!(
            harness.state().lister_windows[0].lock().find_matches,
            vec![1, 2]
        );
        assert_eq!(
            harness.state().lister_windows[0].lock().find_current,
            Some(1)
        );

        // 搜尋欄按 Enter 往前跳、Shift+Enter 往回跳，且皆保留焦點可連續操作。
        harness.key_press(Key::Enter);
        harness.step();
        assert_eq!(
            harness.state().lister_windows[0].lock().find_current,
            Some(0)
        );
        harness.key_press(Key::Enter);
        harness.step();
        assert_eq!(
            harness.state().lister_windows[0].lock().find_current,
            Some(1)
        );
        harness.key_press_modifiers(egui::Modifiers::SHIFT, Key::Enter);
        harness.step();
        assert_eq!(
            harness.state().lister_windows[0].lock().find_current,
            Some(0)
        );

        // 點擊 Aa 切換為區分大小寫，只剩第 2 行（"third hello"）符合。
        harness
            .get_by_role_and_label(egui::Role::Button, "Aa")
            .click();
        harness.step();
        assert_eq!(
            harness.state().lister_windows[0].lock().find_matches,
            vec![2]
        );
        assert_eq!(
            harness.state().lister_windows[0].lock().find_current,
            Some(0)
        );

        // 檔案被外部修改後點 Reload，應讀到新內容並同步更新搜尋結果。
        std::fs::write(&alpha_path, "updated hello\nsecond hello\n").unwrap();
        harness
            .get_by_role_and_label(egui::Role::Button, "Reload")
            .click();
        harness.step();
        harness.step();
        assert_eq!(
            harness.state().lister_windows[0].lock().find_matches,
            vec![0, 1]
        );

        // 關閉搜尋列後重新載入檔案，再點 Find 按鈕開啟時必須立即同步搜尋結果。
        harness
            .get_by_role_and_label(egui::Role::Button, "Find")
            .click();
        harness.step();
        assert!(!harness.state().lister_windows[0].lock().find_open);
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
        assert!(harness.state().lister_windows[0].lock().find_open);
        assert_eq!(
            harness.state().lister_windows[0].lock().find_matches,
            vec![1, 2]
        );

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
        assert_eq!(
            harness.state().lister_windows[1].lock().mode,
            ListerMode::Hex
        );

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
        harness.key_press_modifiers(egui::Modifiers::CTRL, Key::Y);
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
        assert!(harness.state().lister_windows[0].lock().follow_cursor);
        assert_eq!(
            harness.state().lister_windows[0].lock().mode,
            ListerMode::Text
        );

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
        assert_eq!(
            harness.state().lister_windows[0].lock().mode,
            ListerMode::Preview
        );
        match &harness.state().lister_windows[0].lock().doc {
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
        assert_eq!(
            harness.state().lister_windows[0].lock().mode,
            ListerMode::Preview
        );
        match &harness.state().lister_windows[0].lock().doc {
            ListerDoc::Loaded(loaded) => assert!(loaded.markdown.is_some()),
            _ => panic!("expected markdown doc"),
        }

        // 關閉 Follow cursor 鎖定目前檔案後，再移動主視窗游標不應改變視窗內容。
        harness
            .get_by_role_and_label(egui::Role::Button, "Follow cursor")
            .click();
        harness.step();
        assert!(!harness.state().lister_windows[0].lock().follow_cursor);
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
                .lock()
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
    fn quick_view_window_setting_makes_ctrl_y_toggle_separate_window() {
        let root = temp_root("quick_view_window_setting");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.state_mut().prefs.quick_view_window = true;
        harness.step();

        harness.key_press_modifiers(egui::Modifiers::CTRL, Key::Y);
        harness.step();
        assert!(harness.state().quick_view.is_none());
        assert_eq!(harness.state().lister_windows.len(), 1);
        assert!(harness.state().lister_windows[0].lock().follow_cursor);

        harness.key_press_modifiers(egui::Modifiers::CTRL, Key::Y);
        harness.step();
        assert!(harness.state().quick_view.is_none());
        assert!(harness.state().lister_windows.is_empty());

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn quick_view_window_shortcut_opens_once_and_ctrl_y_closes_it() {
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
            harness.key_press_modifiers(ctrl_shift, Key::Y);
            harness.step();
            harness.step();
            assert!(harness.state().quick_view.is_none());
            assert_eq!(harness.state().lister_windows.len(), 1);
            assert!(harness.state().lister_windows[0].lock().follow_cursor);
        }

        // 鎖定檔案的 F3 視窗不受 Ctrl+Y 影響。
        harness.state_mut().open_lister_file(left.join("note.txt"));
        harness.key_press_modifiers(egui::Modifiers::CTRL, Key::Y);
        harness.step();
        assert!(harness.state().quick_view.is_none());
        assert_eq!(harness.state().lister_windows.len(), 1);
        assert!(!harness.state().lister_windows[0].lock().follow_cursor);

        // 獨立視窗關閉後，Ctrl+Y 恢復為開啟內嵌 Quick View。
        harness.key_press_modifiers(egui::Modifiers::CTRL, Key::Y);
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
        assert!(
            harness.state().lister_windows[0]
                .lock()
                .title
                .contains("[zip]")
        );
        match &harness.state().lister_windows[0].lock().doc {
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
        assert_eq!(
            harness.state().lister_windows[1].lock().mode,
            ListerMode::Preview
        );
        match &harness.state().lister_windows[1].lock().doc {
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
    fn finder_groups_duplicates_and_feeds_them_to_panel() {
        let root = temp_root("duplicates_ui");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(left.join("sub")).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        for (name, data) in [
            ("a.txt", "small"),
            ("b.txt", "larger content"),
            ("c.txt", "unique"),
            ("sub/a2.txt", "small"),
            ("sub/b2.txt", "larger content"),
        ] {
            std::fs::write(left.join(name), data).unwrap();
        }
        let mut harness = build_harness(&root, &left, &right);
        harness.run_steps(2);
        harness.state_mut().start_finder();
        harness.run_steps(3);
        harness
            .get_by_label("Find duplicate files (same content)")
            .click();
        harness.run_steps(2);
        harness
            .get_by_role_and_label(egui::Role::Button, "Search")
            .click();
        for _ in 0..200 {
            harness.step();
            if let Some(Modal::Finder(FinderDialog { finished: true, .. })) = harness.state().modal
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        harness.run_steps(2);
        harness.get_by_label_contains("Found 2 duplicate group(s), 4 file(s)");
        assert_eq!(harness.query_all_by_label_contains("#1  ").count(), 2);
        harness
            .get_by_role_and_label(egui::Role::Button, "Feed to listbox")
            .click();
        harness.run_steps(3);
        let names: Vec<String> = harness.state().panels[LEFT]
            .active_tab()
            .entries
            .iter()
            .filter(|e| e.is_selectable())
            .map(|e| e.name.replace('\\', "/"))
            .collect();
        assert_eq!(names.len(), 4);
        // 同一組相鄰：內容較大的一組在前。
        assert!(names[..2].iter().all(|n| n.contains('b')), "{names:?}");

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn regex_options_work_in_finder_and_multi_rename() {
        let root = temp_root("regex_ui");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        for name in ["log1.txt", "log22.txt", "notes.txt"] {
            std::fs::write(left.join(name), b"x").unwrap();
        }
        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        harness.state_mut().start_finder();
        harness.run_steps(3);
        let finder = |app: &mut App, f: &mut dyn FnMut(&mut FinderDialog)| {
            let Some(Modal::Finder(dialog)) = app.modal.as_mut() else {
                panic!("expected finder dialog");
            };
            f(dialog);
        };
        finder(harness.state_mut(), &mut |d| d.mask = r"log(\d".to_string());
        harness.get_all_by_label("Regex").next().unwrap().click();
        harness.run_steps(3);
        // 語法錯誤立即顯示，且不會開始搜尋。
        harness.get_by_label_contains("Invalid regular expression");
        harness
            .get_by_role_and_label(egui::Role::Button, "Search")
            .click();
        harness.run_steps(3);
        finder(harness.state_mut(), &mut |d| {
            assert!(d.mask_regex && !d.contains_regex);
            assert!(d.running.is_none() && !d.finished && d.error.is_some());
            d.mask = r"log(\d)\.txt".to_string();
        });
        harness.run_steps(2);
        harness
            .get_by_role_and_label(egui::Role::Button, "Search")
            .click();
        let mut found = Vec::new();
        for _ in 0..200 {
            harness.step();
            let mut done = false;
            finder(harness.state_mut(), &mut |d| {
                done = d.finished;
                found = d.results.iter().map(|m| m.name.clone()).collect();
            });
            if done {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(found, ["log1.txt"]);

        harness.state_mut().modal = None;
        let tab = harness.state_mut().panels[LEFT].active_tab_mut();
        let index = tab.entries.iter().position(|e| e.name == "log22.txt");
        tab.set_cursor(index.unwrap());
        harness.state_mut().start_multi_rename();
        harness.run_steps(2);
        let Some(Modal::MultiRename(dialog)) = harness.state_mut().modal.as_mut() else {
            panic!("expected multi rename dialog");
        };
        dialog.rules.search = r"log(\d+)".to_string();
        dialog.rules.replace = "$1-log".to_string();
        harness.run_steps(2);
        harness
            .get_by_label("Regular expression ($1 = first group)")
            .click();
        harness.run_steps(3);
        let Some(Modal::MultiRename(dialog)) = &harness.state().modal else {
            panic!("expected multi rename dialog");
        };
        assert_eq!(dialog.preview.as_ref().unwrap()[0].new_name, "22-log.txt");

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
    fn compare_by_content_extracts_archive_entry_to_temp_file() {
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
        writer.write_all(b"alpha\n").unwrap();
        writer.finish().unwrap();
        std::fs::write(right.join("a.txt"), b"beta\n").unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        harness.state_mut().open_archive_panel(LEFT, &zip_path, "");
        harness.step();
        let tab = harness.state_mut().panels[LEFT].active_tab_mut();
        let idx = tab.entries.iter().position(|e| e.name == "a.txt").unwrap();
        tab.set_cursor(idx);
        harness.state_mut().active = LEFT;
        let (temp, other) = harness.state_mut().pick_compare_files().unwrap();
        assert_eq!(std::fs::read(&temp).unwrap(), b"alpha\n");
        assert_eq!(other, right.join("a.txt"));
        drop(harness);
        assert!(!temp.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn external_compare_tool_is_set_in_settings() {
        use egui_kittest::kittest::NodeT;

        let root = temp_root("compare_settings");
        let left = root.join("left");
        std::fs::create_dir_all(&left).unwrap();
        let mut harness = build_harness(&root, &left, &left);
        harness.step();
        harness.state_mut().start_settings();
        if let Some(Modal::Settings(dialog)) = harness.state_mut().modal.as_mut() {
            dialog.tab = SettingsTab::Tools;
        }
        harness.run_steps(3);
        let field = |h: &egui_kittest::Harness<'static, App>| {
            h.query_all_by_role(egui::Role::TextInput)
                .filter(|n| {
                    n.accesskit_node().placeholder() == Some("%1 = left file, %2 = right file")
                })
                .map(|n| n.accesskit_node().is_disabled())
                .next()
        };
        assert_eq!(field(&harness), Some(true));
        harness
            .get_by_label("Compare files with the built-in compare tool")
            .click();
        harness.run_steps(3);
        assert_eq!(field(&harness), Some(false));
        if let Some(Modal::Settings(dialog)) = harness.state_mut().modal.as_mut() {
            dialog.settings.prefs.external_compare = "meld".to_string();
        }
        harness
            .get_by_role_and_label(egui::Role::Button, "OK")
            .click();
        harness.run_steps(3);
        let ini = std::fs::read_to_string(root.join("test.ini")).unwrap();
        assert!(ini.contains("builtin_compare=0"), "{ini}");
        assert!(ini.contains("external_compare=meld"), "{ini}");
        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn external_compare_without_a_command_reports_an_error() {
        let root = temp_root("compare_external");
        let left = root.join("left");
        let right = root.join("right");
        for dir in [&left, &right] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join("a.txt"), b"x").unwrap();
        }
        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        let tab = harness.state_mut().panels[LEFT].active_tab_mut();
        let idx = tab.entries.iter().position(|e| e.name == "a.txt").unwrap();
        tab.set_cursor(idx);
        harness.state_mut().prefs.builtin_compare = false;
        harness.step();
        let compare_hint = harness.state().keymap.hint(Command::Compare);
        harness
            .get_by_role_and_label(egui::Role::Button, &compare_hint)
            .click();
        harness.step();
        harness.step();
        let status = &harness.state().status;
        assert!(status.contains("Set the compare command"), "{status}");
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
        // 同側多選：前兩個選取檔互相比較（都在左面板）。
        let pair = harness.state_mut().pick_compare_files();
        assert_eq!(pair, Some((left.join("a.txt"), left.join("b.txt"))));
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
        // 目標視窗多選時取第一個選取檔（first.txt），不是同名檔 only.txt。
        let pair = harness.state_mut().pick_compare_files();
        assert_eq!(pair, Some((left.join("only.txt"), right.join("first.txt"))));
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
    fn drive_bar_follows_mounted_volumes() {
        let root = temp_root("drivebar");
        let mut harness = build_harness(&root, &root, &root);
        harness.state_mut().prefs.show_drive_bar = true;
        harness.step();
        let (tx, rx) = std::sync::mpsc::channel();
        harness.state_mut().drive_watcher = Some(rx);
        let volume = |root: &str| DriveInfo {
            root: root.to_string(),
            kind: "Volume",
            free_bytes: None,
            total_bytes: None,
        };
        tx.send(vec![volume("/"), volume("/Volumes/RSCUSB/")])
            .unwrap();
        harness.step();
        assert_eq!(harness.query_all_by_label("RSCUSB").count(), 2);
        // 按住滑鼠時不更新，放開後才更新。
        tx.send(vec![volume("/")]).unwrap();
        let pos = egui::pos2(1.0, 1.0);
        harness.drag_at(pos);
        harness.step();
        assert_eq!(harness.query_all_by_label("RSCUSB").count(), 2);
        harness.drop_at(pos);
        harness.step();
        harness.step();
        assert_eq!(harness.query_all_by_label("RSCUSB").count(), 0);
        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn drive_button_follows_other_panel_then_stays_then_opens_root() {
        let root = temp_root("driveswitch");
        let drive = root.join("drive");
        let left = drive.join("left");
        let right = drive.join("right");
        // 名稱以磁碟根目錄開頭但不在其下，不可誤判。
        let outside = root.join("drive2");
        for dir in [&left, &right, &outside] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let fake_root = format!("{}\\", drive.display());
        // 真正的磁碟根目錄，例如 `C:\`。
        let real_root = root.ancestors().last().unwrap().display().to_string();
        // (磁碟, 左側起點, 右側起點, 按下左側按鈕後的位置)
        for (drive_root, from, other, expected) in [
            (&real_root, &outside, &right, &right),
            (&fake_root, &outside, &right, &right),
            (&fake_root, &left, &right, &right),
            (&fake_root, &left, &outside, &left),
            (&fake_root, &outside, &outside, &drive),
        ] {
            let mut harness = build_harness(&root, from, other);
            harness.state_mut().prefs.show_drive_bar = true;
            harness.step();
            let (tx, rx) = mpsc::channel();
            harness.state_mut().drive_watcher = Some(rx);
            tx.send(vec![DriveInfo {
                root: drive_root.clone(),
                kind: "Fixed",
                free_bytes: None,
                total_bytes: None,
            }])
            .unwrap();
            harness.step();
            harness.state_mut().active = RIGHT;
            // 麵包屑也有同名區段；磁碟按鈕在它上方，取最上排最左邊的。
            harness
                .query_all_by_label(
                    drive_root
                        .trim_end_matches('\\')
                        .rsplit('\\')
                        .next()
                        .unwrap(),
                )
                .min_by(|a, b| {
                    let (a, b) = (a.rect().min, b.rect().min);
                    a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x))
                })
                .unwrap()
                .click();
            for i in 0..200 {
                harness.step();
                // 至少等一段時間，否則「留在原處」的案例看不出背景切換。
                if i >= 40 && harness.state().panels[LEFT].active_tab().path == *expected {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            let app = harness.state();
            assert_eq!(app.panels[LEFT].active_tab().path, *expected);
            assert_eq!(app.panels[RIGHT].active_tab().path, *other);
            assert_eq!(app.active, LEFT);
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 模擬 DFS：磁碟機的子資料夾實際位於別處，仍要認得它屬於該磁碟機。
    #[cfg(windows)]
    #[test]
    fn switching_to_mapped_drive_follows_folder_that_resolves_elsewhere() {
        let root = temp_root("mappeddrive");
        let share = root.join("share");
        let elsewhere = root.join("elsewhere");
        let sub = elsewhere.join("sub");
        std::fs::create_dir_all(&share).unwrap();
        std::fs::create_dir_all(&sub).unwrap();
        platform::create_test_dir_junction(&elsewhere, &share.join("link"));
        let drive = platform::TestSubstDrive::new(&share);
        let on_drive = drive.root().join("link").join("sub");

        // (左側起點, 右側起點, 切換後的位置)
        let drive_root = drive.root().to_path_buf();
        for (from, other, expected) in [
            (&root, &on_drive, &on_drive),
            (&on_drive, &root, &on_drive),
            // 停在 subst 對應的實際資料夾，不算在該磁碟機上。
            (&root, &share, &drive_root),
        ] {
            let mut harness = build_harness(&root, from, other);
            harness.step();
            assert_eq!(harness.state().panels[LEFT].active_tab().path, *from);
            harness.state_mut().switch_drive(LEFT, drive.root());
            for i in 0..200 {
                harness.step();
                if i >= 40 && harness.state().panels[LEFT].active_tab().path == *expected {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(harness.state().panels[LEFT].active_tab().path, *expected);
        }
        drop(drive);
        let _ = std::fs::remove_dir(share.join("link"));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 不先等待，一律走背景讀取。
    #[test]
    fn folders_load_in_background_and_keep_list_until_ready() {
        let root = temp_root("bglist");
        let left = root.join("left");
        let sub = left.join("sub");
        let right = root.join("right");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        for name in ["a.txt", "b.txt"] {
            std::fs::write(left.join(name), b"x").unwrap();
        }
        std::fs::write(sub.join("inner.txt"), b"x").unwrap();
        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        harness.state_mut().listing_grace = Duration::ZERO;
        let settle = |harness: &mut egui_kittest::Harness<'static, App>| {
            for _ in 0..500 {
                harness.step();
                if !harness.state().panels[LEFT].active_tab().is_loading() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("listing timed out");
        };
        let cursor = |app: &App| {
            let tab = app.panels[LEFT].active_tab();
            tab.cursor_entry().unwrap().name.clone()
        };

        // 讀完前維持原清單；讀完後才切換並更新狀態列。
        let app = harness.state_mut();
        app.navigate_panel(LEFT, &sub);
        assert_eq!(app.panels[LEFT].active_tab().path, left);
        assert!(app.status.starts_with("Loading folder"));
        settle(&mut harness);
        let app = harness.state();
        assert_eq!(app.panels[LEFT].active_tab().path, sub);
        assert!(app.status.starts_with("Folder"));

        // 上一層：游標在剛離開的資料夾；上一頁、下一頁的歷史位置正確。
        harness.state_mut().go_up_panel(LEFT);
        settle(&mut harness);
        assert_eq!(cursor(harness.state()), "sub");
        harness.state_mut().go_back_panel(LEFT);
        settle(&mut harness);
        let tab = harness.state().panels[LEFT].active_tab();
        assert_eq!((&tab.path, tab.hist_index), (&sub, 1));
        harness.state_mut().go_forward_panel(LEFT);
        settle(&mut harness);
        let tab = harness.state().panels[LEFT].active_tab();
        assert_eq!((&tab.path, tab.hist_index), (&left, 2));

        // 重新整理途中移動游標、選取、改排序並新增檔案，都要反映在結果中。
        let app = harness.state_mut();
        app.refresh_panel(LEFT);
        std::fs::write(left.join("c.txt"), b"xx").unwrap();
        app.refresh_panel(LEFT);
        let tab = app.panels[LEFT].active_tab_mut();
        tab.focus_name("c.txt");
        tab.selected.insert(left.join("a.txt"));
        tab.sort_by(SortColumn::Size, true, true);
        settle(&mut harness);
        assert_eq!(cursor(harness.state()), "c.txt");
        let tab = harness.state().panels[LEFT].active_tab();
        assert_eq!(tab.selected, HashSet::from([left.join("a.txt")]));
        assert_eq!(tab.entries[2].name, "c.txt");

        // 切換資料夾途中按鍵：先等切換完成，按鍵才作用在新清單上。
        harness.state_mut().navigate_panel(LEFT, &sub);
        harness.key_press(Key::ArrowDown);
        harness.step();
        let app = harness.state();
        assert_eq!(app.panels[LEFT].active_tab().path, sub);
        assert_eq!(cursor(app), "inner.txt");

        // 重新整理時資料夾已被刪除：移到仍存在的上層。
        std::fs::remove_dir_all(&sub).unwrap();
        harness.state_mut().refresh_panel(LEFT);
        settle(&mut harness);
        assert_eq!(harness.state().panels[LEFT].active_tab().path, left);

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn external_changes_refresh_panel_and_keep_user_state() {
        let root = temp_root("autorefresh");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(left.join("gone")).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        for name in ["a.txt", "b.txt", "c.txt"] {
            std::fs::write(left.join(name), b"x").unwrap();
        }
        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        let ctx = harness.ctx.clone();
        harness.state_mut().start_dir_watcher(&ctx);
        let wait = |harness: &mut egui_kittest::Harness<'static, App>,
                    what: &str,
                    done: &dyn Fn(&App) -> bool| {
            for _ in 0..500 {
                harness.step();
                if done(harness.state()) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            panic!("timed out: {what}");
        };
        let has = |app: &App, panel: usize, name: &str| {
            app.panels[panel]
                .active_tab()
                .entries
                .iter()
                .any(|e| e.name == name)
        };
        wait(&mut harness, "first scan", &|app| {
            [LEFT, RIGHT]
                .iter()
                .all(|&p| app.panels[p].active_tab().disk_state.is_some())
        });
        {
            let app = harness.state_mut();
            app.set_status("keep me");
            let tab = app.panels[LEFT].active_tab_mut();
            let index = tab.entries.iter().position(|e| e.name == "c.txt").unwrap();
            tab.set_cursor(index);
            tab.selected.insert(left.join("b.txt"));
            tab.selected.insert(left.join("c.txt"));
            tab.path_input = "/half/typed".to_string();
        }
        // 對話框開啟時不更新，關閉後補上。
        harness.state_mut().modal = Some(Modal::Message(MessageDialog {
            title: "T".to_string(),
            text: "x".to_string(),
        }));
        std::fs::rename(left.join("b.txt"), right.join("b.txt")).unwrap();
        wait(&mut harness, "change detected", &|app| {
            app.dir_watcher.as_ref().unwrap().latest(LEFT)
                != app.panels[LEFT].active_tab().disk_state
        });
        harness.step();
        assert!(has(harness.state(), LEFT, "b.txt"));
        harness.state_mut().modal = None;
        wait(&mut harness, "both panels updated", &|app| {
            !has(app, LEFT, "b.txt") && has(app, RIGHT, "b.txt")
        });
        let app = harness.state();
        let tab = app.panels[LEFT].active_tab();
        assert_eq!(tab.cursor_entry().unwrap().name, "c.txt");
        assert_eq!(tab.selected, HashSet::from([left.join("c.txt")]));
        assert_eq!(tab.path_input, "/half/typed");
        assert_eq!(app.status, "keep me");

        // 資料夾被刪除時移到仍存在的上層。
        harness.state_mut().navigate_panel(LEFT, &left.join("gone"));
        wait(&mut harness, "new folder scanned", &|app| {
            let tab = app.panels[LEFT].active_tab();
            tab.disk_state.as_ref().is_some_and(|s| s.path == tab.path)
        });
        std::fs::remove_dir(left.join("gone")).unwrap();
        wait(&mut harness, "moved to parent", &|app| {
            app.panels[LEFT].active_tab().path == left
        });
        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn list_differences_filters_points_panels_and_includes_subfolders() {
        let root = temp_root("listdiff");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(left.join("sub")).unwrap();
        std::fs::create_dir_all(right.join("sub")).unwrap();
        std::fs::write(left.join("sub/deep.txt"), b"deep").unwrap();
        std::fs::write(left.join("size.txt"), b"left").unwrap();
        std::fs::write(right.join("size.txt"), b"right side").unwrap();
        std::fs::write(right.join("extra.txt"), b"r").unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        harness.key_press_modifiers(egui::Modifiers::ALT | egui::Modifiers::SHIFT, Key::C);
        // 真實視窗會接著送出文字事件；不可觸發快速搜尋而蓋掉狀態列。
        harness.event(egui::Event::Text("C".to_string()));
        for _ in 0..3 {
            harness.step();
        }
        let cursor = |harness: &egui_kittest::Harness<'static, App>, panel: usize| {
            harness.state().panels[panel]
                .active_tab()
                .cursor_entry()
                .map(|e| e.name.clone())
                .unwrap()
        };
        // 與 Shift+F2 一樣標記項目。
        assert!(
            harness
                .state()
                .status
                .starts_with("Compare lists: marked 1 left, 2 right")
        );
        // 點一列：兩側游標都移過去，對話框仍開著。
        harness.get_by_label("size.txt  [Size differs]").click();
        harness.step();
        harness.step();
        assert_eq!(cursor(&harness, LEFT), "size.txt");
        assert_eq!(cursor(&harness, RIGHT), "size.txt");
        assert!(matches!(harness.state().modal, Some(Modal::Differences(_))));
        // 往上鍵選到前一列；只存在右側，所以左側游標不動。
        harness.key_press(Key::ArrowUp);
        harness.step();
        harness.step();
        assert_eq!(cursor(&harness, LEFT), "size.txt");
        assert_eq!(cursor(&harness, RIGHT), "extra.txt");
        // 依原因篩選。
        harness.get_by_label("Right only (1)").click();
        harness.step();
        harness.step();
        assert!(harness.query_by_label("size.txt  [Size differs]").is_none());
        assert!(harness.query_by_label("extra.txt  [Right only]").is_some());
        // 含子資料夾：背景掃描後重新開啟清單。
        harness.get_by_label("Include subfolders").click();
        harness.step();
        harness.step();
        wait_for_job(&mut harness);
        for _ in 0..3 {
            harness.step();
        }
        harness.get_by_label("sub/  [Folder differs]").click();
        harness.step();
        harness.step();
        assert_eq!(cursor(&harness, LEFT), "sub");
        assert_eq!(cursor(&harness, RIGHT), "sub");
        harness.key_press(Key::Escape);
        harness.step();
        assert!(harness.state().modal.is_none());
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

    /// 選單停用的指令；同時確認停用的指令執行後確實不會開始任何動作。
    fn disabled_commands(app: &mut App, ctx: &egui::Context) -> HashSet<Command> {
        let state = CommandState::new(app);
        let disabled: HashSet<Command> = Command::ALL
            .into_iter()
            .filter(|cmd| state.disabled_reason(*cmd).is_some())
            .collect();
        for cmd in &disabled {
            // 會啟動外部程式的指令不在測試中執行。
            if matches!(
                cmd,
                Command::OpenWithDefaultApp
                    | Command::RevealInFileManager
                    | Command::OpenTerminal
                    | Command::Edit
                    | Command::Compare
            ) {
                continue;
            }
            app.modal = None;
            app.run_command(ctx, *cmd);
            assert!(
                matches!(app.modal, None | Some(Modal::Message(_))),
                "{cmd:?} 已停用卻開啟了對話框"
            );
            assert!(app.job.is_none(), "{cmd:?} 已停用卻開始了工作");
            assert!(app.lister_windows.is_empty(), "{cmd:?} 已停用卻開啟了檢視");
        }
        app.modal = None;
        disabled
    }

    #[test]
    fn menu_commands_are_enabled_only_with_a_usable_target() {
        use std::io::Write as _;

        let root = temp_root("menu_enabled");
        let (left, right) = (root.join("left"), root.join("right"));
        std::fs::create_dir_all(left.join("dir")).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        for name in ["a.txt", "b.txt"] {
            std::fs::write(left.join(name), name).unwrap();
        }
        let mut zip = zip::ZipWriter::new(std::fs::File::create(left.join("c.zip")).unwrap());
        zip.start_file("inner.txt", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"inner").unwrap();
        zip.finish().unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        let ctx = harness.ctx.clone();
        let app = harness.state_mut();
        app.active = LEFT;
        // (勾選的項目, 游標, 可用的指令, 停用的指令)
        let needs_target = [
            Command::Copy,
            Command::Move,
            Command::Pack,
            Command::Delete,
            Command::DeletePermanently,
            Command::Properties,
            Command::ChangeAttributes,
            Command::CopyFiles,
            Command::CutFiles,
            Command::MultiRename,
            Command::CopySelectedPaths,
            Command::CreateChecksum,
        ];
        let views = [Command::View, Command::Edit];
        let extracts = [
            Command::ExtractHere,
            Command::ExtractToOtherPanel,
            Command::TestArchive,
        ];
        let one = [Command::RenameInPlace];
        let split = [Command::SplitFile];
        let compare = [Command::Compare];
        type Groups<'a> = &'a [&'a [Command]];
        let cases: [(&[&str], &str, Groups, Groups); 8] = [
            // 沒有勾選：游標在 `..`、檔案、資料夾、封存檔。
            (
                &[],
                "..",
                &[&[
                    Command::NewFolder,
                    Command::CopyParentPath,
                    Command::PasteFiles,
                ]],
                &[&needs_target, &views, &extracts, &one, &split, &compare],
            ),
            (
                &[],
                "a.txt",
                &[&needs_target, &views, &one, &split],
                &[&extracts, &compare],
            ),
            (
                &[],
                "dir",
                &[&needs_target, &one],
                &[&views, &extracts, &split, &compare],
            ),
            (&[], "c.zip", &[&needs_target, &views, &extracts], &[]),
            // 勾選一項時以該項為準，不看游標。
            (
                &["a.txt"],
                "..",
                &[&needs_target, &views, &one],
                &[&extracts],
            ),
            (&["dir"], "a.txt", &[&needs_target, &one], &[&views, &split]),
            // 勾選多項。
            (
                &["a.txt", "b.txt"],
                "..",
                &[&needs_target, &views, &compare],
                &[&one, &split, &extracts],
            ),
            (
                &["dir", "b.txt"],
                "dir",
                &[&needs_target, &views],
                &[&one, &split],
            ),
        ];
        for (marked, cursor, enabled, disabled) in cases {
            let tab = app.panels[LEFT].active_tab_mut();
            tab.deselect_all();
            let names = marked.iter().map(|name| name.to_string()).collect();
            tab.select_names(&names);
            tab.focus_name(cursor);
            let actual = disabled_commands(app, &ctx);
            for cmd in enabled.concat() {
                assert!(
                    !actual.contains(&cmd),
                    "{marked:?}/{cursor}：{cmd:?} 應可用"
                );
            }
            for cmd in disabled.concat() {
                assert!(actual.contains(&cmd), "{marked:?}/{cursor}：{cmd:?} 應停用");
            }
        }

        // 封存檔內可檢視、解壓縮（複製）與測試，不能修改。
        app.panels[LEFT].active_tab_mut().deselect_all();
        app.open_archive_panel(LEFT, &left.join("c.zip"), "");
        assert!(app.panels[LEFT].active_tab().is_archive());
        app.panels[LEFT].active_tab_mut().focus_name("inner.txt");
        let actual = disabled_commands(app, &ctx);
        for cmd in [
            Command::View,
            Command::Copy,
            Command::TestArchive,
            Command::Properties,
        ] {
            assert!(!actual.contains(&cmd), "封存檔內 {cmd:?} 應可用");
        }
        for cmd in [
            Command::Edit,
            Command::Delete,
            Command::Move,
            Command::NewFile,
            Command::NewFolder,
            Command::PasteFiles,
        ] {
            assert!(actual.contains(&cmd), "封存檔內 {cmd:?} 應停用");
        }
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn view_and_properties_follow_marked_items() {
        let root = temp_root("marked_target");
        let (left, right) = (root.join("left"), root.join("right"));
        std::fs::create_dir_all(left.join("dir")).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        for (name, text) in [("a.txt", "1"), ("b.txt", "22"), ("c.txt", "333")] {
            std::fs::write(left.join(name), text).unwrap();
        }
        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        let app = harness.state_mut();
        app.active = LEFT;
        for (marked, cursor, expected) in [
            (&[][..], "b.txt", "b.txt"),
            (&["a.txt"][..], "b.txt", "a.txt"),
            (&["a.txt", "b.txt"][..], "c.txt", "c.txt"),
            (&["dir", "b.txt"][..], "dir", "b.txt"),
        ] {
            let tab = app.panels[LEFT].active_tab_mut();
            tab.deselect_all();
            tab.select_names(&marked.iter().map(|name| name.to_string()).collect());
            tab.focus_name(cursor);
            assert_eq!(
                tab.view_target().unwrap().name,
                expected,
                "{marked:?}/{cursor}"
            );
        }

        let properties = |app: &mut App, marked: &[&str], cursor: &str| {
            let tab = app.panels[LEFT].active_tab_mut();
            tab.deselect_all();
            tab.select_names(&marked.iter().map(|name| name.to_string()).collect());
            tab.focus_name(cursor);
            app.show_properties();
            match app.modal.take() {
                Some(Modal::Message(dialog)) => (dialog.title, dialog.text),
                _ => panic!("應顯示屬性"),
            }
        };
        let (title, _) = properties(app, &["a.txt"], "b.txt");
        assert_eq!(title, "Properties - a.txt");
        let (title, text) = properties(app, &["dir", "b.txt", "c.txt"], "a.txt");
        assert_eq!(title, "Properties - 3 item(s)");
        assert!(text.contains("Files: 2\n"), "{text}");
        assert!(text.contains("Folders: 1\n"), "{text}");
        assert!(text.contains("Size of files: 5 bytes"), "{text}");
        std::fs::remove_dir_all(&root).ok();
    }

    /// 選單新增的指令沒有右鍵選單的前置條件把關，必須自行處理不適用的項目。
    #[test]
    fn menu_only_commands_act_on_cursor_and_report_invalid_targets() {
        use std::io::Write as _;

        let root = temp_root("menu_only_commands");
        let (left, right) = (root.join("left"), root.join("right"));
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("a.txt"), "a").unwrap();
        let mut zip = zip::ZipWriter::new(std::fs::File::create(left.join("b.zip")).unwrap());
        zip.start_file("inner.txt", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"inner").unwrap();
        zip.finish().unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        let ctx = harness.ctx.clone();
        let app = harness.state_mut();
        app.active = LEFT;
        let run = |app: &mut App, name: &str, command: Command| {
            app.panels[LEFT].active_tab_mut().focus_name(name);
            app.status.clear();
            app.run_command(&ctx, command);
        };

        // 資料夾優先會切換狀態。
        let before = app.dirs_first;
        run(app, "a.txt", Command::ToggleDirsFirst);
        assert_ne!(app.dirs_first, before);

        // 沒有勾選時，複製類指令作用於游標項目。
        run(app, "a.txt", Command::CopyFileName);
        assert_eq!(app.status, "Copied name: a.txt");
        run(app, "a.txt", Command::CopySelectedPaths);
        assert_eq!(app.status, "Copied 1 path(s) to clipboard");

        // 一般檔案不能解壓縮，要說明原因且不開對話框。
        run(app, "a.txt", Command::ExtractHere);
        assert_eq!(app.status, "Select one archive to extract.");
        assert!(app.modal.is_none());

        // 封存檔會開啟解壓縮對話框，目的地依指令而定。
        for (command, dest) in [
            (Command::ExtractHere, left.join("b")),
            (Command::ExtractToOtherPanel, right.clone()),
        ] {
            run(app, "b.zip", command);
            let Some(Modal::Extract(dialog)) = app.modal.take() else {
                panic!("{command:?} 應開啟解壓縮對話框：{}", app.status);
            };
            assert!(
                dialog
                    .dest_dir
                    .ends_with(&display_path(Path::new(dest.file_name().unwrap())))
            );
        }

        // 游標在 `..` 時沒有可用對象；複製所在資料夾則取目前資料夾。
        app.panels[LEFT].active_tab_mut().set_cursor(0);
        for command in [
            Command::OpenWithDefaultApp,
            Command::RevealInFileManager,
            Command::CopyFileName,
            Command::CopyFullPath,
            Command::CopySelectedPaths,
        ] {
            app.status.clear();
            app.run_command(&ctx, command);
            assert_eq!(app.status, "No file or folder selected.", "{command:?}");
        }
        app.run_command(&ctx, Command::CopyParentPath);
        let current = display_path(&app.panels[LEFT].active_tab().path);
        assert_eq!(app.status, format!("Copied folder path: {current}"));
        std::fs::remove_dir_all(&root).ok();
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
        harness.get_by_label("hello").click_secondary();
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
            harness
                .get_by_label(file.trim_end_matches(".txt"))
                .click_secondary();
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
    fn new_item_dialogs_focus_name_and_accept_enter() {
        let root = temp_root("new_item_enter");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(left.join("taken")).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("used.txt"), b"x").unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        harness.state_mut().active = LEFT;
        let type_enter = |harness: &mut egui_kittest::Harness<'static, App>, text: &str| {
            harness.event(egui::Event::Text(text.to_owned()));
            harness.run_steps(2);
            harness.key_press(Key::Enter);
            harness.run_steps(3);
        };

        // 直接輸入會取代預設名稱；名稱重複時留在對話框，可立刻改名重試。
        harness.key_press(Key::F7);
        harness.run_steps(3);
        type_enter(&mut harness, "taken");
        match &harness.state().modal {
            Some(Modal::Mkdir(dialog)) => {
                assert_eq!(dialog.name, "taken");
                assert!(dialog.error.is_some());
            }
            _ => panic!("expected mkdir modal"),
        }
        type_enter(&mut harness, "fresh");
        assert!(harness.state().modal.is_none());
        assert!(left.join("fresh").is_dir());

        // Tab 到取消再按 Enter：不建立。
        harness.key_press(Key::F7);
        harness.run_steps(3);
        harness.event(egui::Event::Text("nope".to_owned()));
        harness.key_press(Key::Tab);
        harness.run_steps(2);
        harness.key_press(Key::Tab);
        harness.run_steps(2);
        harness.key_press(Key::Enter);
        harness.run_steps(3);
        assert!(harness.state().modal.is_none());
        assert!(!left.join("nope").exists());

        // 新增文字檔只選取主檔名。用重複名稱驗證 Enter，避免真的啟動編輯器。
        harness.key_press_modifiers(egui::Modifiers::SHIFT, Key::F4);
        harness.run_steps(3);
        type_enter(&mut harness, "used");
        match &harness.state().modal {
            Some(Modal::NewFile(dialog)) => {
                assert_eq!(dialog.name, "used.txt");
                assert!(dialog.error.is_some());
            }
            _ => panic!("expected new file modal"),
        }

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn transfer_dialog_enter_copies_and_confirms_overwrite() {
        let root = temp_root("transfer_enter");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("a.txt"), b"new").unwrap();
        std::fs::write(right.join("a.txt"), b"old").unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        let app = harness.state_mut();
        app.active = LEFT;
        let tab = app.panels[LEFT].active_tab_mut();
        let index = tab.entries.iter().position(|e| e.name == "a.txt").unwrap();
        tab.set_cursor(index);
        harness.key_press(Key::F5);
        harness.run_steps(3);
        assert!(matches!(harness.state().modal, Some(Modal::Transfer(_))));

        // egui 依按鍵是否已放開判斷 repeat，所以只在最後送出放開事件。
        let enter = |pressed: bool| egui::Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        harness.event(enter(true));
        harness.run_steps(2);
        // 按住 Enter 的重複事件不會一路確認到覆寫。
        for _ in 0..3 {
            harness.event(enter(true));
            harness.run_steps(2);
        }
        match &harness.state().modal {
            Some(Modal::Transfer(dialog)) => assert!(dialog.conflicts.is_some()),
            _ => panic!("expected conflict prompt"),
        }
        assert_eq!(std::fs::read(right.join("a.txt")).unwrap(), b"old");

        harness.event(enter(false));
        harness.run_steps(2);
        harness.event(enter(true));
        harness.run_steps(2);
        assert!(harness.state().modal.is_none());
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && harness.state().job.is_some() {
            harness.step();
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(std::fs::read(right.join("a.txt")).unwrap(), b"new");

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn dialog_enter_belongs_to_focused_button() {
        let root = temp_root("enter_focused_button");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("a.txt"), b"x").unwrap();
        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        let press = |harness: &mut egui_kittest::Harness<'static, App>, label: &str| {
            harness
                .get_by_role_and_label(egui::Role::Button, label)
                .focus();
            harness.run_steps(2);
            harness.key_press(Key::Enter);
            harness.run_steps(3);
        };

        // 遠端連線管理員：刪除只刪除，不會接著連線；關閉就是關閉。
        harness.key_press_modifiers(egui::Modifiers::CTRL, Key::F);
        harness.run_steps(3);
        match &mut harness.state_mut().modal {
            Some(Modal::RemoteManager(dialog)) => {
                let profile = |name: &str| crate::core::remote::RemoteProfile {
                    name: name.to_string(),
                    host: "127.0.0.1".to_string(),
                    port: 1,
                    username: "u".to_string(),
                    ..Default::default()
                };
                dialog.profiles = vec![profile("one"), profile("two")];
                dialog.selected = Some(0);
                dialog.draft = dialog.profiles[0].clone();
                dialog.port_input = "1".to_string();
            }
            _ => panic!("remote manager expected"),
        }
        harness.run_steps(2);
        press(&mut harness, "Delete");
        match &harness.state().modal {
            Some(Modal::RemoteManager(dialog)) => {
                assert_eq!(dialog.profiles.len(), 1);
                assert!(!dialog.connecting && dialog.error.is_none());
            }
            _ => panic!("remote manager expected"),
        }
        press(&mut harness, "Close");
        assert!(harness.state().modal.is_none());

        // 建立連結：Enter 切換類型，不會直接建立。
        harness.state_mut().modal = Some(Modal::CreateLink(CreateLinkDialog {
            panel: LEFT,
            target: left.join("a.txt"),
            target_is_dir: false,
            link_path: display_path(&left.join("b.txt")),
            kind: LinkKind::Symlink,
            error: None,
        }));
        harness.run_steps(3);
        press(&mut harness, "Hard link");
        match &harness.state().modal {
            Some(Modal::CreateLink(dialog)) => assert!(dialog.kind == LinkKind::Hardlink),
            _ => panic!("create link expected"),
        }
        assert!(!left.join("b.txt").exists());

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn dialogs_accept_enter_right_after_opening() {
        let root = temp_root("enter_after_open");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("a.txt"), b"x").unwrap();
        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        let app = harness.state_mut();
        app.active = LEFT;
        let tab = app.panels[LEFT].active_tab_mut();
        let index = tab.entries.iter().position(|e| e.name == "a.txt").unwrap();
        tab.set_cursor(index);
        let enter = |harness: &mut egui_kittest::Harness<'static, App>| {
            harness.run_steps(3);
            assert!(harness.state().modal.is_some());
            harness.key_press(Key::Enter);
            harness.run_steps(2);
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline && harness.state().job.is_some() {
                harness.step();
                thread::sleep(Duration::from_millis(10));
            }
        };

        harness.state_mut().start_pack();
        enter(&mut harness);
        assert!(!matches!(harness.state().modal, Some(Modal::Pack(_))));
        assert!(
            std::fs::read_dir(&left)
                .unwrap()
                .chain(std::fs::read_dir(&right).unwrap())
                .any(|e| e.unwrap().path().extension().is_some_and(|x| x == "zip"))
        );

        // 尋找檔案：Enter 開始搜尋，搜尋後對話框仍開著。
        harness.state_mut().modal = None;
        harness.run_steps(2);
        harness.state_mut().start_finder();
        enter(&mut harness);
        match &harness.state().modal {
            Some(Modal::Finder(dialog)) => assert!(dialog.running.is_some() || dialog.finished),
            _ => panic!("finder expected"),
        }

        // 設定：Enter 等同確定；快速鍵分頁除外。
        harness.state_mut().modal = None;
        harness.run_steps(2);
        harness.state_mut().start_settings();
        harness.run_steps(2);
        if let Some(Modal::Settings(dialog)) = &mut harness.state_mut().modal {
            dialog.tab = SettingsTab::Shortcuts;
        }
        enter(&mut harness);
        match &mut harness.state_mut().modal {
            Some(Modal::Settings(dialog)) => dialog.tab = SettingsTab::General,
            _ => panic!("settings expected"),
        }
        enter(&mut harness);
        assert!(harness.state().modal.is_none());

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn delete_dialog_enter_activates_focused_button() {
        let root = temp_root("delete_dialog_enter");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        let file = left.join("a.txt");
        std::fs::write(&file, b"x").unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        let open = |harness: &mut egui_kittest::Harness<'static, App>| {
            let app = harness.state_mut();
            app.active = LEFT;
            let tab = app.panels[LEFT].active_tab_mut();
            let index = tab.entries.iter().position(|e| e.name == "a.txt").unwrap();
            tab.set_cursor(index);
            // 用永久刪除測試，避免動到系統的資源回收筒。
            harness.key_press_modifiers(egui::Modifiers::SHIFT, Key::Delete);
            harness.run_steps(3);
            assert!(matches!(harness.state().modal, Some(Modal::Delete(_))));
        };

        // Tab 移到取消後按 Enter：關閉對話框，不刪除。
        open(&mut harness);
        harness.key_press(Key::Tab);
        harness.run_steps(2);
        harness.key_press(Key::Enter);
        harness.run_steps(2);
        assert!(harness.state().modal.is_none());
        assert!(harness.state().job.is_none());
        assert!(file.exists());

        // 焦點離開兩個按鈕後會回到刪除；直接按 Enter 即確認。
        open(&mut harness);
        harness.key_press(Key::Tab);
        harness.run_steps(2);
        harness.key_press(Key::Tab);
        harness.run_steps(3);
        harness.key_press(Key::Enter);
        harness.run_steps(2);
        assert!(harness.state().modal.is_none());
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && (file.exists() || harness.state().job.is_some()) {
            harness.step();
            thread::sleep(Duration::from_millis(10));
        }
        assert!(!file.exists());

        // 開啟後不按其他鍵，直接 Enter。
        std::fs::write(&file, b"x").unwrap();
        harness.state_mut().panels[LEFT]
            .active_tab_mut()
            .reload(false, true)
            .unwrap();
        harness.run_steps(3);
        open(&mut harness);
        harness.key_press(Key::Enter);
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && (file.exists() || harness.state().job.is_some()) {
            harness.step();
            thread::sleep(Duration::from_millis(10));
        }
        assert!(!file.exists());

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn clicking_non_file_areas_activates_panel() {
        let root = temp_root("click_blank_activates");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(right.join("only.txt"), b"x").unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        let below_row = harness.get_by_label("only").rect().center() + egui::vec2(0.0, 120.0);
        let rightmost = |h: &egui_kittest::Harness<'static, App>, label: &str| {
            h.query_all_by_label_contains(label)
                .map(|n| n.rect())
                .max_by(|a, b| a.min.x.total_cmp(&b.min.x))
                .unwrap()
                .center()
        };
        let attr_header = rightmost(&harness, "Attr");
        let status_strip = rightmost(&harness, "item(s)");
        // 「+」分頁按鈕右側的分頁列空白處。
        let tab_bar = harness
            .query_all_by_label("+")
            .map(|n| n.rect().center())
            .max_by(|a, b| a.x.total_cmp(&b.x))
            .unwrap()
            + egui::vec2(100.0, 0.0);
        let click = |h: &mut egui_kittest::Harness<'static, App>, pos: egui::Pos2| {
            h.event(egui::Event::PointerMoved(pos));
            h.step();
            for pressed in [true, false] {
                h.event(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                });
                h.step();
            }
        };

        for (name, pos) in [
            ("below rows", below_row),
            ("attr header", attr_header),
            ("status strip", status_strip),
            ("tab bar", tab_bar),
        ] {
            harness.state_mut().active = LEFT;
            click(&mut harness, pos);
            assert_eq!(harness.state().active, RIGHT, "{name} {pos:?}");
        }

        // 縮圖檢視的空白處，以及反方向點回左面板。
        harness.state_mut().panel_view_modes[RIGHT] = ViewMode::Thumbnails;
        harness.state_mut().active = LEFT;
        harness.step();
        click(&mut harness, below_row + egui::vec2(0.0, 200.0));
        assert_eq!(harness.state().active, RIGHT, "thumbnails");
        click(&mut harness, egui::pos2(200.0, below_row.y));
        assert_eq!(harness.state().active, LEFT, "left panel");

        // 對話框蓋在另一個面板上時，點對話框不切換面板。
        harness.state_mut().start_hotlist(LEFT);
        for _ in 0..3 {
            harness.step();
        }
        harness.state_mut().active = RIGHT;
        let title = harness
            .query_all_by_label("Directory Hotlist")
            .map(|n| n.rect().center())
            .find(|p| (200.0..700.0).contains(&p.y))
            .expect("hotlist dialog");
        for dx in [-60.0, 60.0] {
            let before = 1 - usize::from(title.x + dx > 600.0);
            harness.state_mut().active = before;
            click(&mut harness, title + egui::vec2(dx, 0.0));
            assert_eq!(harness.state().active, before, "dialog");
        }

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
        let row = harness.get_by_label("only").rect();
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

        // 左面板路徑列（預設麵包屑）→ Copy current folder path：複製左面板的路徑。
        let left_text = display_path(&left);
        let breadcrumb_center = harness
            .get_all_by_role(egui::Role::GenericContainer)
            .find(|n| n.accesskit_node().label().as_deref() == Some(left_text.as_str()))
            .expect("left breadcrumb path bar")
            .rect()
            .center();
        right_click(&mut harness, breadcrumb_center);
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

        // Edit path：切換為文字輸入框並取得焦點。
        right_click(&mut harness, breadcrumb_center);
        harness
            .get_by_role_and_label(egui::Role::Button, "Edit path")
            .click();
        for _ in 0..3 {
            harness.step();
        }
        let path_input = harness
            .get_all_by_role(egui::Role::TextInput)
            .find(|n| n.value().as_deref() == Some(left_text.as_str()))
            .expect("left path bar text input after Edit path");
        assert!(path_input.is_focused(), "路徑列應取得焦點");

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

        // 在左側分頁按鈕 "left" 上按右鍵 → Duplicate tab（分頁列在麵包屑路徑列上方）。
        harness
            .get_all_by_role_and_label(egui::Role::Button, "left")
            .min_by(|a, b| a.rect().top().total_cmp(&b.rect().top()))
            .expect("left tab button")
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
            .min_by(|a, b| a.rect().top().total_cmp(&b.rect().top()))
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

        // Archives 分頁可切換成外部 unrar/rar。
        if let Some(Modal::Settings(dialog)) = harness.state_mut().modal.as_mut() {
            assert!(!dialog.settings.prefs.external_rar);
            dialog.tab = SettingsTab::Archives;
        }
        for _ in 0..3 {
            harness.step();
        }
        harness.get_by_value("Built-in").click();
        for _ in 0..3 {
            harness.step();
        }
        harness.get_by_label("External unrar/rar").click();
        for _ in 0..3 {
            harness.step();
        }
        if let Some(Modal::Settings(dialog)) = &harness.state().modal {
            assert!(dialog.settings.prefs.external_rar);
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
            assert!(!dialog.settings.prefs.external_rar);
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
        for (name, stem) in [
            ("/tmp/b.TAR.GZ", "b"),
            ("/tmp/b.v1.tgz", "b.v1"),
            ("/tmp/app.jar", "app"),
            ("/tmp/備份.tar.xz", "備份"),
        ] {
            assert_eq!(archive_folder_stem(Path::new(name)).as_deref(), Some(stem));
        }
        assert_eq!(
            replace_pack_extension("/tmp/demo.tar.gz", PackFormat::TarXz),
            "/tmp/demo.tar.xz"
        );

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 大型壓縮 tar 在背景讀取，讀完才進入；期間離開原位置就不再自動開啟。
    #[test]
    fn large_compressed_tar_opens_in_background() {
        use crate::core::archive::{PackOptions, create_archive};

        let root = temp_root("slow_tar");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(left.join("sub")).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        let mut seed = 1u32;
        let data: Vec<u8> = (0..5 * 1024 * 1024)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 24) as u8
            })
            .collect();
        let payload = root.join("payload.bin");
        std::fs::write(&payload, data).unwrap();
        let options = PackOptions {
            format: PackFormat::TarGz,
            compress: false,
            ..Default::default()
        };
        for name in ["a.tar.gz", "b.tar.gz"] {
            create_archive(&left.join(name), std::slice::from_ref(&payload), &options).unwrap();
        }
        let wait = |harness: &mut egui_kittest::Harness<'static, App>| {
            let start = std::time::Instant::now();
            while harness.state().archive_load.is_some() {
                assert!(start.elapsed() < Duration::from_secs(60));
                thread::sleep(Duration::from_millis(10));
                harness.step();
            }
        };

        let mut harness = build_harness(&root, &left, &right);
        let app = harness.state_mut();
        let row = |app: &App, name: &str| {
            let entries = &app.panels[LEFT].active_tab().entries;
            entries.iter().position(|e| e.name == name).unwrap()
        };
        let index = row(app, "a.tar.gz");
        app.panels[LEFT].active_tab_mut().set_cursor(index);
        app.open_archive_panel(LEFT, &left.join("a.tar.gz"), "");
        assert!(app.archive_load.is_some());
        assert!(!app.panels[LEFT].active_tab().is_archive());
        wait(&mut harness);
        let tab = harness.state().panels[LEFT].active_tab();
        assert!(tab.is_archive());
        assert!(tab.entries.iter().any(|e| e.name == "payload.bin"));

        // 已讀過的封存檔直接開啟。
        let app = harness.state_mut();
        app.new_archive_tab_panel(RIGHT, &left.join("a.tar.gz"), "", true);
        assert!(app.archive_load.is_none());
        assert!(app.panels[RIGHT].active_tab().is_archive());

        // 等待期間移動游標：清單讀完也不會切換過去。
        app.new_tab_panel(LEFT, true, Some(left.clone()));
        let index = row(app, "b.tar.gz");
        app.panels[LEFT].active_tab_mut().set_cursor(index);
        app.open_archive_panel(LEFT, &left.join("b.tar.gz"), "");
        assert!(app.archive_load.is_some());
        app.panels[LEFT].active_tab_mut().set_cursor(0);
        wait(&mut harness);
        assert!(!harness.state().panels[LEFT].active_tab().is_archive());

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// F3 與 Quick View 以排版後的內容顯示網頁；Text 模式仍是原始碼。
    #[test]
    fn html_pages_open_as_formatted_text() {
        use crate::lister::{ListerDoc, ListerMode};

        let root = temp_root("html_view");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        let page = "<meta charset=windows-1252><h1>Café</h1><script>bad()</script>\
                    <table><tr><th>Name<th>Count<tr><td>Apple<td>3</table>";
        let (bytes, ..) = encoding_rs::WINDOWS_1252.encode(page);
        std::fs::write(left.join("page.html"), &bytes).unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        let tab = harness.state_mut().panels[LEFT].active_tab_mut();
        let index = tab.entries.iter().position(|e| e.name == "page.html");
        tab.set_cursor(index.unwrap());
        harness.key_press(Key::F3);
        for _ in 0..3 {
            harness.step();
        }
        for text in ["Café", "Name", "Count", "Apple", "Open in browser"] {
            harness.get_by_label(text);
        }
        {
            let mut window = harness.state().lister_windows[0].lock();
            assert_eq!(window.mode, ListerMode::Preview);
            let ListerDoc::Loaded(loaded) = &window.doc else {
                panic!("expected loaded page");
            };
            let text = loaded.text.as_ref().unwrap();
            assert_eq!((text.text.as_str(), text.encoding), (page, "windows-1252"));
            window.mode = ListerMode::Text;
        }
        harness.step();
        assert!(harness.query_by_label_contains("bad()").is_some());

        harness.state_mut().lister_windows.clear();
        harness.key_press_modifiers(egui::Modifiers::CTRL, Key::Y);
        for _ in 0..3 {
            harness.step();
        }
        let quick_view = harness.state().quick_view.as_ref().unwrap();
        assert!(matches!(quick_view.preview, QuickPreview::Markdown(_)));
        harness.get_by_label("Apple");

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// F3 檢視大型壓縮 tar 內的檔案：視窗先開啟並顯示載入中，內容在背景解碼。
    #[test]
    fn f3_reads_large_compressed_tar_in_background() {
        use crate::core::archive::{PackOptions, create_archive, warm_archive_listing};
        use crate::lister::ListerDoc;

        let root = temp_root("slow_tar_view");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        let mut seed = 1u32;
        let data: Vec<u8> = (0..5 * 1024 * 1024)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 24) as u8
            })
            .collect();
        let sources = ["a.bin", "note.txt", "pic.png"].map(|name| root.join(name));
        std::fs::write(&sources[0], data).unwrap();
        std::fs::write(&sources[1], "after the big file").unwrap();
        image::RgbaImage::from_pixel(4, 5, image::Rgba([255, 0, 128, 255]))
            .save(&sources[2])
            .unwrap();
        let archive = left.join("big.tar.gz");
        let options = PackOptions {
            format: PackFormat::TarGz,
            compress: false,
            ..Default::default()
        };
        create_archive(&archive, &sources, &options).unwrap();
        warm_archive_listing(&archive).unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.state_mut().open_archive_panel(LEFT, &archive, "");
        let select = |harness: &mut egui_kittest::Harness<'static, App>, name: &str| {
            let tab = harness.state_mut().panels[LEFT].active_tab_mut();
            let index = tab.entries.iter().position(|e| e.name == name).unwrap();
            tab.set_cursor(index);
        };
        let reading = |harness: &egui_kittest::Harness<'static, App>| {
            let window = harness.state().lister_windows[0].lock();
            matches!(window.doc, ListerDoc::Reading(_))
        };
        let wait = |harness: &mut egui_kittest::Harness<'static, App>| {
            let start = std::time::Instant::now();
            while reading(harness) {
                assert!(start.elapsed() < Duration::from_secs(60));
                thread::sleep(Duration::from_millis(10));
                harness.step();
            }
        };

        // 佔住此視窗的解碼順位，讓背景讀取停在開始之前。
        select(&mut harness, "note.txt");
        let entry = harness.state().panels[LEFT].active_tab().cursor_entry();
        let entry = entry.unwrap().clone();
        harness.state_mut().view_archive_entry(&archive, &entry);
        let slot = harness.state().lister_windows[0].lock().read_slot.clone();
        let turn = slot.lock().unwrap();
        harness.step();
        harness.step();
        assert!(reading(&harness));
        harness.get_by_label("Loading preview...");

        // 讀取中再按一次 F3 不會重新開始，也不會多開視窗。
        harness.state_mut().view_archive_entry(&archive, &entry);
        harness.step();
        assert_eq!(harness.state().lister_windows.len(), 1);
        assert!(reading(&harness));
        drop(turn);
        wait(&mut harness);
        match &harness.state().lister_windows[0].lock().doc {
            ListerDoc::Loaded(loaded) => {
                let text = &loaded.text.as_ref().unwrap().text;
                assert_eq!(text, "after the big file");
            }
            _ => panic!("expected loaded text"),
        }

        // 跟隨游標時，切換檔案會放棄前一個讀取，只顯示最後一個。
        harness.state().lister_windows[0].lock().follow_cursor = true;
        let turn = slot.lock().unwrap();
        select(&mut harness, "a.bin");
        harness.step();
        assert!(reading(&harness));
        select(&mut harness, "pic.png");
        harness.step();
        assert!(reading(&harness));
        drop(turn);
        wait(&mut harness);
        match &harness.state().lister_windows[0].lock().doc {
            ListerDoc::Loaded(loaded) => {
                let image = loaded.image.as_ref().unwrap();
                assert_eq!((image.width, image.height), (4, 5));
            }
            _ => panic!("expected loaded image"),
        }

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
    fn name_column_hides_extension_only_when_ext_column_is_visible() {
        let root = temp_root("name_without_ext");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(left.join("folder.d")).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        for name in ["Photo.JPG", "pack.tar.gz", ".hidden", ".conf.json", "noext"] {
            std::fs::write(left.join(name), b"x").unwrap();
        }
        let mut harness = build_harness(&root, &left, &right);
        harness.state_mut().show_hidden = true;
        harness.state_mut().refresh_panel(LEFT);
        harness.run();
        for label in [
            "Photo", "JPG", "pack.tar", "gz", ".hidden", ".conf", "json", "noext", "folder.d",
        ] {
            assert!(harness.query_by_label(label).is_some(), "{label}");
        }
        assert!(harness.query_by_label("Photo.JPG").is_none());

        // 沒有副檔名欄時（隱藏該欄或精簡模式）仍顯示完整檔名。
        harness.state_mut().prefs.show_col_ext = false;
        harness.run();
        assert!(harness.query_by_label("Photo.JPG").is_some());
        harness.state_mut().prefs.show_col_ext = true;
        harness
            .state_mut()
            .set_panel_view_mode(LEFT, ViewMode::Brief);
        harness.run();
        assert!(harness.query_by_label("Photo.JPG").is_some());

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
    fn custom_toolbar_buttons_can_be_edited_run_and_persisted() {
        let root = temp_root("toolbar_commands");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        let payload = root.join("payload");
        std::fs::create_dir_all(&payload).unwrap();
        crate::core::archive::create_zip(&left.join("a.zip"), &[payload], true).unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.run_steps(3);
        harness.state_mut().start_settings();
        if let Some(Modal::Settings(dialog)) = &mut harness.state_mut().modal {
            dialog.tab = SettingsTab::Tools;
        }
        harness.run_steps(10);
        let ok_right = |harness: &egui_kittest::Harness<'static, App>| {
            harness
                .get_by_role_and_label(egui::Role::Button, "OK")
                .rect()
                .right()
        };
        let before = ok_right(&harness);
        for _ in 0..3 {
            harness
                .get_by_role_and_label(egui::Role::Button, "Add button")
                .click();
            harness.run_steps(3);
        }
        harness.run_steps(10);
        // 編輯列不可撐寬設定頁。
        assert!((ok_right(&harness) - before).abs() < 1.0);
        let commands = |harness: &mut egui_kittest::Harness<'static, App>| {
            let Some(Modal::Settings(dialog)) = &mut harness.state_mut().modal else {
                panic!("expected settings dialog");
            };
            dialog.settings.prefs.toolbar_commands.clone()
        };
        assert_eq!(commands(&mut harness).len(), 3);
        if let Some(Modal::Settings(dialog)) = &mut harness.state_mut().modal {
            for (item, title) in dialog
                .settings
                .prefs
                .toolbar_commands
                .iter_mut()
                .zip(["First", "Second", "Third"])
            {
                item.title = title.to_string();
                item.command = "rscommander-no-such-program %d".to_string();
            }
        }
        harness.run_steps(2);
        // 刪除 First，再把 Third 移到 Second 前面。
        harness.get_all_by_label("Remove").next().unwrap().click();
        harness.run_steps(3);
        harness.get_all_by_label("Move up").nth(1).unwrap().click();
        harness.run_steps(3);
        let titles: Vec<String> = commands(&mut harness)
            .into_iter()
            .map(|c| c.title)
            .collect();
        assert_eq!(titles, ["Third", "Second"]);
        harness
            .get_by_role_and_label(egui::Role::Button, "OK")
            .click();
        harness.run_steps(3);
        assert!(harness.state().modal.is_none());
        let saved = Config::try_load(&root.join("test.ini")).unwrap();
        assert_eq!(saved.toolbar_commands.len(), 2);
        assert_eq!(saved.toolbar_commands[0].title, "Third");

        harness.state_mut().set_status("");
        harness
            .get_by_role_and_label(egui::Role::Button, "Second")
            .click();
        harness.run_steps(3);
        harness.get_by_label_contains("rscommander-no-such-program");

        // 封存檔內沒有本機路徑，按鈕停用。
        let app = harness.state_mut();
        app.open_archive_panel(LEFT, &left.join("a.zip"), "");
        assert!(app.panels[LEFT].active_tab().is_archive());
        app.set_status("");
        harness.run_steps(3);
        harness
            .get_by_role_and_label(egui::Role::Button, "Second")
            .click();
        harness.run_steps(3);
        assert!(harness.query_by_label_contains("no-such-program").is_none());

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
    fn bottom_buttons_can_be_hidden_individually() {
        let root = temp_root("bottom_bar_hidden");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        let pack = harness.state().keymap.hint(Command::Pack);
        let select_all = harness.state().keymap.hint(Command::SelectAll);
        let shown = |harness: &egui_kittest::Harness<'static, App>, role, label: &str| {
            harness.query_by_role_and_label(role, label).is_some()
        };
        assert!(shown(&harness, egui::Role::Button, &pack));

        harness.state_mut().start_settings();
        if let Some(Modal::Settings(dialog)) = &mut harness.state_mut().modal {
            dialog.settings.prefs.hidden_bottom_buttons =
                vec![Command::Pack, Command::ToggleShowHidden];
        }
        for _ in 0..4 {
            harness.step();
        }
        harness
            .get_by_role_and_label(egui::Role::Button, "OK")
            .click();
        harness.step();
        harness.step();
        assert!(harness.state().modal.is_none());
        assert!(!shown(&harness, egui::Role::Button, &pack));
        assert!(!shown(&harness, egui::Role::CheckBox, "Hidden"));
        assert!(shown(&harness, egui::Role::Button, &select_all));
        assert!(shown(&harness, egui::Role::CheckBox, "Folders first"));
        let loaded = Config::try_load(&root.join("test.ini")).unwrap();
        assert_eq!(
            loaded.hidden_bottom_buttons,
            [Command::Pack, Command::ToggleShowHidden]
        );

        // 全部隱藏時整列消失，不留空白列。
        harness.state_mut().prefs.hidden_bottom_buttons = BOTTOM_BUTTONS.to_vec();
        harness.step();
        harness.step();
        assert!(!shown(&harness, egui::Role::Button, &select_all));
        assert!(!shown(&harness, egui::Role::CheckBox, "Folders first"));

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn bottom_checkboxes_never_cover_the_buttons() {
        let root = temp_root("bottom_bar_wrap");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        let mut harness = build_harness(&root, &left, &right);
        let pack = harness.state().keymap.hint(Command::Pack);
        for width in (780..1400).step_by(20) {
            harness.set_size(Vec2::new(width as f32, 700.0));
            harness.step();
            harness.step();
            let button = harness
                .get_by_role_and_label(egui::Role::Button, &pack)
                .rect();
            let checkbox = harness
                .get_by_role_and_label(egui::Role::CheckBox, "Hidden")
                .rect();
            assert!(
                !button.shrink(0.5).intersects(checkbox.shrink(0.5)),
                "width {width}: {button:?} {checkbox:?}"
            );
        }
        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 主視窗最小化時 eframe 只呼叫 `logic`：佇列要繼續、關閉要確認、系統匣選單要有反應。
    #[test]
    fn minimized_window_keeps_queue_close_prompt_and_tray_working() {
        use egui::{ViewportCommand, ViewportEvent, ViewportId};
        let root = temp_root("minimized_logic");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        let ctx = harness.ctx.clone();
        let hidden_logic = |app: &mut App, events: Vec<ViewportEvent>| {
            let info = egui::ViewportInfo {
                minimized: Some(true),
                events,
                ..Default::default()
            };
            let input = egui::RawInput {
                viewports: std::iter::once((ViewportId::ROOT, info)).collect(),
                ..Default::default()
            };
            let mut frame = eframe::Frame::_new_kittest();
            ctx.run_logic(&input, |ctx| {
                eframe::App::logic(app, ctx, &mut frame);
            })
            .viewport_commands
            .remove(&ViewportId::ROOT)
            .unwrap_or_default()
        };
        let queue_copy = |app: &mut App, name: &str| {
            std::fs::write(left.join(name), name).unwrap();
            app.transfer_queue.enqueue(TransferSpec::Copy {
                sources: vec![left.join(name)],
                dest_dir: right.clone(),
                policy: ConflictPolicy::Overwrite,
                clear_cut: false,
                rename_to: None,
            });
        };

        let app = harness.state_mut();
        queue_copy(app, "one.txt");
        queue_copy(app, "two.txt");
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.transfer_queue.has_unfinished() && Instant::now() < deadline {
            hidden_logic(app, Vec::new());
            thread::sleep(Duration::from_millis(5));
        }
        assert!(right.join("one.txt").exists() && right.join("two.txt").exists());

        app.transfer_queue.set_paused(true);
        queue_copy(app, "three.txt");
        let commands = hidden_logic(app, vec![ViewportEvent::Close]);
        assert!(commands.contains(&ViewportCommand::CancelClose));
        assert!(commands.contains(&ViewportCommand::Minimized(false)));
        assert!(app.confirm_close_job);

        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        {
            let (tx, rx) = mpsc::channel();
            app.native_menu_rx = Some(rx);
            app.native_menu_actions
                .insert("show".into(), MenuEntry::Action(AppAction::ShowWindow));
            tx.send(muda::MenuEvent { id: "show".into() }).unwrap();
            let commands = hidden_logic(app, Vec::new());
            assert!(commands.contains(&ViewportCommand::Minimized(false)));
            assert!(commands.contains(&ViewportCommand::Focus));
        }

        #[cfg(target_os = "windows")]
        {
            let (tx, rx) = mpsc::channel();
            app.tray_event_rx = Some(rx);
            tx.send(tray_icon::TrayIconEvent::Click {
                id: tray_icon::TrayIconId::new("rscommander"),
                position: tray_icon::dpi::PhysicalPosition::new(0.0, 0.0),
                rect: tray_icon::Rect::default(),
                button: tray_icon::MouseButton::Left,
                button_state: tray_icon::MouseButtonState::Up,
                activation_token: None,
            })
            .unwrap();
            let commands = hidden_logic(app, Vec::new());
            assert!(commands.contains(&ViewportCommand::Minimized(false)));
            assert!(commands.contains(&ViewportCommand::Focus));
        }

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

        // Enter 不會信任（預設焦點在取消）；必須按下按鈕。
        harness.key_press(Key::Enter);
        harness.step();
        harness.step();
        assert!(dialog(harness.state_mut()).host_key.is_none());
        assert!(!dialog(harness.state_mut()).connecting);

        // 再次連線仍會詢問，表示金鑰沒有被記住。
        for _ in 0..4 {
            harness.step();
        }
        harness
            .get_by_role_and_label(egui::Role::Button, "Connect")
            .click();
        harness.step();
        wait_idle(&mut harness);
        assert!(dialog(harness.state_mut()).host_key.is_some());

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
    fn closing_multiple_tabs_disconnects_unused_remote_sessions() {
        use crate::core::remote::mock_ftp::MockFtpServer;

        let root = temp_root("remote_close_tabs");
        let srv_root = root.join("srv");
        let left = root.join("left");
        let right = root.join("right");
        for dir in [&srv_root, &left, &right] {
            std::fs::create_dir_all(dir).unwrap();
        }

        let server = MockFtpServer::start(srv_root);
        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        let ctx = harness.ctx.clone();

        let close_right = ContextMenuAction::CloseTabsToRight {
            panel: LEFT,
            idx: 0,
        };
        let close_others = ContextMenuAction::CloseOtherTabs {
            panel: LEFT,
            idx: 0,
        };
        for action in [close_right, close_others] {
            // 分頁 0 為本機，分頁 1 連到遠端，分頁 2 與分頁 1 共用連線。
            harness.state_mut().panels[LEFT].duplicate_tab(0);
            harness
                .state_mut()
                .spawn_remote_connect(LEFT, server.spec());
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline
                && !harness.state().panels[LEFT].active_tab().is_remote()
            {
                harness.step();
                thread::sleep(Duration::from_millis(15));
            }
            assert!(harness.state().panels[LEFT].tabs[1].is_remote());
            harness.state_mut().panels[LEFT].duplicate_tab(1);

            // 還有分頁使用同一連線時必須保留。
            harness.state_mut().apply_context_menu_action(
                &ctx,
                ContextMenuAction::CloseTabsToRight {
                    panel: LEFT,
                    idx: 1,
                },
            );
            assert_eq!(harness.state().panels[LEFT].tabs.len(), 2);
            assert_eq!(harness.state().remote_sessions.len(), 1);

            // 最後一個遠端分頁關閉後要清除連線。
            harness.state_mut().apply_context_menu_action(&ctx, action);
            assert_eq!(harness.state().panels[LEFT].tabs.len(), 1);
            assert!(harness.state().remote_sessions.is_empty());
        }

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

    /// 回歸測試：Tab 換面板時焦點曾跑到命令列，之後方向鍵失效。
    #[test]
    fn arrow_keys_still_work_after_tab_switches_panel() {
        let root = temp_root("tab_focus");
        std::fs::write(root.join("a.txt"), b"a").unwrap();
        std::fs::write(root.join("b.txt"), b"b").unwrap();
        let mut harness = build_harness(&root, &root, &root);
        harness.step();
        harness.step();
        for expected in [RIGHT, LEFT] {
            harness.key_press(Key::Tab);
            harness.step();
            harness.step();
            assert_eq!(harness.state().active, expected);
            assert!(!harness.ctx.egui_wants_keyboard_input());
            let before = harness.state().panels[expected].active_tab().cursor;
            harness.key_press(Key::ArrowDown);
            harness.step();
            harness.step();
            let after = harness.state().panels[expected].active_tab().cursor;
            assert_ne!(before, after);
        }
        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 回歸測試：選單列曾沒有底色，露出接近黑色的視窗清除色。
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn menubar_paints_its_own_background() {
        fn mesh_covers(shape: &egui::Shape, rect: egui::Rect) -> bool {
            match shape {
                egui::Shape::Vec(shapes) => shapes.iter().any(|s| mesh_covers(s, rect)),
                egui::Shape::Mesh(mesh) => mesh.calc_bounds().contains_rect(rect),
                _ => false,
            }
        }
        let root = temp_root("menubar_bg");
        let mut harness = build_harness(&root, &root, &root);
        harness.step();
        harness.step();
        // 選單列在最上方，整個視窗寬度都要有底色。
        let label = harness
            .get_all_by_label("Files")
            .map(|n| n.rect())
            .min_by(|a, b| a.top().total_cmp(&b.top()))
            .unwrap();
        let bar = egui::Rect::from_x_y_ranges(0.0..=1200.0, label.y_range());
        assert!(
            harness
                .output()
                .shapes
                .iter()
                .any(|clipped| mesh_covers(&clipped.shape, bar)),
            "menu bar has no background"
        );
        drop(harness);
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

        let file_top = harness.get_by_label("a").rect().top();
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
                .min_by(|a, b| {
                    a.top()
                        .total_cmp(&b.top())
                        .then_with(|| a.left().total_cmp(&b.left()))
                })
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
    fn toolbar_back_and_forward_follow_active_panel() {
        use egui_kittest::kittest::NodeT as _;

        let root = temp_root("toolbar_history");
        let left = root.join("lefttab");
        let right = root.join("righttab");
        let left_sub = left.join("sub");
        let right_sub = right.join("sub");
        std::fs::create_dir_all(&left_sub).unwrap();
        std::fs::create_dir_all(&right_sub).unwrap();
        let mut harness = build_harness(&root, &left, &right);
        harness.step();

        let back = harness.state().keymap.hint(Command::Back);
        let forward = harness.state().keymap.hint(Command::Forward);
        let path = |harness: &egui_kittest::Harness<'static, App>, panel: usize| {
            harness.state().panels[panel].active_tab().path.clone()
        };
        let disabled = |harness: &egui_kittest::Harness<'static, App>, label: &str| {
            harness
                .get_by_role_and_label(egui::Role::Button, label)
                .accesskit_node()
                .is_disabled()
        };
        let click = |harness: &mut egui_kittest::Harness<'static, App>, label: &str| {
            harness
                .get_by_role_and_label(egui::Role::Button, label)
                .click();
            harness.step();
            harness.step();
        };

        // 沒有歷程時兩顆都停用。
        assert!(disabled(&harness, &back));
        assert!(disabled(&harness, &forward));

        // 只有右面板有歷程：啟用狀態與動作都跟著作用中面板。
        harness.state_mut().navigate_panel(RIGHT, &right_sub);
        harness.state_mut().active = LEFT;
        harness.step();
        assert!(disabled(&harness, &back));
        harness.state_mut().active = RIGHT;
        harness.step();
        assert!(!disabled(&harness, &back));

        harness.state_mut().navigate_panel(LEFT, &left_sub);
        harness.state_mut().active = RIGHT;
        harness.step();
        click(&mut harness, &back);
        assert_eq!(path(&harness, RIGHT), right);
        assert_eq!(path(&harness, LEFT), left_sub);
        assert!(disabled(&harness, &back));

        click(&mut harness, &forward);
        assert_eq!(path(&harness, RIGHT), right_sub);
        assert!(disabled(&harness, &forward));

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

        // 預設不顯示 ×：點同一位置只切換分頁。
        let rect = first_tab_rect(&harness);
        click(
            &mut harness,
            egui::pos2(rect.right() - 16.0, rect.center().y),
            egui::PointerButton::Primary,
        );
        assert_eq!(tab_count(&harness), 2);

        // 不顯示 × 時中鍵仍可關閉。
        click(&mut harness, rect.center(), egui::PointerButton::Middle);
        assert_eq!(tab_count(&harness), 1);

        // 開啟設定後，點分頁內的 × 關閉該分頁。
        harness.state_mut().prefs.show_tab_close = true;
        harness.state_mut().new_tab_panel(LEFT, true, None);
        harness.step();
        assert_eq!(tab_count(&harness), 2);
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

    #[test]
    fn thumbnail_cards_support_click_select_menu_and_open() {
        use egui_kittest::kittest::NodeT;

        let root = temp_root("thumb_cards");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(left.join("docs")).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("a.txt"), b"a").unwrap();
        std::fs::write(left.join("b.txt"), b"b").unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness
            .state_mut()
            .set_panel_view_mode(LEFT, ViewMode::Thumbnails);
        for _ in 0..3 {
            harness.step();
        }
        let cursor_name = |h: &egui_kittest::Harness<'static, App>| {
            let tab = h.state().panels[LEFT].active_tab();
            tab.entries[tab.cursor].name.clone()
        };
        let has_button = |h: &egui_kittest::Harness<'static, App>, prefix: &str| {
            h.get_all_by_role(egui::Role::Button).any(|n| {
                n.accesskit_node()
                    .label()
                    .is_some_and(|l| l.starts_with(prefix))
            })
        };

        // 點擊移動游標；Ctrl／Cmd 點擊切換選取。
        harness.get_by_label("a.txt").click();
        harness.step();
        harness.step();
        assert_eq!(cursor_name(&harness), "a.txt");
        harness
            .get_by_label("b.txt")
            .click_modifiers(egui::Modifiers::COMMAND);
        harness.step();
        harness.step();
        let selected = &harness.state().panels[LEFT].active_tab().selected;
        assert!(selected.contains(&left.join("b.txt")));
        assert!(harness.state().inline_rename.is_none());

        // 卡片右鍵：檔案選單。
        assert!(!has_button(&harness, "Open with default app"));
        harness.get_by_label("a.txt").click_secondary();
        harness.step();
        harness.step();
        assert_eq!(cursor_name(&harness), "a.txt");
        assert!(has_button(&harness, "Open with default app"));
        harness.key_press(Key::Escape);
        harness.step();
        harness.step();
        assert!(!has_button(&harness, "Open with default app"));

        // 卡片下方空白處右鍵：背景選單。
        let pos = harness.get_by_label("a.txt").rect().center() + egui::vec2(0.0, 220.0);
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
        assert!(has_button(&harness, "New"));
        assert!(!has_button(&harness, "Open with default app"));
        harness.key_press(Key::Escape);
        harness.step();
        harness.step();

        // 雙擊開啟資料夾。kittest 每個事件推進 0.25 秒，需放寬雙擊時限；
        // 先空跑幾幀，避免與前面的點擊合計成三連擊。
        harness
            .ctx
            .options_mut(|o| o.input_options.max_double_click_delay = 1.0);
        for _ in 0..10 {
            harness.step();
        }
        let docs = harness.get_by_label("docs").rect().center();
        harness.event(egui::Event::PointerMoved(docs));
        for _ in 0..2 {
            for pressed in [true, false] {
                harness.event(egui::Event::PointerButton {
                    pos: docs,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            harness.step();
        }
        for _ in 0..3 {
            harness.step();
        }
        assert_eq!(
            harness.state().panels[LEFT].active_tab().path,
            left.join("docs")
        );

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn recycle_job_ui_shows_work_ratio_and_cancel_sets_flag() {
        let root = temp_root("recycle_work_ratio_ui");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        let mut harness = build_harness(&root, &left, &right);
        harness.step();

        let (_tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        harness.state_mut().job = Some(BackgroundJob {
            kind: JobKind::Recycle,
            channel: JobChannel::Other(rx),
            cancel: Arc::clone(&cancel),
            pause_gate: Arc::new(PauseGate::new(false)),
            progress: JobProgress {
                phase: "Recycling".into(),
                current: "HugeFolder".into(),
                items_done: 0,
                items_total: 1,
                bytes_done: 0,
                bytes_total: 0,
                work_ratio: Some(0.45),
            },
            clear_cut_on_success: false,
            started: Instant::now(),
            paused_accum: Duration::ZERO,
            paused_since: None,
        });
        harness.step();
        harness.step();

        // 單一大型資料夾進行中時，進度條應顯示細部百分比；按下 Cancel 立刻設旗標。
        harness.get_by_label("0/1 items (45%)");
        harness
            .get_by_role_and_label(egui::Role::Button, "Cancel")
            .click();
        harness.step();
        assert!(cancel.load(Ordering::Relaxed));

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn typing_smb_url_with_user_opens_prefilled_smb_remote_dialog() {
        let root = temp_root("smb_url_prompt");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        let mut harness = build_harness(&root, &left, &right);
        harness.step();

        harness.state_mut().apply_action(Action::NavigateText {
            panel: LEFT,
            text: "smb://WORKGROUP;alice@192.168.1.10/docs/projects".to_string(),
        });
        for _ in 0..40 {
            harness.step();
            if matches!(harness.state().modal, Some(Modal::RemoteManager(_))) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }

        match &harness.state().modal {
            Some(Modal::RemoteManager(dialog)) => {
                assert_eq!(dialog.panel, LEFT);
                assert_eq!(dialog.draft.protocol, RemoteProtocol::Smb);
                assert_eq!(dialog.draft.host, "192.168.1.10");
                assert_eq!(dialog.draft.port, 445);
                assert_eq!(dialog.port_input, "445");
                assert_eq!(dialog.draft.username, r"WORKGROUP\alice");
                assert_eq!(dialog.draft.remote_dir, "/docs/projects");
                assert!(dialog.error.is_some());
            }
            _ => panic!("expected RemoteManager dialog pre-filled for SMB credentials"),
        }

        // 確認對話框標題與 SMB 按鈕可正常繪製（不缺字、不 panic）。
        harness.step();
        harness.get_by_role_and_label(egui::Role::Button, "Connect");
        harness.get_by_role_and_label(egui::Role::Button, "Save");

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn native_smb_mount_event_navigates_panel_and_closes_dialog() {
        let root = temp_root("smb_native_mounted");
        let left = root.join("left");
        let right = root.join("right");
        let mounted = root.join("gvfs_share");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::create_dir_all(&mounted).unwrap();
        std::fs::write(mounted.join("share_note.txt"), b"from smb").unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        harness.key_press_modifiers(egui::Modifiers::CTRL, Key::F);
        harness.step();
        assert!(matches!(
            harness.state().modal,
            Some(Modal::RemoteManager(_))
        ));

        let (tx, rx) = mpsc::channel();
        tx.send(RemoteTaskEvent::NativeSmbMounted {
            panel: LEFT,
            local_path: mounted.clone(),
            display_url: "smb://192.168.1.10/docs".to_string(),
        })
        .unwrap();
        harness
            .state_mut()
            .remote_tasks
            .push(PendingRemoteTask { receiver: rx });
        harness.step();
        harness.step();

        assert!(harness.state().modal.is_none());
        assert_eq!(
            path_key(&harness.state().panels[LEFT].active_tab().path),
            path_key(&mounted)
        );
        assert!(harness.state().status.contains("(native)"));
        assert!(
            harness.state().panels[LEFT]
                .active_tab()
                .entries
                .iter()
                .any(|e| e.name == "share_note.txt")
        );

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn drive_menu_switches_drive_of_its_own_panel() {
        let root = temp_root("drive_menu");
        let first = root.join("first");
        let nested = first.join("nested");
        let second = root.join("second");
        std::fs::create_dir_all(nested.join("sub")).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        let mut harness = build_harness(&root, &nested.join("sub"), &nested.join("sub"));
        harness.state_mut().drives = [&first, &nested, &second]
            .map(|dir| DriveInfo {
                root: dir.to_string_lossy().into_owned(),
                kind: "Fixed",
                free_bytes: None,
                total_bytes: None,
            })
            .into();
        harness.step();

        // 巢狀掛載點取最內層的磁碟機。
        let app = harness.state();
        let current = panel_ui::current_drive(&app.drives, &nested.join("sub")).unwrap();
        assert_eq!(Path::new(&current.root), nested);

        // 沒有整排按鈕，作用中為左面板時也能直接操作右面板。
        assert_eq!(harness.state().active, LEFT);
        let hint = harness.state().keymap.hint(Command::DrivesRight);
        let item = |dir: &Path| format!("{} (Fixed)", dir.display());
        // 寬度足夠時路徑接在下拉按鈕右側，不另占一列。
        let button = harness.get_by_label(&hint).rect();
        let path = harness.state().panels[RIGHT].active_tab().display_path();
        let on_same_row = harness.query_all_by_label(&path).any(|n| {
            n.rect().left() > button.right() && n.rect().y_range().contains(button.center().y)
        });
        assert!(on_same_row);
        assert!(harness.query_by_label(&item(&second)).is_none());
        harness
            .get_by_role_and_label(egui::Role::Button, &hint)
            .click();
        harness.step();
        harness.step();
        // 選單列出所有磁碟機。
        for dir in [&first, &nested, &second] {
            harness.get_by_label(&item(dir));
        }
        harness.get_by_label(&item(&second)).click();
        harness.step();
        harness.step();
        let app = harness.state();
        assert_eq!(app.panels[RIGHT].active_tab().path, second);
        assert_eq!(app.panels[LEFT].active_tab().path, nested.join("sub"));
        assert_eq!(app.active, RIGHT);
        // 選完後選單關閉。
        assert!(harness.query_by_label(&item(&first)).is_none());

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn drive_bar_formats_gvfs_smb_mount_with_short_server_share_label() {
        let root = temp_root("gvfs_drive_label");
        let mut harness = build_harness(&root, &root, &root);
        harness.state_mut().prefs.show_drive_bar = true;
        harness.step();
        let (tx, rx) = mpsc::channel();
        harness.state_mut().drive_watcher = Some(rx);
        tx.send(vec![
            DriveInfo {
                root: "/".to_string(),
                kind: "Fixed",
                free_bytes: None,
                total_bytes: None,
            },
            DriveInfo {
                root: "/run/user/1000/gvfs/smb-share:server=192.168.1.10,share=docs/".to_string(),
                kind: "Network",
                free_bytes: None,
                total_bytes: None,
            },
        ])
        .unwrap();
        harness.step();
        assert_eq!(harness.query_all_by_label("192.168.1.10/docs").count(), 2);

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn click_column_headers_sorts_and_toggles_order() {
        let root = temp_root("header_sort_click");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();

        let now = std::time::SystemTime::now();
        let older = now - std::time::Duration::from_secs(3600);
        let middle = now - std::time::Duration::from_secs(1800);

        let write_timed = |path: &Path, content: &str, mtime: std::time::SystemTime| {
            std::fs::write(path, content).unwrap();
            let f = std::fs::File::options().write(true).open(path).unwrap();
            f.set_modified(mtime).unwrap();
        };
        // 名稱：alpha.z < beta.a < gamma.m
        // 大小：beta.a (1) < gamma.m (3) < alpha.z (6)
        // 日期：gamma.m (older) < alpha.z (middle) < beta.a (now)
        // 副檔名：beta.a (a) < gamma.m (m) < alpha.z (z)
        write_timed(&left.join("alpha.z"), "123456", middle);
        write_timed(&left.join("beta.a"), "1", now);
        write_timed(&left.join("gamma.m"), "123", older);

        let mut harness = build_harness(&root, &left, &right);
        for _ in 0..4 {
            harness.step();
        }
        let header_rect = |h: &egui_kittest::Harness<'static, App>, panel: usize, label: &str| {
            let rects = h.query_all_by_label_contains(label).map(|n| n.rect());
            if panel == LEFT {
                rects.min_by(|a, b| a.min.x.total_cmp(&b.min.x)).unwrap()
            } else {
                rects.max_by(|a, b| a.min.x.total_cmp(&b.min.x)).unwrap()
            }
        };
        let click = |h: &mut egui_kittest::Harness<'static, App>, pos: egui::Pos2| {
            h.event(egui::Event::PointerMoved(pos));
            h.step();
            h.event(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: Default::default(),
            });
            h.step();
            h.event(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Default::default(),
            });
            h.step();
            h.step();
        };
        let left_files = |h: &egui_kittest::Harness<'static, App>| -> Vec<String> {
            h.state().panels[LEFT]
                .active_tab()
                .entries
                .iter()
                .filter(|e| !e.is_parent())
                .map(|e| e.name.clone())
                .collect()
        };

        // 預設依名稱升冪排序。
        assert_eq!(left_files(&harness), vec!["alpha.z", "beta.a", "gamma.m"]);

        // 1. 點 Name 欄右側空白處（整格可點），應切換為名稱降冪。
        let name_rect = header_rect(&harness, LEFT, "Name");
        assert!(name_rect.width() > 100.0, "Name 標題格應覆蓋整欄寬度");
        click(
            &mut harness,
            egui::pos2(name_rect.max.x - 12.0, name_rect.center().y),
        );
        assert_eq!(
            harness.state().panels[LEFT].active_tab().sort_column,
            SortColumn::Name
        );
        assert_eq!(
            harness.state().panels[LEFT].active_tab().sort_order,
            SortOrder::Descending
        );
        assert_eq!(left_files(&harness), vec!["gamma.m", "beta.a", "alpha.z"]);

        // 再點 Name 欄中央，切回升冪。
        click(&mut harness, name_rect.center());
        assert_eq!(
            harness.state().panels[LEFT].active_tab().sort_order,
            SortOrder::Ascending
        );
        assert_eq!(left_files(&harness), vec!["alpha.z", "beta.a", "gamma.m"]);

        // 2. 點 Size 欄右側空白處，預設降冪（大檔優先），再點一次切回升冪。
        let size_rect = header_rect(&harness, LEFT, "Size");
        assert!(size_rect.width() >= 70.0, "Size 標題格應覆蓋整欄寬度");
        click(
            &mut harness,
            egui::pos2(size_rect.max.x - 10.0, size_rect.center().y),
        );
        assert_eq!(
            harness.state().panels[LEFT].active_tab().sort_column,
            SortColumn::Size
        );
        assert_eq!(
            harness.state().panels[LEFT].active_tab().sort_order,
            SortOrder::Descending
        );
        assert_eq!(left_files(&harness), vec!["alpha.z", "gamma.m", "beta.a"]);

        click(&mut harness, size_rect.center());
        assert_eq!(
            harness.state().panels[LEFT].active_tab().sort_order,
            SortOrder::Ascending
        );
        assert_eq!(left_files(&harness), vec!["beta.a", "gamma.m", "alpha.z"]);

        // 3. 點 Date 欄右側空白處，預設降冪（最新優先），再點一次切回升冪。
        let date_rect = header_rect(&harness, LEFT, "Date");
        assert!(date_rect.width() >= 100.0, "Date 標題格應覆蓋整欄寬度");
        click(
            &mut harness,
            egui::pos2(date_rect.max.x - 12.0, date_rect.center().y),
        );
        assert_eq!(
            harness.state().panels[LEFT].active_tab().sort_column,
            SortColumn::Date
        );
        assert_eq!(
            harness.state().panels[LEFT].active_tab().sort_order,
            SortOrder::Descending
        );
        assert_eq!(left_files(&harness), vec!["beta.a", "alpha.z", "gamma.m"]);

        click(&mut harness, date_rect.center());
        assert_eq!(
            harness.state().panels[LEFT].active_tab().sort_order,
            SortOrder::Ascending
        );
        assert_eq!(left_files(&harness), vec!["gamma.m", "alpha.z", "beta.a"]);

        // 4. 點 Ext 欄中央，應依副檔名升冪。
        let ext_rect = header_rect(&harness, LEFT, "Ext");
        click(&mut harness, ext_rect.center());
        assert_eq!(
            harness.state().panels[LEFT].active_tab().sort_column,
            SortColumn::Ext
        );
        assert_eq!(
            harness.state().panels[LEFT].active_tab().sort_order,
            SortOrder::Ascending
        );
        assert_eq!(left_files(&harness), vec!["beta.a", "gamma.m", "alpha.z"]);

        // 5. 空目錄（右面板）點 Date 表頭下緣仍能排序，不會被空白區遮擋，且不影響左面板。
        let right_date_rect = header_rect(&harness, RIGHT, "Date");
        click(
            &mut harness,
            egui::pos2(right_date_rect.center().x, right_date_rect.max.y - 1.0),
        );
        assert_eq!(harness.state().active, RIGHT);
        assert_eq!(
            harness.state().panels[RIGHT].active_tab().sort_column,
            SortColumn::Date
        );
        assert_eq!(
            harness.state().panels[LEFT].active_tab().sort_column,
            SortColumn::Ext
        );

        // 6. 拖曳左面板欄位分隔線調整寬度，不應誤觸發排序。
        let size_before_drag = header_rect(&harness, LEFT, "Size");
        drag_horizontally(
            &mut harness,
            egui::pos2(size_before_drag.min.x - 3.0, size_before_drag.center().y),
            40.0,
        );
        assert_eq!(
            harness.state().panels[LEFT].active_tab().sort_column,
            SortColumn::Ext
        );

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn wave_a_shift_range_page_step_thumbnail_arrows_and_left_click_clear() {
        let root = temp_root("wave_a");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        for i in 1..=35 {
            std::fs::write(left.join(format!("f{i:02}.txt")), b"x").unwrap();
        }
        let startup = StartupPaths {
            left: Some(left.clone()),
            right: Some(right.clone()),
        };
        let cfg = root.join("rscommander.ini");

        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1000.0, 560.0))
            .build_eframe(move |cc| {
                let mut app = App::new_with_config(&cc.egui_ctx, startup, Some(cfg));
                app.drives = vec![DriveInfo {
                    root: left.to_string_lossy().into_owned(),
                    kind: "Fixed",
                    free_bytes: None,
                    total_bytes: None,
                }];
                app
            });
        harness.step();
        harness.step();

        // 1. PageDown 依實際可視列數移動（560px 視窗高度扣除工具列/標題/底部列，可視列數小於 20）。
        let page_step = harness.state().panel_page_step[LEFT];
        assert!(
            page_step > 0 && page_step < 20,
            "560px 視窗的可視列數應小於 20，實得 {page_step}"
        );
        let start_cursor = harness.state().panels[LEFT].active_tab().cursor;
        harness.key_press(Key::PageDown);
        harness.step();
        assert_eq!(
            harness.state().panels[LEFT].active_tab().cursor,
            start_cursor + page_step
        );
        harness.key_press(Key::Home);
        harness.step();
        assert_eq!(harness.state().panels[LEFT].active_tab().cursor, 0);

        // 2. Shift+ArrowDown 連續區間選取與往回縮減。
        harness.key_press(Key::ArrowDown); // 移到 f01.txt (idx=1)
        harness.step();
        harness.key_press_modifiers(egui::Modifiers::SHIFT, Key::ArrowDown);
        harness.step();
        harness.key_press_modifiers(egui::Modifiers::SHIFT, Key::ArrowDown);
        harness.step();
        let selected_names = |h: &egui_kittest::Harness<'static, App>| -> Vec<String> {
            let tab = h.state().panels[LEFT].active_tab();
            tab.entries
                .iter()
                .filter(|e| tab.selected.contains(&e.path))
                .map(|e| e.name.clone())
                .collect()
        };
        assert_eq!(
            selected_names(&harness),
            vec!["f01.txt", "f02.txt", "f03.txt"]
        );
        // 往回按 Shift+ArrowUp 應縮減區間。
        harness.key_press_modifiers(egui::Modifiers::SHIFT, Key::ArrowUp);
        harness.step();
        assert_eq!(selected_names(&harness), vec!["f01.txt", "f02.txt"]);

        // 3. 左鍵單擊預設不清除多選（TC 風格），開啟 left_click_clears_selection 後清除。
        harness.state_mut().apply_action(Action::RowClicked {
            panel: LEFT,
            idx: 5,
            on_name_col: false,
        });
        assert_eq!(
            harness.state().panels[LEFT].active_tab().selected.len(),
            2,
            "預設 TC 模式左鍵單擊應保留既有選取"
        );
        harness.state_mut().prefs.left_click_clears_selection = true;
        harness.state_mut().apply_action(Action::RowClicked {
            panel: LEFT,
            idx: 6,
            on_name_col: false,
        });
        assert!(
            harness.state().panels[LEFT]
                .active_tab()
                .selected
                .is_empty(),
            "開啟 left_click_clears_selection 後左鍵單擊應清除多選"
        );

        // 4. 切換至縮圖檢視，驗證 Left/Right 移 1 格、Down/Up 移 cols 格與 Shift 區間選取。
        harness
            .state_mut()
            .set_panel_view_mode(LEFT, ViewMode::Thumbnails);
        harness.step();
        harness.step();
        let cols = harness.state().panel_grid_cols[LEFT];
        assert!(
            cols >= 2,
            "1000px 寬視窗半邊應至少容納 2 欄縮圖，實得 {cols}"
        );
        harness.key_press(Key::Home);
        harness.step();
        assert_eq!(harness.state().panels[LEFT].active_tab().cursor, 0);
        harness.key_press(Key::ArrowRight);
        harness.step();
        assert_eq!(harness.state().panels[LEFT].active_tab().cursor, 1);
        harness.key_press(Key::ArrowDown);
        harness.step();
        assert_eq!(harness.state().panels[LEFT].active_tab().cursor, 1 + cols);
        harness.key_press(Key::ArrowLeft);
        harness.step();
        assert_eq!(harness.state().panels[LEFT].active_tab().cursor, cols);
        harness.key_press_modifiers(egui::Modifiers::SHIFT, Key::ArrowRight);
        harness.step();
        assert_eq!(harness.state().panels[LEFT].active_tab().cursor, cols + 1);
        assert_eq!(harness.state().panels[LEFT].active_tab().selected.len(), 2);

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn wave_b_sync_root_hidden_invert_and_cmdline_completion() {
        let root = temp_root("wave_b");
        let left = root.join("left");
        let sub = left.join("sub folder");
        let right = root.join("right");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("alpha.txt"), b"a").unwrap();
        std::fs::write(left.join("alpine.txt"), b"b").unwrap();
        std::fs::write(left.join("beta.txt"), b"c").unwrap();
        // 隱藏檔（Unix 用點開頭；Windows 另外加上 FILE_ATTRIBUTE_HIDDEN）
        let hidden = left.join(".secret");
        std::fs::write(&hidden, b"h").unwrap();
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            let wide: Vec<u16> = hidden
                .as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            unsafe extern "system" {
                fn SetFileAttributesW(lpFileName: *const u16, dwFileAttributes: u32) -> i32;
            }
            unsafe {
                SetFileAttributesW(wide.as_ptr(), 0x2);
            }
        }

        // 1. 純函式 Tab 路徑補全：資料夾優先且自動加引號，再依序列出符合前綴的檔案。
        let dir_cands = complete_cmdline_candidates("cd sub", &left);
        assert_eq!(dir_cands.len(), 1);
        assert!(dir_cands[0].starts_with("cd \"sub folder"));
        let file_cands = complete_cmdline_candidates("cat alp", &left);
        assert_eq!(file_cands, vec!["cat alpha.txt", "cat alpine.txt"]);

        let mut harness = build_harness(&root, &left, &right);
        harness.step();

        // 2. ToggleShowHidden（Ctrl+H）切換隱藏檔顯示。
        let has_secret = |h: &egui_kittest::Harness<'static, App>| {
            h.state().panels[LEFT]
                .active_tab()
                .entries
                .iter()
                .any(|e| e.name == ".secret")
        };
        assert!(has_secret(&harness), "預設應顯示隱藏檔");
        harness.key_press_modifiers(egui::Modifiers::CTRL, Key::H);
        harness.step();
        assert!(!harness.state().show_hidden);
        assert!(!has_secret(&harness));
        harness.key_press_modifiers(egui::Modifiers::CTRL, Key::H);
        harness.step();
        assert!(harness.state().show_hidden);
        assert!(has_secret(&harness));

        // 3. InvertSelection（Ctrl+I）反選。
        let alpha_idx = harness.state().panels[LEFT]
            .active_tab()
            .entries
            .iter()
            .position(|e| e.name == "alpha.txt")
            .unwrap();
        harness.state_mut().panels[LEFT]
            .active_tab_mut()
            .toggle_select(alpha_idx);
        let total_selectable = harness.state().panels[LEFT]
            .active_tab()
            .entries
            .iter()
            .filter(|e| e.is_selectable())
            .count();
        harness.key_press_modifiers(egui::Modifiers::CTRL, Key::I);
        harness.step();
        assert_eq!(
            harness.state().panels[LEFT].active_tab().selected_count(),
            total_selectable - 1
        );

        // 4. Ctrl+Enter 與 Ctrl+Shift+Enter 插入檔名／完整路徑到命令列。
        harness.state_mut().panels[LEFT]
            .active_tab_mut()
            .set_cursor(alpha_idx);
        harness.key_press_modifiers(egui::Modifiers::CTRL, Key::Enter);
        harness.step();
        assert_eq!(harness.state().cmdline, "alpha.txt ");
        harness.state_mut().cmdline.clear();
        let sub_idx = harness.state().panels[LEFT]
            .active_tab()
            .entries
            .iter()
            .position(|e| e.name == "sub folder")
            .unwrap();
        harness.state_mut().panels[LEFT]
            .active_tab_mut()
            .set_cursor(sub_idx);
        harness.key_press_modifiers(egui::Modifiers::CTRL | egui::Modifiers::SHIFT, Key::Enter);
        harness.step();
        assert!(harness.state().cmdline.starts_with('"'));
        assert!(harness.state().cmdline.contains("sub folder"));

        // 5. Ctrl+Right 將游標資料夾開到右面板；Ctrl+E 使對面面板同目錄；Ctrl+\ 回根目錄。
        harness.key_press_modifiers(egui::Modifiers::CTRL, Key::ArrowRight);
        harness.step();
        assert_eq!(
            path_key(&harness.state().panels[RIGHT].active_tab().path),
            path_key(&sub)
        );
        harness.key_press_modifiers(egui::Modifiers::CTRL, Key::E);
        harness.step();
        assert_eq!(
            path_key(&harness.state().panels[RIGHT].active_tab().path),
            path_key(&left)
        );
        harness.key_press_modifiers(egui::Modifiers::CTRL, Key::Backslash);
        harness.step();
        let expected_root = left.ancestors().last().unwrap().to_path_buf();
        assert_eq!(
            path_key(&harness.state().panels[LEFT].active_tab().path),
            path_key(&expected_root)
        );

        // 6. 命令列循環 Tab 補全。
        harness.state_mut().navigate_panel(LEFT, &left);
        harness.state_mut().cmdline = "cat alp".to_string();
        harness.state_mut().complete_command_line(false);
        assert_eq!(harness.state().cmdline, "cat alpha.txt");
        harness.state_mut().complete_command_line(false);
        assert_eq!(harness.state().cmdline, "cat alpine.txt");
        harness.state_mut().complete_command_line(true);
        assert_eq!(harness.state().cmdline, "cat alpha.txt");

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn wave_c_breadcrumb_column_width_persist_and_live_quick_filter() {
        use egui_kittest::kittest::NodeT;
        let root = temp_root("wave_c");
        let deep = root.join("alpha_dir").join("beta_dir");
        let right = root.join("right");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(deep.join("report_2026.pdf"), b"r").unwrap();
        std::fs::write(deep.join("notes.txt"), b"n").unwrap();
        std::fs::write(deep.join("main.rs"), b"m").unwrap();

        let mut harness = build_harness(&root, &deep, &right);
        harness.state_mut().drives = vec![DriveInfo {
            root: root.to_string_lossy().into_owned(),
            kind: "Fixed",
            free_bytes: None,
            total_bytes: None,
        }];
        harness.step();
        harness.step();

        // 1. 麵包屑區段拆解與點擊上層目錄區段直接切換。
        let segs = panel_ui::breadcrumb_segments(harness.state().panels[LEFT].active_tab());
        assert!(segs.iter().any(|s| s.label == "alpha_dir"));
        assert!(segs.iter().any(|s| s.label == "beta_dir"));

        // 2. 即時快速篩選列（Ctrl+S）：非阻斷、不開啟 Modal、即時輸入即過濾、Esc 清除並關閉。
        harness.key_press_modifiers(egui::Modifiers::CTRL, Key::S);
        harness.step();
        harness.step();
        assert!(
            harness.state().modal.is_none(),
            "Ctrl+S 應開啟非阻斷快速篩選列而非 Modal"
        );
        assert!(harness.state().quick_filter_open[LEFT]);
        harness.event(egui::Event::Text("rep".to_string()));
        harness.step();
        harness.step();
        let visible_files: Vec<String> = harness.state().panels[LEFT]
            .active_tab()
            .entries
            .iter()
            .filter(|e| !e.is_dir())
            .map(|e| e.name.clone())
            .collect();
        assert_eq!(visible_files, vec!["report_2026.pdf"]);
        harness.key_press(Key::Escape);
        harness.step();
        harness.step();
        assert!(!harness.state().quick_filter_open[LEFT]);
        assert!(harness.state().panels[LEFT].active_tab().filter.is_empty());
        assert_eq!(
            harness.state().panels[LEFT]
                .active_tab()
                .entries
                .iter()
                .filter(|e| !e.is_dir())
                .count(),
            3
        );

        // 3. 點擊麵包屑上層區段 `alpha_dir` 應直接切換到該目錄。
        harness
            .get_by_role_and_label(egui::Role::Button, "alpha_dir")
            .click();
        harness.step();
        harness.step();
        assert_eq!(
            path_key(&harness.state().panels[LEFT].active_tab().path),
            path_key(&root.join("alpha_dir"))
        );

        // 4. 拖曳表頭分隔線調整欄寬後持久化至 rscommander.ini。
        let size_before = harness.state().prefs.col_width_size;
        let size_header = harness
            .get_all_by_role(egui::Role::Button)
            .find(|n| {
                n.accesskit_node()
                    .label()
                    .is_some_and(|l| l == "Size" || l.starts_with("Size "))
                    && n.rect().center().x < 600.0
            })
            .expect("left Size header")
            .rect();
        // Size 與 Date 之間的分隔線在 size_header.max.x 附近，向右拖曳加寬 Size 欄。
        drag_horizontally(
            &mut harness,
            egui::pos2(size_header.max.x + 2.0, size_header.center().y),
            36.0,
        );
        harness.step();
        harness.step();
        let size_after = harness.state().prefs.col_width_size;
        assert!(
            (size_after - size_before).abs() >= 10.0,
            "拖曳 Size 欄右緣後欄寬應改變：before={size_before}, after={size_after}"
        );
        let cfg_text = std::fs::read_to_string(root.join("test.ini")).unwrap();
        let loaded = Config::parse(&cfg_text);
        assert_eq!(loaded.col_width_size, size_after);

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn wave_d_dir_sizes_locked_reopen_middle_click_and_branch_view() {
        let root = temp_root("wave_d");
        let left = root.join("left");
        let dir_small = left.join("dir_small");
        let dir_big = left.join("dir_big");
        let nested = dir_big.join("nested");
        let right = root.join("right");
        std::fs::create_dir_all(&dir_small).unwrap();
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("root.txt"), b"r").unwrap();
        std::fs::write(dir_small.join("s.bin"), vec![1u8; 50]).unwrap();
        std::fs::write(nested.join("b.bin"), vec![2u8; 500]).unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();

        // 1. Alt+Shift+Enter 背景計算全部資料夾大小並顯示於 Size 欄，且能依大小排序。
        harness.key_press_modifiers(egui::Modifiers::ALT | egui::Modifiers::SHIFT, Key::Enter);
        for _ in 0..40 {
            harness.step();
            if harness.state().panels[LEFT].active_tab().dir_sizes.len() == 2 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            harness.state().panels[LEFT]
                .active_tab()
                .dir_sizes
                .get(&dir_small)
                .copied(),
            Some(50)
        );
        assert_eq!(
            harness.state().panels[LEFT]
                .active_tab()
                .dir_sizes
                .get(&dir_big)
                .copied(),
            Some(500)
        );
        // 依 Size 降冪排序，dir_big 應排在 dir_small 前面。
        harness.state_mut().sort_active(SortColumn::Size);
        let dir_order: Vec<String> = harness.state().panels[LEFT]
            .active_tab()
            .entries
            .iter()
            .filter(|e| e.is_dir() && !e.is_parent())
            .map(|e| e.name.clone())
            .collect();
        assert_eq!(dir_order, vec!["dir_big", "dir_small"]);

        // 2. 中鍵點擊資料夾在背景開新分頁；鎖定分頁不可關閉；關閉未鎖定分頁後可還原。
        let dir_small_idx = harness.state().panels[LEFT]
            .active_tab()
            .entries
            .iter()
            .position(|e| e.name == "dir_small")
            .unwrap();
        harness.state_mut().apply_action(Action::MiddleClickRow {
            panel: LEFT,
            idx: dir_small_idx,
        });
        assert_eq!(harness.state().panels[LEFT].tabs.len(), 2);
        assert_eq!(harness.state().panels[LEFT].active, 0, "中鍵應在背景開分頁");
        assert_eq!(
            path_key(&harness.state().panels[LEFT].tabs[1].path),
            path_key(&dir_small)
        );

        // 鎖定分頁 1，嘗試關閉應被阻擋並顯示錯誤。
        harness.state_mut().toggle_lock_tab(LEFT, 1);
        assert!(harness.state().panels[LEFT].tabs[1].locked);
        harness.state_mut().close_tab_panel(LEFT, 1);
        assert_eq!(
            harness.state().panels[LEFT].tabs.len(),
            2,
            "鎖定分頁不可關閉"
        );

        // 解鎖後關閉，再以 ReopenClosedTab 還原。
        harness.state_mut().toggle_lock_tab(LEFT, 1);
        harness.state_mut().close_tab_panel(LEFT, 1);
        assert_eq!(harness.state().panels[LEFT].tabs.len(), 1);
        assert!(harness.state().panels[LEFT].can_reopen_closed_tab());
        harness.state_mut().reopen_closed_tab(LEFT);
        assert_eq!(harness.state().panels[LEFT].tabs.len(), 2);
        assert_eq!(
            path_key(&harness.state().panels[LEFT].active_tab().path),
            path_key(&dir_small)
        );
        // 切回原分頁 0。
        harness.state_mut().panels[LEFT].set_active(0);

        // 3. Ctrl+B Branch View 攤平列出所有子目錄檔案，再按 Ctrl+B 關閉。
        harness.key_press_modifiers(egui::Modifiers::CTRL, Key::B);
        for _ in 0..40 {
            harness.step();
            if harness.state().panels[LEFT].active_tab().in_branch_view() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(harness.state().panels[LEFT].active_tab().in_branch_view());
        let branch_files: Vec<String> = harness.state().panels[LEFT]
            .active_tab()
            .entries
            .iter()
            .map(|e| e.name.replace('\\', "/"))
            .collect();
        assert!(branch_files.contains(&"root.txt".to_string()));
        assert!(branch_files.contains(&"dir_small/s.bin".to_string()));
        assert!(branch_files.contains(&"dir_big/nested/b.bin".to_string()));

        // 再按 Ctrl+B 退出 Branch View。
        harness.key_press_modifiers(egui::Modifiers::CTRL, Key::B);
        harness.step();
        assert!(!harness.state().panels[LEFT].active_tab().in_branch_view());

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 系統拖放吃掉左鍵放開事件後，egui 不可停留在按住狀態，否則之後的點擊與拖曳都會失效。
    #[test]
    fn releases_pointer_after_os_drag() {
        let root = temp_root("os_drag_release");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("drag_a.txt"), b"a").unwrap();
        let mut harness = build_harness(&root, &left, &right);
        harness.step();

        let from = harness.get_by_label("drag_a").rect().center();
        let ctx = harness.ctx.clone();
        for _ in 0..2 {
            harness.event(egui::Event::PointerMoved(from));
            harness.step();
            harness.event(egui::Event::PointerButton {
                pos: from,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            });
            harness.step();
            harness.event(egui::Event::PointerMoved(from + egui::vec2(60.0, 0.0)));
            harness.step();
            assert!(egui::DragAndDrop::has_payload_of_type::<FileDragPayload>(
                &ctx
            ));

            egui::DragAndDrop::clear_payload(&ctx);
            harness.state_mut().release_pointer = true;
            let mut input = egui::RawInput::default();
            eframe::App::raw_input_hook(harness.state_mut(), &ctx, &mut input);
            for event in input.events {
                harness.event(event);
            }
            harness.step();
            assert!(!ctx.input(|i| i.pointer.any_down()));
            assert!(!harness.state().release_pointer);
        }

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn wave_e_drag_and_drop_internal_and_external() {
        let root = temp_root("wave_e");
        let left = root.join("left");
        let sub = left.join("sub");
        let right = root.join("right");
        let ext_dir = root.join("external");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::create_dir_all(&ext_dir).unwrap();
        let src_a = left.join("drag_a.txt");
        let ext_file = ext_dir.join("from_os.txt");
        std::fs::write(&src_a, b"hello drag").unwrap();
        std::fs::write(&ext_file, b"from os").unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.state_mut().prefs.confirm_transfer = false;
        harness.step();
        harness.step();

        // 1. 應用程式內拖曳：從左面板 `drag_a.txt` 拖到右面板區域，無修飾鍵為複製。
        let from = harness.get_by_label("drag_a").rect().center();
        let to = egui::pos2(950.0, 320.0);
        harness.event(egui::Event::PointerMoved(from));
        harness.step();
        harness.event(egui::Event::PointerButton {
            pos: from,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        harness.step();
        for k in 1..=8 {
            let t = k as f32 / 8.0;
            harness.event(egui::Event::PointerMoved(from.lerp(to, t)));
            harness.step();
        }
        harness.event(egui::Event::PointerButton {
            pos: to,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        for _ in 0..40 {
            harness.step();
            if right.join("drag_a.txt").exists() && harness.state().job.is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(right.join("drag_a.txt").exists(), "拖放到右面板應複製檔案");
        assert!(src_a.exists(), "無 Shift 拖放應保留來源檔");

        // 2. 拖進子資料夾（含 Shift 移動）與防呆：拖進自身子資料夾應拒絕並報錯。
        harness.state_mut().apply_action(Action::DropFiles {
            target_panel: LEFT,
            sources: vec![src_a.clone()],
            dest_dir: sub.clone(),
            is_move: true,
        });
        for _ in 0..40 {
            harness.step();
            if sub.join("drag_a.txt").exists() && harness.state().job.is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            sub.join("drag_a.txt").exists(),
            "Shift 拖放到子資料夾應移動檔案"
        );
        assert!(!src_a.exists(), "移動後原檔應不存在");

        // 防呆：資料夾不能拖進自己。
        harness.state_mut().apply_action(Action::DropFiles {
            target_panel: LEFT,
            sources: vec![sub.clone()],
            dest_dir: sub.clone(),
            is_move: false,
        });
        assert!(harness.state().status_is_error);

        // 3. 外部系統拖入檔案至右面板。
        harness.state_mut().active = RIGHT;
        harness
            .state_mut()
            .handle_file_drop(RIGHT, vec![ext_file.clone()], right.clone(), false);
        for _ in 0..40 {
            harness.step();
            if right.join("from_os.txt").exists() && harness.state().job.is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            right.join("from_os.txt").exists(),
            "外部拖入檔案應複製至目標面板"
        );

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn wave_f_change_attrs_create_link_and_undo() {
        let root = temp_root("wave_f");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        let file = left.join("sample.txt");
        std::fs::write(&file, b"content").unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();
        let idx = harness.state().panels[LEFT]
            .active_tab()
            .entries
            .iter()
            .position(|e| e.name == "sample.txt")
            .unwrap();
        harness.state_mut().panels[LEFT]
            .active_tab_mut()
            .set_cursor(idx);

        // 1. Change Attributes（Alt+Shift+A）：開啟對話框、勾選唯讀並套用。
        harness.key_press_modifiers(egui::Modifiers::ALT | egui::Modifiers::SHIFT, Key::A);
        harness.step();
        harness.step();
        match &mut harness.state_mut().modal {
            Some(Modal::ChangeAttributes(dialog)) => {
                dialog.change_readonly = true;
                dialog.readonly = true;
            }
            _ => panic!("expected ChangeAttributes modal"),
        }
        harness.step();
        harness
            .get_by_role_and_label(egui::Role::Button, "Apply")
            .click();
        harness.step();
        harness.step();
        assert!(harness.state().modal.is_none());
        assert!(attrs::inspect_attrs(&file).unwrap().readonly);
        // 還原為可寫。
        attrs::apply_attributes(
            std::slice::from_ref(&file),
            &AttrChange {
                readonly: Some(false),
                ..AttrChange::default()
            },
        )
        .unwrap();

        // 2. Create Link（Alt+F6）：建立硬連結至右面板，並以 Ctrl+Z 復原。
        harness.key_press_modifiers(egui::Modifiers::ALT, Key::F6);
        harness.step();
        harness.step();
        let hard_link_path = right.join("sample_hard.txt");
        match &mut harness.state_mut().modal {
            Some(Modal::CreateLink(dialog)) => {
                dialog.kind = LinkKind::Hardlink;
                dialog.link_path = display_path(&hard_link_path);
            }
            _ => panic!("expected CreateLink modal"),
        }
        harness.step();
        harness
            .get_by_role_and_label(egui::Role::Button, "Create")
            .click();
        harness.step();
        harness.step();
        assert!(hard_link_path.exists(), "硬連結應建立於右面板");
        assert_eq!(std::fs::read(&hard_link_path).unwrap(), b"content");
        assert_eq!(harness.state().undo_stack.len(), 1);

        // Ctrl+Z 復原建立連結（移除連結檔，不影響原始檔）。
        harness.key_press_modifiers(egui::Modifiers::CTRL, Key::Z);
        harness.step();
        assert!(!hard_link_path.exists(), "Undo 應移除剛建立的連結");
        assert!(file.exists(), "原始檔案應不受影響");

        // 3. 新建資料夾後以 Ctrl+Z 復原移除空資料夾。
        harness.state_mut().pending_outcome = Some(Outcome::CreateDir {
            panel: LEFT,
            parent: left.clone(),
            name: "temp_created".to_string(),
            remote: None,
        });
        harness.step();
        harness.step();
        let created_dir = left.join("temp_created");
        assert!(created_dir.is_dir());
        harness.key_press_modifiers(egui::Modifiers::CTRL, Key::Z);
        harness.step();
        assert!(!created_dir.exists(), "Undo 應移除新建的空資料夾");

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn double_click_separator_restores_truncated_header() {
        let root = temp_root("header_auto_size");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("alpha.a"), "1").unwrap();

        let mut harness = build_harness(&root, &left, &right);
        // 放大表頭字級，讓標題寬於欄寬下限。
        harness.ctx.all_styles_mut(|style| {
            style
                .text_styles
                .get_mut(&egui::TextStyle::Button)
                .unwrap()
                .size = 24.0;
        });
        for _ in 0..4 {
            harness.step();
        }
        let header_rect = |h: &egui_kittest::Harness<'static, App>, label: &str| {
            h.query_all_by_label_contains(label)
                .map(|n| n.rect())
                .min_by(|a, b| a.min.x.total_cmp(&b.min.x))
                .unwrap()
        };
        let separator = |h: &egui_kittest::Harness<'static, App>| {
            let date = header_rect(h, "Date");
            egui::pos2(date.min.x - 3.0, date.center().y)
        };
        let font = egui::TextStyle::Button.resolve(&harness.ctx.global_style());
        let title_width = harness.ctx.fonts_mut(|f| {
            f.layout_no_wrap("Size".to_owned(), font, egui::Color32::WHITE)
                .size()
                .x
        });

        // 把 Size 欄拖窄到標題顯示不全。
        let pos = separator(&harness);
        drag_horizontally(&mut harness, pos, -200.0);
        for _ in 0..30 {
            harness.step();
        }
        let narrow = header_rect(&harness, "Size").width();
        assert!(
            narrow < title_width,
            "Size 欄應窄於標題：{narrow} / {title_width}"
        );

        // 雙擊分隔線，欄寬應還原到能顯示完整標題。
        // kittest 每個事件推進 0.25 秒，需放寬雙擊時限。
        harness
            .ctx
            .options_mut(|o| o.input_options.max_double_click_delay = 1.0);
        let pos = separator(&harness);
        harness.event(egui::Event::PointerMoved(pos));
        harness.step();
        for pressed in [true, false, true, false] {
            harness.event(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
            harness.step();
        }
        for _ in 0..4 {
            harness.step();
        }
        let restored = header_rect(&harness, "Size").width();
        assert!(
            restored >= title_width,
            "雙擊後應顯示完整標題：{restored} / {title_width}"
        );
        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(feature = "update-check")]
    #[test]
    fn update_banner_skip_later_and_manual_status_kittest() {
        let root =
            std::env::temp_dir().join(format!("rscommander_update_banner_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();

        // 1. 手動檢查失敗：顯示錯誤狀態且不更新 last_update_check。
        assert_eq!(harness.state().last_update_check, 0);
        let (tx, rx) = mpsc::channel();
        tx.send(Err("offline".to_string())).unwrap();
        harness.state_mut().updates.start_with_receiver(true, rx);
        harness.step();
        assert!(harness.state().status_is_error);
        assert!(harness.state().status.contains("offline"));
        assert_eq!(harness.state().last_update_check, 0);

        // 2. 手動檢查已是最新：顯示最新狀態、記錄檢查時間並彈出提示對話框。
        let (tx, rx) = mpsc::channel();
        tx.send(Ok(None)).unwrap();
        harness.state_mut().updates.start_with_receiver(true, rx);
        harness.run_steps(3);
        assert!(!harness.state().status_is_error);
        assert_eq!(harness.state().status, "Already up to date.");
        assert!(harness.state().last_update_check > 0);
        match &harness.state().modal {
            Some(Modal::Message(dialog)) => {
                assert_eq!(dialog.title, "Check for Updates");
                assert!(dialog.text.contains(env!("CARGO_PKG_VERSION")));
                assert!(dialog.text.contains("already up to date"));
            }
            _ => panic!("手動檢查已是最新時應彈出訊息對話框"),
        }
        harness
            .get_by_role_and_label(egui::Role::Button, "OK")
            .click();
        harness.run_steps(2);
        assert!(harness.state().modal.is_none());

        // 2b. 自動檢查已是最新：只更新時間，不應彈出對話框打擾使用者。
        let (tx, rx) = mpsc::channel();
        tx.send(Ok(None)).unwrap();
        harness.state_mut().updates.start_with_receiver(false, rx);
        harness.step();
        assert!(harness.state().modal.is_none());

        // 3. 偵測到新版本：顯示橫幅，按「稍後提醒」關閉但不記入 skipped_update。
        let (tx, rx) = mpsc::channel();
        tx.send(Ok(Some("v9.9.9".to_string()))).unwrap();
        harness.state_mut().updates.start_with_receiver(false, rx);
        harness.step();
        harness.step();
        assert_eq!(harness.state().updates.available.as_deref(), Some("v9.9.9"));
        harness
            .get_by_role_and_label(egui::Role::Button, "Remind me later")
            .click();
        harness.step();
        assert!(harness.state().updates.available.is_none());
        assert!(harness.state().skipped_update.is_empty());

        // 4. 再次偵測到新版本，按「略過此版本」：寫入 skipped_update 並關閉橫幅。
        let (tx, rx) = mpsc::channel();
        tx.send(Ok(Some("v9.9.9".to_string()))).unwrap();
        harness.state_mut().updates.start_with_receiver(false, rx);
        harness.step();
        harness.step();
        harness
            .get_by_role_and_label(egui::Role::Button, "Skip this version")
            .click();
        harness.step();
        assert!(harness.state().updates.available.is_none());
        assert_eq!(harness.state().skipped_update, "v9.9.9");

        // 5. 自動檢查遇到已略過版本不再彈出橫幅，但手動檢查仍會顯示。
        let (tx, rx) = mpsc::channel();
        tx.send(Ok(Some("v9.9.9".to_string()))).unwrap();
        harness.state_mut().updates.start_with_receiver(false, rx);
        harness.step();
        assert!(harness.state().updates.available.is_none());

        let (tx, rx) = mpsc::channel();
        tx.send(Ok(Some("v9.9.9".to_string()))).unwrap();
        harness.state_mut().updates.start_with_receiver(true, rx);
        harness.step();
        assert_eq!(harness.state().updates.available.as_deref(), Some("v9.9.9"));

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(feature = "update-check")]
    #[test]
    fn update_download_progress_cancel_and_open_in_panel_kittest() {
        let root = temp_root("update_download");
        let left = root.join("left");
        let right = root.join("right");
        let downloads = root.join("downloads");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::create_dir_all(&downloads).unwrap();
        let pkg_name = "rscommander-0.15.2-windows-x86_64.zip";
        let pkg_path = downloads.join(pkg_name);
        std::fs::write(&pkg_path, b"fake verified zip").unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();

        // 1. 顯示下載進度與 Cancel 按鈕，點擊 Cancel 應設定取消旗標。
        harness.state_mut().updates.available = Some("v0.15.2".to_string());
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        harness.state_mut().updates.start_download_with_receiver(
            "v0.15.2".to_string(),
            rx,
            Arc::clone(&cancel),
        );
        tx.send(DownloadEvent::Progress {
            downloaded: 512,
            total: Some(1024),
        })
        .unwrap();
        harness.step();
        harness.step();
        assert_eq!(
            harness
                .state()
                .updates
                .download
                .as_ref()
                .unwrap()
                .downloaded,
            512
        );
        harness
            .get_by_role_and_label(egui::Role::Button, "Cancel")
            .click();
        harness.step();
        assert!(cancel.load(Ordering::Relaxed));

        tx.send(DownloadEvent::Cancelled).unwrap();
        harness.step();
        assert!(!harness.state().updates.downloading());
        assert_eq!(harness.state().status, "Update download cancelled.");
        assert_eq!(
            harness.state().updates.available.as_deref(),
            Some("v0.15.2")
        );

        // 2. 下載失敗時保留橫幅並回報錯誤狀態。
        let (tx, rx) = mpsc::channel();
        harness.state_mut().updates.start_download_with_receiver(
            "v0.15.2".to_string(),
            rx,
            Arc::new(AtomicBool::new(false)),
        );
        tx.send(DownloadEvent::Failed("SHA-256 mismatch".to_string()))
            .unwrap();
        harness.step();
        assert!(harness.state().status_is_error);
        assert!(harness.state().status.contains("SHA-256 mismatch"));
        assert_eq!(
            harness.state().updates.available.as_deref(),
            Some("v0.15.2")
        );

        // 3. 下載完成：關閉橫幅、作用中面板切到下載目錄並將游標定位至封存檔。
        let (tx, rx) = mpsc::channel();
        harness.state_mut().updates.start_download_with_receiver(
            "v0.15.2".to_string(),
            rx,
            Arc::new(AtomicBool::new(false)),
        );
        tx.send(DownloadEvent::Done {
            path: pkg_path.clone(),
            filename: pkg_name.to_string(),
        })
        .unwrap();
        harness.step();
        assert!(!harness.state().updates.downloading());
        assert!(harness.state().updates.available.is_none());
        assert!(same_path(
            &harness.state().panels[LEFT].active_tab().path,
            &downloads
        ));
        assert_eq!(
            harness.state().panels[LEFT]
                .active_tab()
                .cursor_entry()
                .map(|e| e.name.as_str()),
            Some(pkg_name)
        );
        assert!(!harness.state().status_is_error);
        assert!(harness.state().status.contains("SHA-256 verified"));

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(feature = "update-check")]
    #[test]
    fn update_banner_permission_prompt_shows_uac_on_windows_and_download_fallback_kittest() {
        let root = temp_root("update_perm_prompt");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.state_mut().updates.available = Some("v0.18.0".to_string());
        harness.state_mut().update_write_check_override = Some(Err(WriteCheckError::NotWritable(
            "Access denied".to_string(),
        )));
        harness.step();
        harness.step();

        // 主橫幅按鈕為「Update now」+「Open Releases」，沒有獨立的「Download update」。
        assert!(
            harness
                .query_by_role_and_label(egui::Role::Button, "Update now")
                .is_some()
        );
        assert!(
            harness
                .query_by_role_and_label(egui::Role::Button, "Download update")
                .is_none()
        );

        // 點擊「Update now」遇到權限不足應跳出提示框。
        harness
            .get_by_role_and_label(egui::Role::Button, "Update now")
            .click();
        harness.run();
        assert!(harness.state().update_permission_prompt.is_some());
        assert!(
            harness
                .query_by_role_and_label(egui::Role::Button, "Download only")
                .is_some()
        );
        #[cfg(windows)]
        assert!(
            harness
                .query_by_role_and_label(egui::Role::Button, "Update as administrator")
                .is_some()
        );
        #[cfg(not(windows))]
        assert!(
            harness
                .query_by_role_and_label(egui::Role::Button, "Update as administrator")
                .is_none()
        );

        harness
            .get_by_role_and_label(egui::Role::Button, "Cancel")
            .click();
        harness.run();
        assert!(harness.state().update_permission_prompt.is_none());

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(feature = "update-check")]
    #[test]
    fn external_updater_status_and_restart_banner_kittest() {
        use crate::updates::install::{UpdaterStage, UpdaterStatus, write_status_file};

        let root = temp_root("external_updater_banner");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        let status_file = root.join("status.txt");

        let mut harness = build_harness(&root, &left, &right);
        harness.state_mut().updates.available = Some("v0.18.0".to_string());
        write_status_file(
            &status_file,
            &UpdaterStatus {
                stage: UpdaterStage::Downloading,
                downloaded: 256,
                total: Some(1024),
                message: "rscommander.tar.gz".to_string(),
            },
        );
        harness
            .state_mut()
            .updates
            .start_external_updater("v0.18.0".to_string(), status_file.clone());
        harness.step();
        harness.step();

        assert!(harness.state().updates.updating_externally());
        assert_eq!(
            harness
                .state()
                .updates
                .external_updater
                .as_ref()
                .unwrap()
                .status
                .downloaded,
            256
        );

        // 外部更新器回報完成後，應切換為待重啟橫幅並保留狀態檔以接收更新器的重啟請求。
        write_status_file(
            &status_file,
            &UpdaterStatus::with_message(UpdaterStage::Done, "v0.18.0"),
        );
        harness.step();
        harness.step();

        assert!(!harness.state().updates.updating_externally());
        assert!(harness.state().updates.available.is_none());
        assert_eq!(
            harness.state().updates.installed_pending_restart.as_deref(),
            Some("v0.18.0")
        );
        assert!(status_file.exists());
        assert!(
            harness
                .query_by_role_and_label(egui::Role::Button, "Restart now")
                .is_some()
        );

        harness
            .get_by_role_and_label(egui::Role::Button, "Later")
            .click();
        harness.step();
        assert!(harness.state().updates.installed_pending_restart.is_none());
        assert!(status_file.exists());

        // 即使先按了「稍後」，若使用者之後改從更新器視窗點「啟動 RSCommander」，
        // 主程式仍會收到 RestartRequested、刪除狀態檔並進入重啟流程（此處以暫停中的佇列項目攔截避免測試內真的 spawn）。
        harness.state_mut().transfer_queue.set_paused(true);
        harness
            .state_mut()
            .transfer_queue
            .enqueue(TransferSpec::Copy {
                sources: vec![left.join("a.txt")],
                dest_dir: right.clone(),
                policy: ConflictPolicy::Overwrite,
                clear_cut: false,
                rename_to: None,
            });
        write_status_file(
            &status_file,
            &UpdaterStatus::new(UpdaterStage::RestartRequested),
        );
        harness.step();
        harness.step();
        assert!(!status_file.exists());
        assert!(harness.state().confirm_close_job);
        assert!(matches!(
            harness.state().pending_update_close_action,
            Some(PendingUpdateCloseAction::RestartInstalled)
        ));

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }

    fn put_cursor_on(app: &mut App, name: &str) {
        app.active = LEFT;
        let tab = app.panels[LEFT].active_tab_mut();
        let index = tab.entries.iter().position(|e| e.name == name).unwrap();
        tab.set_cursor(index);
    }

    #[test]
    fn test_archive_reports_ok_damage_and_asks_password() {
        let root = temp_root("test_archive");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        let payload = root.join("a.txt");
        std::fs::write(&payload, b"UNIQUE-PAYLOAD").unwrap();
        let other = root.join("b.txt");
        std::fs::write(&other, b"intact").unwrap();
        let good = left.join("good.zip");
        crate::core::archive::create_zip(&good, &[payload, other], false).unwrap();
        let mut bytes = std::fs::read(&good).unwrap();
        let pos = bytes.windows(14).position(|w| w == b"UNIQUE-PAYLOAD");
        bytes[pos.unwrap()] = b'X';
        std::fs::write(left.join("bad.zip"), bytes).unwrap();
        crate::core::archive::tests::write_encrypted_7z(&left.join("list.7z"), true);
        crate::core::archive::tests::write_encrypted_7z(&left.join("data.7z"), false);
        std::fs::write(left.join("note.txt"), b"x").unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.run_steps(2);
        let press = |harness: &mut egui_kittest::Harness<'static, App>, name: &str| {
            put_cursor_on(harness.state_mut(), name);
            harness.key_press_modifiers(egui::Modifiers::ALT | egui::Modifiers::SHIFT, Key::F9);
            harness.step();
        };
        press(&mut harness, "good.zip");
        wait_for_job(&mut harness);
        harness.step();
        harness.get_by_label_contains("Archive is OK: 2 file(s)");

        press(&mut harness, "bad.zip");
        wait_for_job(&mut harness);
        harness.step();
        harness.get_by_label_contains("The archive is damaged");
        harness.get_by_label_contains("a.txt: ");
        harness.state_mut().modal = None;

        for name in ["list.7z", "data.7z"] {
            press(&mut harness, name);
            match &mut harness.state_mut().modal {
                Some(Modal::ArchivePassword(dialog)) => dialog.password = "secret".into(),
                _ => panic!("{name}: password dialog expected"),
            }
            harness.key_press(Key::Enter);
            harness.step();
            harness.step();
            wait_for_job(&mut harness);
            harness.step();
            assert!(harness.state().modal.is_none(), "{name}");
            harness.get_by_label_contains("Archive is OK");
        }

        press(&mut harness, "note.txt");
        assert!(harness.state().job.is_none());
        harness.get_by_label_contains("Select one archive to test.");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn saved_selection_is_restored_in_another_folder() {
        let root = temp_root("saved_selection");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        for name in ["a.txt", "b.txt", "c.log"] {
            std::fs::write(left.join(name), b"x").unwrap();
        }
        for name in ["b.txt", "c.log", "d.txt"] {
            std::fs::write(right.join(name), b"x").unwrap();
        }
        let mut harness = build_harness(&root, &left, &right);
        harness.run_steps(2);
        let ctx = harness.ctx.clone();
        let app = harness.state_mut();
        app.run_command(&ctx, Command::RestoreSelection);
        app.panels[LEFT]
            .active_tab_mut()
            .select_by_mask("*.txt", true);
        app.run_command(&ctx, Command::SaveSelection);
        app.panels[LEFT].active_tab_mut().deselect_all();
        app.run_command(&ctx, Command::RestoreSelection);
        assert_eq!(app.panels[LEFT].active_tab().selected_names().len(), 2);

        app.active = RIGHT;
        app.panels[RIGHT]
            .active_tab_mut()
            .select_by_mask("c.log", true);
        app.run_command(&ctx, Command::RestoreSelection);
        let names = app.panels[RIGHT].active_tab().selected_names();
        assert_eq!(names, HashSet::from(["b.txt".to_string()]));
        harness.step();
        harness.get_by_label_contains("Selection restored: 1 of 2 item(s)");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rename_presets_are_saved_applied_and_deleted() {
        let root = temp_root("rename_presets");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("a.txt"), b"x").unwrap();
        let mut harness = build_harness(&root, &left, &right);
        harness.run_steps(2);
        type AppHarness = egui_kittest::Harness<'static, App>;
        let open = |harness: &mut AppHarness| {
            put_cursor_on(harness.state_mut(), "a.txt");
            harness.state_mut().start_multi_rename();
            harness.run_steps(3);
        };
        fn dialog(harness: &mut AppHarness) -> &mut MultiRenameDialog {
            match &mut harness.state_mut().modal {
                Some(Modal::MultiRename(dialog)) => dialog,
                _ => panic!("expected multi-rename dialog"),
            }
        }
        let click = |harness: &mut AppHarness, label: &str| {
            harness
                .get_by_role_and_label(egui::Role::Button, label)
                .click();
            harness.run_steps(3);
        };
        open(&mut harness);
        dialog(&mut harness).rules.pattern = "x_[N]".to_string();
        dialog(&mut harness).preset_name = "mine".to_string();
        harness.run_steps(2);
        click(&mut harness, "Save preset");
        // 同名再存一次是覆寫，不會多一組。
        dialog(&mut harness).rules.pattern = "y_[N]".to_string();
        click(&mut harness, "Save preset");
        let saved = || {
            Config::try_load(&root.join("test.ini"))
                .unwrap()
                .rename_presets
        };
        assert_eq!(saved().len(), 1);
        assert_eq!(saved()[0].rules.pattern, "y_[N]");
        assert!(harness.state().modal.is_some());

        harness.state_mut().modal = None;
        open(&mut harness);
        assert_eq!(dialog(&mut harness).rules.pattern, "[N]");
        harness.get_by_value("(choose)").click();
        harness.run_steps(3);
        harness.get_by_label("mine").click();
        harness.run_steps(3);
        assert_eq!(dialog(&mut harness).rules.pattern, "y_[N]");
        harness.get_by_label_contains("y_a.txt");
        click(&mut harness, "Delete preset");
        assert!(saved().is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn window_size_persists_on_exit_and_ignores_tiny_frames() {
        let root = temp_root("window_size_persist");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        let config_path = root.join("test.ini");

        let startup = StartupPaths {
            left: Some(left.clone()),
            right: Some(right.clone()),
        };
        let cfg_for_app = config_path.clone();
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::Vec2::new(1440.0, 900.0))
            .build_eframe(move |cc| App::new_with_config(&cc.egui_ctx, startup, Some(cfg_for_app)));
        harness.run_steps(3);

        // 模擬視窗縮小至低於最小尺寸（如最小化狀態）：不應覆蓋有效的視窗尺寸。
        harness.set_size(egui::Vec2::new(200.0, 100.0));
        harness.run_steps(2);

        // 模擬 eframe 原生關閉前呼叫 on_exit()。
        eframe::App::on_exit(harness.state_mut());
        drop(harness);

        let loaded = Config::try_load(&config_path).unwrap();
        assert_eq!(loaded.window_size(), [1440.0, 900.0]);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn about_menu_action_shows_version_dialog_kittest() {
        let root = temp_root("about_dialog");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();

        let mut harness = build_harness(&root, &left, &right);
        harness.step();

        // 確認選單定義包含「關於」項目，且觸發後顯示目前版號。
        let mut has_about = false;
        crate::menu::visit_entries(|entry| {
            if entry == MenuEntry::Action(AppAction::About) {
                has_about = true;
            }
        });
        assert!(has_about, "選單列應包含 AppAction::About");

        let ctx = harness.ctx.clone();
        harness
            .state_mut()
            .run_menu_entry(&ctx, MenuEntry::Action(AppAction::About));
        harness.run_steps(3);

        match &harness.state().modal {
            Some(Modal::Message(dialog)) => {
                assert_eq!(dialog.title, "About RSCommander");
                assert!(dialog.text.contains(env!("CARGO_PKG_VERSION")));
            }
            _ => panic!("點擊關於應開啟關於對話框"),
        }
        harness
            .get_by_role_and_label(egui::Role::Button, "OK")
            .click();
        harness.run_steps(2);
        assert!(harness.state().modal.is_none());

        drop(harness);
        let _ = std::fs::remove_dir_all(&root);
    }
}
