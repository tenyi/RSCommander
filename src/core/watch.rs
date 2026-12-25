//! 監看面板資料夾與磁碟清單：背景執行緒定期掃描，內容有變化時通知 UI。
//!
//! 用輪詢而不用系統通知，三個平台與網路磁碟行為一致；掃描不在 UI 執行緒，磁碟很慢也不卡畫面。

use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use super::platform::{self, DriveInfo};

const MIN_INTERVAL: Duration = Duration::from_secs(1);
/// 掃描很慢的資料夾（項目極多、網路磁碟）依耗時拉長間隔，掃描時間最多約占 5%。
const COST_FACTOR: u32 = 20;
const DRIVE_INTERVAL: Duration = Duration::from_secs(2);

/// 資料夾某一刻的狀態；`contents` 為 `None` 表示資料夾已不存在。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirState {
    pub path: PathBuf,
    contents: Option<u64>,
}

impl DirState {
    /// 掃描目前層級的名稱、大小與修改時間。無法讀取（不存在除外）時回傳錯誤。
    pub fn scan(path: &Path) -> io::Result<Self> {
        let contents = match fingerprint(path) {
            Ok(value) => Some(value),
            Err(err) if err.kind() == io::ErrorKind::NotFound => None,
            Err(err) => return Err(err),
        };
        Ok(Self {
            path: path.to_path_buf(),
            contents,
        })
    }
}

/// 各項目雜湊相加，與讀取順序無關。
fn fingerprint(path: &Path) -> io::Result<u64> {
    let mut sum = 0u64;
    for item in std::fs::read_dir(path)? {
        let item = item?;
        let mut hasher = DefaultHasher::new();
        item.file_name().hash(&mut hasher);
        // 讀取途中被刪除的項目只計名稱，下次掃描就會不同。
        if let Ok(meta) = item.metadata() {
            meta.len().hash(&mut hasher);
            meta.modified().ok().hash(&mut hasher);
        }
        sum = sum.wrapping_add(hasher.finish());
    }
    Ok(sum)
}

#[derive(Default)]
struct Shared {
    targets: [Option<PathBuf>; 2],
    latest: [Option<DirState>; 2],
    stop: bool,
}

/// 左右面板資料夾的監看器；捨棄時背景執行緒會自行結束。
pub struct DirWatcher {
    shared: Arc<(Mutex<Shared>, Condvar)>,
}

fn lock(mutex: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl DirWatcher {
    /// `on_change` 在背景執行緒呼叫，用來喚醒 UI。
    pub fn spawn(on_change: impl Fn() + Send + 'static) -> Self {
        let shared = Arc::new((Mutex::new(Shared::default()), Condvar::new()));
        let worker = shared.clone();
        thread::spawn(move || run(&worker, &on_change));
        Self { shared }
    }

    /// 設定要監看的資料夾；有改變時立刻掃描。
    pub fn set_targets(&self, targets: [Option<&Path>; 2]) {
        let mut shared = lock(&self.shared.0);
        if shared
            .targets
            .iter()
            .map(Option::as_deref)
            .eq(targets.iter().copied())
        {
            return;
        }
        shared.targets = targets.map(|target| target.map(Path::to_path_buf));
        self.shared.1.notify_one();
    }

    /// 指定面板最近一次掃描的狀態。
    pub fn latest(&self, panel: usize) -> Option<DirState> {
        lock(&self.shared.0).latest[panel].clone()
    }
}

impl Drop for DirWatcher {
    fn drop(&mut self) {
        // 不等待執行緒：它可能正卡在沒有回應的網路磁碟。
        lock(&self.shared.0).stop = true;
        self.shared.1.notify_one();
    }
}

fn run((mutex, wake): &(Mutex<Shared>, Condvar), on_change: &dyn Fn()) {
    loop {
        let targets = {
            let shared = lock(mutex);
            if shared.stop {
                return;
            }
            shared.targets.clone()
        };
        let started = Instant::now();
        let mut changed = false;
        for (panel, target) in targets.iter().enumerate() {
            let Some(path) = target else { continue };
            let Ok(state) = DirState::scan(path) else {
                continue;
            };
            let mut shared = lock(mutex);
            if shared.latest[panel].as_ref() != Some(&state) {
                shared.latest[panel] = Some(state);
                changed = true;
            }
        }
        if changed {
            on_change();
        }
        let interval = (started.elapsed() * COST_FACTOR).max(MIN_INTERVAL);
        let shared = lock(mutex);
        // 掃描期間若已換資料夾或要求停止，不等待直接進入下一輪。
        let _ = wake.wait_timeout_while(shared, interval, |shared| {
            !shared.stop && shared.targets == targets
        });
    }
}

/// 監看磁碟清單，掛載或卸載後送出新清單；啟動時一定先送一次。
/// 使用獨立執行緒，沒有回應的磁碟不會卡住資料夾監看。接收端捨棄後，下次變化時執行緒結束。
pub fn spawn_drive_watcher(
    on_change: impl Fn() + Send + 'static,
) -> mpsc::Receiver<Vec<DriveInfo>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        run_drives(DRIVE_INTERVAL, platform::drive_roots, || {
            let sent = tx.send(platform::drives()).is_ok();
            on_change();
            sent
        });
    });
    rx
}

/// `roots` 的結果改變時呼叫 `on_change`，直到它回傳 `false`。
fn run_drives(
    interval: Duration,
    mut roots: impl FnMut() -> Vec<String>,
    mut on_change: impl FnMut() -> bool,
) {
    let mut known = None;
    loop {
        let current = Some(roots());
        if current != known {
            known = current;
            if !on_change() {
                return;
            }
        }
        thread::sleep(interval);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drive_watcher_reports_only_changes() {
        let mut scans = [&["/"][..], &["/"], &["/", "/usb"], &["/", "/usb"], &["/"]].into_iter();
        let mut reported_at = Vec::new();
        let count = std::cell::Cell::new(0);
        run_drives(
            Duration::ZERO,
            || {
                count.set(count.get() + 1);
                scans
                    .next()
                    .unwrap()
                    .iter()
                    .map(|s| s.to_string())
                    .collect()
            },
            || {
                reported_at.push(count.get());
                reported_at.len() < 3
            },
        );
        assert_eq!(reported_at, [1, 3, 5]);
    }

    #[test]
    fn state_changes_with_names_sizes_and_removal() {
        let dir = std::env::temp_dir().join(format!("rsc_watch_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let empty = DirState::scan(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), b"1").unwrap();
        let added = DirState::scan(&dir).unwrap();
        assert_ne!(empty, added);
        assert_eq!(added, DirState::scan(&dir).unwrap());
        std::fs::write(dir.join("a.txt"), b"longer").unwrap();
        let grown = DirState::scan(&dir).unwrap();
        assert_ne!(added, grown);
        std::fs::rename(dir.join("a.txt"), dir.join("b.txt")).unwrap();
        assert_ne!(grown, DirState::scan(&dir).unwrap());
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(DirState::scan(&dir).unwrap().contents, None);
    }
}
