//! 背景作業佇列（Background Transfer Manager）。
//!
//! 支援將複製、移動、封存解壓與封存打包作業加入 FIFO 背景佇列，
//! 循序執行以避免同時多個大量 I/O 互搶磁碟頻寬；同時提供執行緒安全的
//! 暫停／恢復閘門（[`PauseGate`]）、待執行項目調整順序／移除、取消目前作業
//! 與失敗／取消重試功能。

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::core::archive::{
    PackOptions, create_archive_controlled, extract_archive_selection_controlled,
};
use crate::core::format::format_size;
use crate::core::ops::{self, ConflictPolicy, JobProgress, OpError, OpReport};
use crate::core::remote::{self, RemoteConnectionSpec, RemoteItem, format_remote_url};

/// 背景佇列歷史紀錄保留筆數上限。
const MAX_HISTORY: usize = 50;

/// 執行緒安全的暫停／恢復閘門。
///
/// 同時供前景作業與背景佇列使用：在工作執行緒的進度回呼中呼叫
/// [`PauseGate::wait_if_paused`]，即可在不改動核心檔案作業 API 的前提下
/// 於每個檔案與 64 KiB 區塊邊界即時暫停與恢復。
#[derive(Debug)]
pub struct PauseGate {
    /// 快速路徑旗標，未暫停時零鎖定開銷。
    paused: AtomicBool,
    /// 與條件變數配對的互斥鎖，用來避免 lost-wakeup 競態。
    state: Mutex<bool>,
    cvar: Condvar,
}

impl Default for PauseGate {
    fn default() -> Self {
        Self::new(false)
    }
}

impl PauseGate {
    /// 建立新的暫停閘門。
    pub fn new(initially_paused: bool) -> Self {
        Self {
            paused: AtomicBool::new(initially_paused),
            state: Mutex::new(initially_paused),
            cvar: Condvar::new(),
        }
    }

    /// 目前是否處於暫停狀態。
    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }

    /// 設定暫停狀態，恢復時喚醒所有等待中的工作執行緒。
    pub fn set_paused(&self, paused: bool) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        *guard = paused;
        self.paused.store(paused, Ordering::Release);
        if !paused {
            self.cvar.notify_all();
        }
    }

    /// 喚醒正在暫停等待的執行緒（通常於設定取消旗標後呼叫，避免執行緒卡死）。
    pub fn notify_cancel(&self) {
        let _guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        self.cvar.notify_all();
    }

    /// 若處於暫停狀態且尚未取消，阻塞至恢復或取消為止。
    pub fn wait_if_paused(&self, cancel: &AtomicBool) {
        if !self.paused.load(Ordering::Acquire) || cancel.load(Ordering::Relaxed) {
            return;
        }
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = self
            .cvar
            .wait_while(guard, |paused| *paused && !cancel.load(Ordering::Relaxed))
            .unwrap_or_else(|e| e.into_inner());
    }
}

/// 可納入背景佇列管理的作業類型。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransferJobKind {
    Copy,
    Move,
    Extract,
    Compress,
    Download,
    Upload,
}

impl TransferJobKind {
    /// 供介面顯示的作業類型名稱。
    pub fn title(self) -> &'static str {
        match self {
            TransferJobKind::Copy => tr!("Copy"),
            TransferJobKind::Move => tr!("Move"),
            TransferJobKind::Extract => tr!("Extract"),
            TransferJobKind::Compress => tr!("Pack"),
            TransferJobKind::Download => tr!("Download"),
            TransferJobKind::Upload => tr!("Upload"),
        }
    }
}

/// 可排隊重執行的傳輸作業規格。
#[derive(Clone, Debug)]
pub enum TransferSpec {
    Copy {
        sources: Vec<PathBuf>,
        dest_dir: PathBuf,
        policy: ConflictPolicy,
        clear_cut: bool,
        rename_to: Option<String>,
    },
    MoveToDir {
        sources: Vec<PathBuf>,
        dest_dir: PathBuf,
        policy: ConflictPolicy,
        clear_cut: bool,
    },
    MoveSingle {
        source: PathBuf,
        target: PathBuf,
        overwrite: bool,
    },
    Extract {
        archive_path: PathBuf,
        selections: Vec<String>,
        dest_dir: PathBuf,
        policy: ConflictPolicy,
    },
    Compress {
        archive_path: PathBuf,
        sources: Vec<PathBuf>,
        options: PackOptions,
    },
    RemoteDownload {
        spec: RemoteConnectionSpec,
        items: Vec<RemoteItem>,
        dest_dir: PathBuf,
        policy: ConflictPolicy,
    },
    RemoteUpload {
        spec: RemoteConnectionSpec,
        sources: Vec<PathBuf>,
        remote_dir: String,
        /// `false` 時略過遠端已存在的檔案。
        overwrite: bool,
    },
}

impl TransferSpec {
    /// 對應的作業類型。
    pub fn kind(&self) -> TransferJobKind {
        match self {
            TransferSpec::Copy { .. } => TransferJobKind::Copy,
            TransferSpec::MoveToDir { .. } | TransferSpec::MoveSingle { .. } => {
                TransferJobKind::Move
            }
            TransferSpec::Extract { .. } => TransferJobKind::Extract,
            TransferSpec::Compress { .. } => TransferJobKind::Compress,
            TransferSpec::RemoteDownload { .. } => TransferJobKind::Download,
            TransferSpec::RemoteUpload { .. } => TransferJobKind::Upload,
        }
    }

    /// 成功後是否需清除剪貼簿剪下狀態。
    pub fn clear_cut_on_success(&self) -> bool {
        match self {
            TransferSpec::Copy { clear_cut, .. } | TransferSpec::MoveToDir { clear_cut, .. } => {
                *clear_cut
            }
            _ => false,
        }
    }

    /// 供佇列清單顯示的簡短摘要（純 ASCII，避免字型缺字）。
    pub fn summary(&self) -> String {
        match self {
            TransferSpec::Copy {
                sources,
                dest_dir,
                rename_to,
                ..
            } => {
                if let (Some(name), [src]) = (rename_to.as_deref(), sources.as_slice()) {
                    format!("{} -> {}", short_name(src), name)
                } else {
                    format!(
                        "{} -> {}",
                        summarize_paths(sources),
                        short_dest_path(dest_dir)
                    )
                }
            }
            TransferSpec::MoveToDir {
                sources, dest_dir, ..
            } => format!(
                "{} -> {}",
                summarize_paths(sources),
                short_dest_path(dest_dir)
            ),
            TransferSpec::MoveSingle { source, target, .. } => {
                format!("{} -> {}", short_name(source), short_dest_path(target))
            }
            TransferSpec::Extract {
                archive_path,
                selections,
                dest_dir,
                ..
            } => {
                let arch_name = short_name(archive_path);
                if selections.len() == 1 {
                    format!(
                        "{}:{} -> {}",
                        arch_name,
                        selections[0],
                        short_dest_path(dest_dir)
                    )
                } else {
                    format!(
                        "{} ({}) -> {}",
                        arch_name,
                        selections.len(),
                        short_dest_path(dest_dir)
                    )
                }
            }
            TransferSpec::Compress {
                archive_path,
                sources,
                ..
            } => format!(
                "{} -> {}",
                summarize_paths(sources),
                short_name(archive_path)
            ),
            TransferSpec::RemoteDownload {
                spec,
                items,
                dest_dir,
                ..
            } => {
                let src_label = if items.len() == 1 {
                    format!("{}:{}", spec.profile.display_name(), items[0].name)
                } else {
                    format!("{} ({})", spec.profile.display_name(), items.len())
                };
                format!("{} -> {}", src_label, short_dest_path(dest_dir))
            }
            TransferSpec::RemoteUpload {
                spec,
                sources,
                remote_dir,
                ..
            } => format!(
                "{} -> {}",
                summarize_paths(sources),
                format_remote_url(&spec.profile, remote_dir)
            ),
        }
    }
}

/// 工作執行緒送回主執行緒的事件。
pub enum TransferWorkerEvent {
    Progress(JobProgress),
    Finished(Result<OpReport, TransferFailure>),
}

/// 傳輸失敗或取消的詳細資訊。
#[derive(Clone, Debug)]
pub enum TransferFailure {
    Cancelled(OpReport),
    Message(String),
}

impl TransferFailure {
    /// 將核心層 [`OpError`] 轉換為 [`TransferFailure`]。
    pub fn from_op_error(err: OpError) -> Self {
        match err {
            OpError::Cancelled(report) => TransferFailure::Cancelled(report),
            OpError::Io(io_err) => TransferFailure::Message(io_err.to_string()),
        }
    }
}

/// 佇列中的單筆作業描述。
#[derive(Clone, Debug)]
pub struct QueuedTransfer {
    /// 單調遞增作業編號。
    pub id: u64,
    /// 作業類型。
    pub kind: TransferJobKind,
    /// 人類可讀的簡短摘要。
    pub summary: String,
    /// 可重執行的原始規格（從前景移交且無規格時為 `None`）。
    pub spec: Option<TransferSpec>,
    /// 成功後是否清除剪貼簿的剪下狀態。
    pub clear_cut_on_success: bool,
}

/// 目前正在背景執行中的作業。
pub struct RunningTransfer {
    pub item: QueuedTransfer,
    pub receiver: Receiver<TransferWorkerEvent>,
    pub cancel: Arc<AtomicBool>,
    pub pause_gate: Arc<PauseGate>,
    pub progress: JobProgress,
    pub started: Instant,
    /// 累計暫停時間，用來計算實際有效傳輸耗時。
    paused_accum: Duration,
    /// 若目前正暫停中，記錄開始暫停的時間點。
    paused_since: Option<Instant>,
}

impl RunningTransfer {
    /// 建立執行中作業狀態（可帶入前景作業已累積的暫停計時資訊）。
    #[allow(clippy::too_many_arguments)]
    pub fn with_pause_state(
        item: QueuedTransfer,
        receiver: Receiver<TransferWorkerEvent>,
        cancel: Arc<AtomicBool>,
        pause_gate: Arc<PauseGate>,
        progress: JobProgress,
        started: Instant,
        paused_accum: Duration,
        paused_since: Option<Instant>,
    ) -> Self {
        Self {
            item,
            receiver,
            cancel,
            pause_gate,
            progress,
            started,
            paused_accum,
            paused_since,
        }
    }

    /// 建立執行中作業狀態。
    pub fn new(
        item: QueuedTransfer,
        receiver: Receiver<TransferWorkerEvent>,
        cancel: Arc<AtomicBool>,
        pause_gate: Arc<PauseGate>,
        progress: JobProgress,
        started: Instant,
    ) -> Self {
        let paused_since = pause_gate.is_paused().then(Instant::now);
        Self::with_pause_state(
            item,
            receiver,
            cancel,
            pause_gate,
            progress,
            started,
            Duration::ZERO,
            paused_since,
        )
    }

    /// 扣除暫停區間後的有效執行秒數。
    pub fn elapsed_secs(&self) -> u64 {
        let extra_paused = self.paused_since.map(|s| s.elapsed()).unwrap_or_default();
        self.started
            .elapsed()
            .saturating_sub(self.paused_accum + extra_paused)
            .as_secs()
    }

    /// 同步暫停狀態並維護累計暫停時間。
    fn sync_pause(&mut self, paused: bool) {
        self.pause_gate.set_paused(paused);
        match (paused, self.paused_since) {
            (true, None) => self.paused_since = Some(Instant::now()),
            (false, Some(since)) => {
                self.paused_accum += since.elapsed();
                self.paused_since = None;
            }
            _ => {}
        }
    }
}

/// 已完成作業的最終狀態分類。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FinishedStatus {
    Succeeded,
    Cancelled,
    Failed,
}

/// 已完成／取消／失敗的歷史項目。
#[derive(Clone, Debug)]
pub struct FinishedTransfer {
    pub id: u64,
    pub kind: TransferJobKind,
    pub summary: String,
    pub status: FinishedStatus,
    pub message: String,
    pub elapsed_secs: u64,
    /// 保留規格以便失敗或取消時一鍵重試。
    pub spec: Option<TransferSpec>,
}

/// 每次 `poll` 完成單筆作業時回報給 UI 的摘要事件。
#[derive(Clone, Debug)]
pub struct CompletedTransferEvent {
    pub kind: TransferJobKind,
    pub status: FinishedStatus,
    pub status_message: String,
    pub clear_cut: bool,
}

/// 背景作業佇列管理器（Background Transfer Manager）。
pub struct TransferQueue {
    next_id: u64,
    paused: bool,
    pub active: Option<RunningTransfer>,
    pub pending: VecDeque<QueuedTransfer>,
    pub history: VecDeque<FinishedTransfer>,
    /// 背景作業管理視窗是否顯示。
    pub open: bool,
}

impl Default for TransferQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl TransferQueue {
    /// 建立空的背景作業佇列。
    pub fn new() -> Self {
        Self {
            next_id: 1,
            paused: false,
            active: None,
            pending: VecDeque::new(),
            history: VecDeque::new(),
            open: false,
        }
    }

    /// 佇列目前是否處於暫停狀態。
    pub fn is_paused(&self) -> bool {
        self.paused
    }

    /// 是否仍有執行中或等待中的作業。
    pub fn has_unfinished(&self) -> bool {
        self.active.is_some() || !self.pending.is_empty()
    }

    /// 尚未完成的總筆數（執行中 + 待執行）。
    pub fn remaining_count(&self) -> usize {
        self.pending.len() + usize::from(self.active.is_some())
    }

    /// 是否可以接收前景正在執行的作業轉入背景。
    pub fn can_adopt(&self) -> bool {
        self.active.is_none()
    }

    /// 將新作業加入待執行佇列尾端，並回傳作業編號。
    pub fn enqueue(&mut self, spec: TransferSpec) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        let item = QueuedTransfer {
            id,
            kind: spec.kind(),
            summary: spec.summary(),
            clear_cut_on_success: spec.clear_cut_on_success(),
            spec: Some(spec),
        };
        self.pending.push_back(item);
        id
    }

    /// 接手前景正在執行中的 [`RunningTransfer`] 成為背景目前作業；若背景已有執行中作業則回傳 `false`。
    pub fn adopt_transfer(&mut self, mut running: RunningTransfer) -> bool {
        if self.active.is_some() {
            return false;
        }
        let id = self.next_id;
        self.next_id += 1;
        running.item.id = id;
        // 移交時尊重前景作業原本的暫停狀態：若原本在跑就讓佇列維持執行。
        self.paused = running.pause_gate.is_paused();
        self.active = Some(running);
        self.open = true;
        true
    }

    /// 設定佇列暫停／恢復，並立即同步通知目前執行中的作業。
    pub fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
        if let Some(active) = self.active.as_mut() {
            active.sync_pause(paused);
        }
    }

    /// 切換暫停／恢復狀態。
    pub fn toggle_pause(&mut self) {
        self.set_paused(!self.paused);
    }

    /// 將待執行佇列中指定編號的作業往上移動一格。
    pub fn move_pending_up(&mut self, id: u64) -> bool {
        if let Some(idx) = self.pending.iter().position(|q| q.id == id)
            && idx > 0
        {
            self.pending.swap(idx, idx - 1);
            return true;
        }
        false
    }

    /// 將待執行佇列中指定編號的作業往下移動一格。
    pub fn move_pending_down(&mut self, id: u64) -> bool {
        if let Some(idx) = self.pending.iter().position(|q| q.id == id)
            && idx + 1 < self.pending.len()
        {
            self.pending.swap(idx, idx + 1);
            return true;
        }
        false
    }

    /// 從待執行佇列移除指定編號的作業。
    pub fn remove_pending(&mut self, id: u64) -> Option<QueuedTransfer> {
        let idx = self.pending.iter().position(|q| q.id == id)?;
        self.pending.remove(idx)
    }

    /// 目前執行中的背景作業是否已送出取消要求且正在收尾。
    pub fn is_active_cancelling(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|a| a.cancel.load(Ordering::Acquire))
    }

    /// 取消目前正在執行的背景作業（若處於暫停狀態會一併喚醒）。
    pub fn cancel_active(&mut self) -> bool {
        let Some(active) = self.active.as_ref() else {
            return false;
        };
        active.cancel.store(true, Ordering::Release);
        active.pause_gate.notify_cancel();
        true
    }

    /// 取消目前執行中的作業並清空所有待執行項目（例如關閉程式前確認中止）。
    pub fn cancel_all(&mut self) {
        self.pending.clear();
        let _ = self.cancel_active();
    }

    /// 清除所有已完成／取消／失敗的歷史紀錄。
    pub fn clear_history(&mut self) {
        self.history.clear();
    }

    /// 依歷史紀錄編號重新排隊（僅限失敗或取消且保留規格的項目）。
    pub fn retry_history(&mut self, id: u64) -> Option<u64> {
        let spec = self
            .history
            .iter()
            .find(|h| h.id == id && h.status != FinishedStatus::Succeeded)
            .and_then(|h| h.spec.clone())?;
        Some(self.enqueue(spec))
    }

    /// 輪詢執行中的背景作業事件，並在空閒且未暫停時啟動下一筆待執行作業。
    ///
    /// `notify_repaint` 會在工作執行緒回報進度或結束時呼叫，用於通知 UI 重繪。
    pub fn poll<F>(&mut self, notify_repaint: F) -> Vec<CompletedTransferEvent>
    where
        F: Fn() + Send + Sync + Clone + 'static,
    {
        let mut completed = Vec::new();
        let mut finished_result: Option<Result<OpReport, TransferFailure>> = None;

        if let Some(active) = self.active.as_mut() {
            loop {
                match active.receiver.try_recv() {
                    Ok(TransferWorkerEvent::Progress(p)) => active.progress = p,
                    Ok(TransferWorkerEvent::Finished(res)) => {
                        finished_result = Some(res);
                        break;
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        finished_result = Some(Err(TransferFailure::Message(
                            tr!("worker ended unexpectedly").to_string(),
                        )));
                        break;
                    }
                }
            }
        }

        if let Some(res) = finished_result
            && let Some(active) = self.active.take()
        {
            let elapsed_secs = active.elapsed_secs();
            let kind = active.item.kind;
            let (status, message, clear_cut) = match res {
                Ok(report) => (
                    FinishedStatus::Succeeded,
                    format_transfer_success(kind, &report),
                    active.item.clear_cut_on_success,
                ),
                Err(TransferFailure::Cancelled(_)) => (
                    FinishedStatus::Cancelled,
                    tr!("{} cancelled", kind.title()),
                    false,
                ),
                Err(TransferFailure::Message(err)) => (
                    FinishedStatus::Failed,
                    tr!("{} failed: {}", kind.title(), err),
                    false,
                ),
            };
            self.push_history(FinishedTransfer {
                id: active.item.id,
                kind,
                summary: active.item.summary,
                status: status.clone(),
                message: message.clone(),
                elapsed_secs,
                spec: active.item.spec,
            });
            completed.push(CompletedTransferEvent {
                kind,
                status,
                status_message: message,
                clear_cut,
            });
        }

        // 若目前沒有執行中的作業且未暫停，自動取出下一筆待執行作業啟動。
        if self.active.is_none()
            && !self.paused
            && let Some(next_item) = self.pending.pop_front()
            && let Some(spec) = next_item.spec.clone()
        {
            self.active = Some(spawn_transfer_worker(next_item, spec, notify_repaint));
        }

        completed
    }

    /// 等待目前執行中的背景作業結束直到指定的 `deadline`（須先呼叫 [`cancel_all`]）。
    pub fn wait_active_until(&self, deadline: Instant) {
        let Some(active) = self.active.as_ref() else {
            return;
        };
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            if let Err(mpsc::RecvTimeoutError::Disconnected) = active.receiver.recv_timeout(left) {
                break;
            }
        }
    }

    fn push_history(&mut self, entry: FinishedTransfer) {
        self.history.push_front(entry);
        while self.history.len() > MAX_HISTORY {
            self.history.pop_back();
        }
    }
}

/// 啟動執行指定 [`TransferSpec`] 的背景工作執行緒。
pub fn spawn_transfer_worker<F>(
    item: QueuedTransfer,
    spec: TransferSpec,
    notify_repaint: F,
) -> RunningTransfer
where
    F: Fn() + Send + Sync + Clone + 'static,
{
    let (tx, rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let pause_gate = Arc::new(PauseGate::new(false));
    let worker_cancel = cancel.clone();
    let worker_pause = pause_gate.clone();
    let finish_repaint = notify_repaint.clone();
    let initial_progress = JobProgress {
        phase: tr!("Preparing").to_string(),
        current: String::new(),
        items_done: 0,
        items_total: 0,
        bytes_done: 0,
        bytes_total: 0,
        work_ratio: None,
    };

    thread::spawn(move || {
        let progress_tx = tx.clone();
        let mut last_emit = Instant::now() - Duration::from_secs(1);
        let mut saw_work = false;
        let cb_cancel = worker_cancel.clone();
        let cb_pause = worker_pause.clone();
        let mut callback = move |p: &JobProgress| {
            // 先檢查暫停閘門，讓作業能在檔案或 64 KiB 區塊邊界立即暫停。
            cb_pause.wait_if_paused(&cb_cancel);
            if cb_cancel.load(Ordering::Relaxed) {
                return;
            }
            let first_work = !saw_work && (p.items_total > 0 || p.bytes_total > 0);
            if first_work || last_emit.elapsed() >= Duration::from_millis(50) {
                if first_work {
                    saw_work = true;
                }
                last_emit = Instant::now();
                let _ = progress_tx.send(TransferWorkerEvent::Progress(p.clone()));
                notify_repaint();
            }
        };

        let result = run_transfer_spec(&spec, &worker_cancel, &mut callback);
        let _ = tx.send(TransferWorkerEvent::Finished(result));
        finish_repaint();
    });

    RunningTransfer::new(
        item,
        rx,
        cancel,
        pause_gate,
        initial_progress,
        Instant::now(),
    )
}

/// 依 [`TransferSpec`] 實際執行對應的檔案／封存核心操作。
fn run_transfer_spec(
    spec: &TransferSpec,
    cancel: &AtomicBool,
    callback: &mut dyn FnMut(&JobProgress),
) -> Result<OpReport, TransferFailure> {
    match spec {
        TransferSpec::Copy {
            sources,
            dest_dir,
            policy,
            rename_to,
            ..
        } => if let (Some(name), [src]) = (rename_to.as_deref(), sources.as_slice()) {
            ops::execute_copy_to_controlled(
                src,
                &dest_dir.join(name),
                policy.clone(),
                cancel,
                callback,
            )
        } else {
            ops::execute_copy_controlled(sources, dest_dir, policy.clone(), cancel, callback)
        }
        .map_err(TransferFailure::from_op_error),
        TransferSpec::MoveToDir {
            sources,
            dest_dir,
            policy,
            ..
        } => {
            ops::execute_move_to_dir_controlled(sources, dest_dir, policy.clone(), cancel, callback)
                .map_err(TransferFailure::from_op_error)
        }
        TransferSpec::MoveSingle {
            source,
            target,
            overwrite,
        } => ops::move_item_controlled(source, target, *overwrite, cancel, callback)
            .map(|_| OpReport {
                moved: 1,
                ..Default::default()
            })
            .map_err(TransferFailure::from_op_error),
        TransferSpec::Extract {
            archive_path,
            selections,
            dest_dir,
            policy,
        } => extract_archive_selection_controlled(
            archive_path,
            selections,
            dest_dir,
            policy.clone(),
            cancel,
            callback,
        )
        .map_err(TransferFailure::from_op_error),
        TransferSpec::Compress {
            archive_path,
            sources,
            options,
        } => create_archive_controlled(archive_path, sources, options, cancel, callback)
            .map_err(TransferFailure::from_op_error),
        TransferSpec::RemoteDownload {
            spec,
            items,
            dest_dir,
            policy,
        } => remote::download_controlled(spec, items, dest_dir, policy, cancel, callback)
            .map_err(TransferFailure::from_op_error),
        TransferSpec::RemoteUpload {
            spec,
            sources,
            remote_dir,
            overwrite,
        } => remote::upload_controlled(spec, sources, remote_dir, *overwrite, cancel, callback)
            .map_err(TransferFailure::from_op_error),
    }
}

/// 格式化背景傳輸完成訊息。
pub fn format_transfer_success(kind: TransferJobKind, report: &OpReport) -> String {
    let skipped = if report.skipped > 0 {
        tr!(", skipped {}", report.skipped)
    } else {
        String::new()
    };
    match kind {
        TransferJobKind::Copy => tr!(
            "Copied {} file(s), {} bytes{}",
            report.copied_files,
            format_size(report.copied_bytes),
            skipped
        ),
        TransferJobKind::Move => {
            let moved = if report.moved == 0 && report.skipped == 0 {
                1
            } else {
                report.moved
            };
            tr!("Moved {} item(s){}", moved, skipped)
        }
        TransferJobKind::Extract => tr!(
            "Extracted {} file(s), {} bytes{}",
            report.copied_files,
            format_size(report.copied_bytes),
            skipped
        ),
        TransferJobKind::Compress => tr!(
            "Packed {} file(s), {} bytes{}",
            report.copied_files,
            format_size(report.copied_bytes),
            skipped
        ),
        TransferJobKind::Download => tr!(
            "Downloaded {} file(s), {} bytes{}",
            report.copied_files,
            format_size(report.copied_bytes),
            skipped
        ),
        TransferJobKind::Upload => tr!(
            "Uploaded {} file(s), {} bytes{}",
            report.copied_files,
            format_size(report.copied_bytes),
            skipped
        ),
    }
}

fn short_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

fn short_dest_path(path: &Path) -> String {
    let raw = path.to_string_lossy().into_owned();
    if raw.chars().count() <= 48 {
        return raw;
    }
    let tail: String = raw
        .chars()
        .rev()
        .take(45)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("...{tail}")
}

fn summarize_paths(paths: &[PathBuf]) -> String {
    match paths {
        [] => tr!("0 items").to_string(),
        [only] => short_name(only),
        [first, ..] => tr!("{} (+{} more)", short_name(first), paths.len() - 1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::AtomicUsize;

    fn temp_dir(tag: &str) -> PathBuf {
        let unique = format!(
            "rscommander_btm_{}_{}_{}",
            tag,
            std::process::id(),
            Instant::now().elapsed().as_nanos()
        );
        let dir = std::env::temp_dir().join(unique);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn pause_gate_blocks_until_resumed_or_cancelled() {
        let gate = Arc::new(PauseGate::new(true));
        let cancel = Arc::new(AtomicBool::new(false));
        let stage = Arc::new(AtomicUsize::new(0));

        let g = gate.clone();
        let c = cancel.clone();
        let s = stage.clone();
        let handle = thread::spawn(move || {
            s.store(1, Ordering::SeqCst);
            g.wait_if_paused(&c);
            s.store(2, Ordering::SeqCst);
        });

        // 確認執行緒已進入等待且未往下執行。
        let start = Instant::now();
        while stage.load(Ordering::SeqCst) < 1 && start.elapsed() < Duration::from_secs(2) {
            thread::sleep(Duration::from_millis(5));
        }
        thread::sleep(Duration::from_millis(30));
        assert_eq!(stage.load(Ordering::SeqCst), 1);

        // 恢復後應立刻放行。
        gate.set_paused(false);
        handle.join().unwrap();
        assert_eq!(stage.load(Ordering::SeqCst), 2);

        // 再次暫停並透過取消喚醒，確認不卡死。
        gate.set_paused(true);
        stage.store(0, Ordering::SeqCst);
        let g2 = gate.clone();
        let c2 = cancel.clone();
        let s2 = stage.clone();
        let handle2 = thread::spawn(move || {
            s2.store(1, Ordering::SeqCst);
            g2.wait_if_paused(&c2);
            s2.store(2, Ordering::SeqCst);
        });
        while stage.load(Ordering::SeqCst) < 1 {
            thread::sleep(Duration::from_millis(5));
        }
        cancel.store(true, Ordering::Release);
        gate.notify_cancel();
        handle2.join().unwrap();
        assert_eq!(stage.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn queue_runs_fifo_and_supports_reorder_and_remove() {
        let root = temp_dir("fifo");
        let src_a = root.join("a.txt");
        let src_b = root.join("b.txt");
        let src_c = root.join("c.txt");
        fs::write(&src_a, b"alpha").unwrap();
        fs::write(&src_b, b"beta").unwrap();
        fs::write(&src_c, b"gamma").unwrap();
        let dst = root.join("dst");
        fs::create_dir_all(&dst).unwrap();

        let mut queue = TransferQueue::new();
        // 先暫停佇列以便在啟動前調整順序與移除項目。
        queue.set_paused(true);

        let id_a = queue.enqueue(TransferSpec::Copy {
            sources: vec![src_a.clone()],
            dest_dir: dst.clone(),
            policy: ConflictPolicy::Overwrite,
            clear_cut: false,
            rename_to: None,
        });
        let id_b = queue.enqueue(TransferSpec::Copy {
            sources: vec![src_b.clone()],
            dest_dir: dst.clone(),
            policy: ConflictPolicy::Overwrite,
            clear_cut: false,
            rename_to: None,
        });
        let id_c = queue.enqueue(TransferSpec::Copy {
            sources: vec![src_c.clone()],
            dest_dir: dst.clone(),
            policy: ConflictPolicy::Overwrite,
            clear_cut: false,
            rename_to: None,
        });

        // 把 C 移到 B 前面，再移除 A；剩下執行順序應為 [C, B]。
        assert!(queue.move_pending_up(id_c));
        assert!(queue.remove_pending(id_a).is_some());
        // 確認 move_pending_down 也能正常往下移回原位。
        assert!(queue.move_pending_down(id_c));
        let pending_ids: Vec<u64> = queue.pending.iter().map(|q| q.id).collect();
        assert_eq!(pending_ids, vec![id_b, id_c]);
        assert!(queue.move_pending_up(id_c));
        let pending_ids: Vec<u64> = queue.pending.iter().map(|q| q.id).collect();
        assert_eq!(pending_ids, vec![id_c, id_b]);

        // 暫停狀態下 poll 不會啟動任何作業。
        assert!(queue.poll(|| {}).is_empty());
        assert!(queue.active.is_none());

        // 恢復後依序完成 C 與 B。
        queue.set_paused(false);
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut completed = Vec::new();
        while queue.has_unfinished() && Instant::now() < deadline {
            completed.extend(queue.poll(|| {}));
            thread::sleep(Duration::from_millis(10));
        }

        assert!(!queue.has_unfinished());
        assert_eq!(completed.len(), 2);
        assert!(!dst.join("a.txt").exists());
        assert_eq!(fs::read(dst.join("b.txt")).unwrap(), b"beta");
        assert_eq!(fs::read(dst.join("c.txt")).unwrap(), b"gamma");
        // 歷史紀錄最新完成在最前：B 在索引 0、C 在索引 1。
        assert_eq!(queue.history.len(), 2);
        assert_eq!(queue.history[0].id, id_b);
        assert_eq!(queue.history[1].id, id_c);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn queue_pauses_cancels_and_retries_failed_job() {
        let root = temp_dir("retry");
        let missing = root.join("not_yet.txt");
        let dst = root.join("dst");
        fs::create_dir_all(&dst).unwrap();

        let mut queue = TransferQueue::new();
        let failed_id = queue.enqueue(TransferSpec::Copy {
            sources: vec![missing.clone()],
            dest_dir: dst.clone(),
            policy: ConflictPolicy::Overwrite,
            clear_cut: false,
            rename_to: None,
        });

        let deadline = Instant::now() + Duration::from_secs(5);
        while queue.has_unfinished() && Instant::now() < deadline {
            let _ = queue.poll(|| {});
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(queue.history.len(), 1);
        assert_eq!(queue.history[0].id, failed_id);
        assert_eq!(queue.history[0].status, FinishedStatus::Failed);

        // 補上來源檔案後一鍵重試應成功。
        fs::write(&missing, b"recovered").unwrap();
        let retry_id = queue.retry_history(failed_id).expect("should retry");
        assert_ne!(retry_id, failed_id);

        let deadline = Instant::now() + Duration::from_secs(5);
        while queue.has_unfinished() && Instant::now() < deadline {
            let _ = queue.poll(|| {});
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(queue.history[0].id, retry_id);
        assert_eq!(queue.history[0].status, FinishedStatus::Succeeded);
        assert_eq!(fs::read(dst.join("not_yet.txt")).unwrap(), b"recovered");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn queue_cancels_active_and_advances_to_next() {
        let root = temp_dir("cancel_advance");
        let dst = root.join("dst");
        fs::create_dir_all(&dst).unwrap();
        let next_src = root.join("next.txt");
        fs::write(&next_src, b"after-cancel").unwrap();

        let mut queue = TransferQueue::new();
        // 模擬一筆執行中作業（用人工 channel 控制，收到取消後立即回傳 Cancelled）。
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let pause_gate = Arc::new(PauseGate::new(false));
        let worker_cancel = cancel.clone();
        let worker_pause = pause_gate.clone();
        let fake_worker = thread::spawn(move || {
            while !worker_cancel.load(Ordering::Acquire) {
                worker_pause.wait_if_paused(&worker_cancel);
                thread::sleep(Duration::from_millis(5));
            }
            let _ = tx.send(TransferWorkerEvent::Finished(Err(
                TransferFailure::Cancelled(OpReport::default()),
            )));
        });

        let adopted = queue.adopt_transfer(RunningTransfer::new(
            QueuedTransfer {
                id: 0,
                kind: TransferJobKind::Copy,
                summary: "long.bin -> dst".to_string(),
                spec: None,
                clear_cut_on_success: false,
            },
            rx,
            cancel,
            pause_gate,
            JobProgress::default(),
            Instant::now(),
        ));
        assert!(adopted);

        // 排入下一筆真實複製作業。
        let next_id = queue.enqueue(TransferSpec::Copy {
            sources: vec![next_src],
            dest_dir: dst.clone(),
            policy: ConflictPolicy::Overwrite,
            clear_cut: false,
            rename_to: None,
        });

        // 暫停再取消目前執行中的作業，取消後應喚醒結束並自動接續執行下一筆（解除暫停後）。
        queue.set_paused(true);
        assert!(queue.cancel_active());
        fake_worker.join().unwrap();
        // 先在暫停狀態下輪詢：第一筆應記入 Cancelled，且第二筆尚未啟動。
        let events = queue.poll(|| {});
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].status, FinishedStatus::Cancelled);
        assert!(queue.active.is_none());
        assert_eq!(queue.pending.len(), 1);

        // 恢復後自動執行第二筆並成功。
        queue.set_paused(false);
        let deadline = Instant::now() + Duration::from_secs(5);
        while queue.has_unfinished() && Instant::now() < deadline {
            let _ = queue.poll(|| {});
            thread::sleep(Duration::from_millis(10));
        }
        assert!(!queue.has_unfinished());
        assert_eq!(queue.history[0].id, next_id);
        assert_eq!(queue.history[0].status, FinishedStatus::Succeeded);
        assert_eq!(fs::read(dst.join("next.txt")).unwrap(), b"after-cancel");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn queue_runs_remote_download_and_upload_fifo() {
        use crate::core::remote::{RemoteItem, mock_ftp::MockFtpServer};

        let root = temp_dir("remote_fifo");
        let srv_root = root.join("srv");
        let local_root = root.join("local");
        fs::create_dir_all(&srv_root).unwrap();
        fs::create_dir_all(&local_root).unwrap();
        fs::write(srv_root.join("from_srv.txt"), b"server payload").unwrap();
        let up_src = local_root.join("to_srv.txt");
        fs::write(&up_src, b"client payload").unwrap();

        let server = MockFtpServer::start(srv_root.clone());
        let spec = server.spec();

        let mut queue = TransferQueue::new();
        let id_dl = queue.enqueue(TransferSpec::RemoteDownload {
            spec: spec.clone(),
            items: vec![RemoteItem {
                remote_path: "/from_srv.txt".to_string(),
                name: "from_srv.txt".to_string(),
                is_dir: false,
                size: 14,
                modified: None,
            }],
            dest_dir: local_root.clone(),
            policy: ConflictPolicy::Overwrite,
        });
        let id_up = queue.enqueue(TransferSpec::RemoteUpload {
            spec,
            sources: vec![up_src],
            remote_dir: "/".to_string(),
            overwrite: true,
        });

        let deadline = Instant::now() + Duration::from_secs(10);
        while queue.has_unfinished() && Instant::now() < deadline {
            let _ = queue.poll(|| {});
            thread::sleep(Duration::from_millis(10));
        }

        assert!(!queue.has_unfinished());
        assert_eq!(queue.history.len(), 2);
        assert_eq!(queue.history[1].id, id_dl);
        assert_eq!(queue.history[1].kind, TransferJobKind::Download);
        assert_eq!(queue.history[1].status, FinishedStatus::Succeeded);
        assert_eq!(queue.history[0].id, id_up);
        assert_eq!(queue.history[0].kind, TransferJobKind::Upload);
        assert_eq!(queue.history[0].status, FinishedStatus::Succeeded);
        assert_eq!(
            fs::read(local_root.join("from_srv.txt")).unwrap(),
            b"server payload"
        );
        assert_eq!(
            fs::read(srv_root.join("to_srv.txt")).unwrap(),
            b"client payload"
        );

        drop(server);
        let _ = fs::remove_dir_all(&root);
    }
}
