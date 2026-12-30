//! 效能量測：列目錄、排序、啟動、捲動與閒置。
//!
//! 用法：`cargo run --release --example perf -- [結果檔] [各目錄檔案數...]`
//! （預設 `perf_result.txt`，`100 10000 100000`）。編好的執行檔也可單獨複製到其他電腦執行。
//!
//! 會依序開啟多個視窗，期間請勿操作或最小化。測試檔案與隔離的設定檔放在系統暫存目錄的
//! `rscommander_perf`，不讀寫使用者的設定；測試檔案會保留供下次重用，不需要時可整個刪除。

use std::collections::HashSet;
use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use eframe::egui::{self, Event, Key, Modifiers};
use rscommander::app::{App, StartupPaths};
use rscommander::core::listing::{
    ListOptions, SortColumn, SortOrder, list_directory, sort_entries,
};
use rscommander::panel::Tab;

type Error = Box<dyn std::error::Error>;

const CORE_RUNS: usize = 5;
const STARTUP_RUNS: usize = 5;
const IDLE: Duration = Duration::from_secs(8);

fn main() -> Result<(), Error> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "--child") {
        return run_child(&args[1..]);
    }
    if cfg!(debug_assertions) {
        eprintln!("warning: debug build, use --release");
    }
    let out = PathBuf::from(args.first().map_or("perf_result.txt", String::as_str));
    let sizes: Vec<usize> = if args.len() > 1 {
        args[1..]
            .iter()
            .map(|s| s.parse())
            .collect::<Result<_, _>>()?
    } else {
        vec![100, 10_000, 100_000]
    };

    let root = std::env::temp_dir().join("rscommander_perf");
    let other = root.join("other");
    let app_dir = root.join("app");
    fs::create_dir_all(&other)?;
    fs::create_dir_all(&app_dir)?;
    // 設定檔在執行檔旁：複製一份執行檔到專用目錄，才不會碰到使用者的設定檔。
    let exe = app_dir.join(format!("perf{}", std::env::consts::EXE_SUFFIX));
    fs::copy(std::env::current_exe()?, &exe)?;
    let config = app_dir.join("rscommander.ini");

    let mut report = Report(fs::File::create(&out)?);
    report.line(&format!(
        "rscommander {} / {} {} / {} threads / {}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        std::thread::available_parallelism()?,
        std::env::var("PROCESSOR_IDENTIFIER").unwrap_or_default(),
    ))?;

    let mut dirs = Vec::new();
    for &n in &sizes {
        let dir = root.join(format!("files_{n}"));
        generate(&dir, n)?;
        dirs.push((n, dir));
    }

    report.line("\n[core] ms: min / median / max")?;
    for (n, dir) in &dirs {
        report.line(&core_bench(*n, dir)?)?;
    }

    let run = |mode: &str, vsync: &str, dir: &Path| -> Result<String, Error> {
        fs::write(&config, "auto_check_updates=0\n")?;
        let t0 = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let output = Command::new(&exe)
            .args(["--child", mode, vsync, &t0.to_string()])
            .args([dir, &other])
            .output()?;
        if !output.status.success() {
            return Err(format!(
                "{mode} failed: {}\n{}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            )
            .into());
        }
        Ok(String::from_utf8(output.stdout)?)
    };

    report.line(
        "\n[startup] ms since spawn, min / median / max (warm: files already in the OS cache)",
    )?;
    for (n, dir) in &dirs {
        run("startup", "vsync", dir)?;
        let mut columns: [Vec<f64>; 4] = Default::default();
        for _ in 0..STARTUP_RUNS {
            let line = run("startup", "vsync", dir)?;
            for (column, value) in columns.iter_mut().zip(line.split_whitespace()) {
                column.push(value.parse()?);
            }
        }
        let [main, window, app, frame] = columns.map(|mut c| spread(&mut c));
        report.line(&format!(
            "n={n:<7} main {main} | window+gpu ready {window} | App::new done {app} | first frame shown {frame}"
        ))?;
    }

    // 不等垂直同步才量得到實際產能；最後再以平常的設定量一次最大的目錄與閒置。
    let vsync_run = dirs.last().map(|d| ("vsync", d));
    for (vsync, (n, dir)) in dirs.iter().map(|d| ("novsync", d)).chain(vsync_run) {
        report.line(&format!("\n[ui {vsync}] n={n}"))?;
        report.line(run("ui", vsync, dir)?.trim_end())?;
    }
    println!("saved to {}", out.display());
    Ok(())
}

struct Report(fs::File);

impl Report {
    fn line(&mut self, text: &str) -> std::io::Result<()> {
        println!("{text}");
        writeln!(self.0, "{text}")
    }
}

/// 固定種子的亂數（xorshift），每台電腦產生相同的測試檔案。
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

/// 產生 `n` 個項目（約 1% 資料夾），檔名、大小與日期各不相同；已完整產生過就重用。
fn generate(dir: &Path, n: usize) -> Result<(), Error> {
    let done = dir.with_extension("done");
    if done.exists() {
        return Ok(());
    }
    println!("generating {n} files in {}", dir.display());
    fs::create_dir_all(dir)?;
    let words = [
        "Report",
        "photo",
        "IMG",
        "資料",
        "備份檔案",
        "notes",
        "Invoice",
        "log",
    ];
    let exts = ["txt", "JPG", "pdf", "rs", "docx", "zip", "png", "log"];
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for i in 0..n {
        let stem = format!(
            "{}_{}_{i}",
            words[rng.below(words.len())],
            rng.below(10_000)
        );
        if i % 100 == 0 {
            fs::create_dir_all(dir.join(stem))?;
            continue;
        }
        let file = fs::File::create(dir.join(format!("{stem}.{}", exts[rng.below(exts.len())])))?;
        file.set_len(rng.below(2_000) as u64)?;
        let age = Duration::from_secs(rng.below(300_000_000) as u64);
        file.set_modified(UNIX_EPOCH + Duration::from_secs(1_400_000_000) + age)?;
    }
    fs::write(done, "")?;
    Ok(())
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    sorted[((sorted.len() - 1) as f64 * p).round() as usize]
}

fn spread(values: &mut [f64]) -> String {
    values.sort_by(f64::total_cmp);
    format!(
        "{:.2}/{:.2}/{:.2}",
        values[0],
        percentile(values, 0.5),
        values[values.len() - 1]
    )
}

/// 量 `CORE_RUNS` 次；`setup` 不計時。
fn measure<T>(mut setup: impl FnMut() -> T, mut work: impl FnMut(&mut T)) -> String {
    let mut times: Vec<f64> = (0..CORE_RUNS)
        .map(|_| {
            let mut input = setup();
            let start = Instant::now();
            work(&mut input);
            ms(start.elapsed())
        })
        .collect();
    spread(&mut times)
}

fn core_bench(n: usize, dir: &Path) -> Result<String, Error> {
    let mut out = format!("n={n}\n");
    let options = ListOptions::default();
    let raw = measure(
        || (),
        |()| {
            let count = fs::read_dir(dir)
                .unwrap()
                .flatten()
                .filter(|e| e.metadata().is_ok());
            assert_eq!(count.count(), n);
        },
    );
    writeln!(out, "  read_dir + metadata only    {raw}")?;
    let list = measure(
        || (),
        |()| assert_eq!(list_directory(dir, &options).unwrap().len(), n + 1),
    );
    writeln!(out, "  list_directory (sort name)  {list}")?;

    // 以名稱以外的順序作為輸入，避免量到已排序的特例。
    let mut shuffled = list_directory(dir, &options)?;
    let mut rng = Rng(42);
    for i in (2..shuffled.len()).rev() {
        shuffled.swap(i, 1 + rng.below(i));
    }
    for (label, sort_column, natural_sort) in [
        ("name", SortColumn::Name, false),
        ("name natural", SortColumn::Name, true),
        ("ext", SortColumn::Ext, false),
        ("size", SortColumn::Size, false),
        ("date", SortColumn::Date, false),
    ] {
        let options = ListOptions {
            sort_column,
            natural_sort,
            sort_order: SortOrder::Ascending,
            ..ListOptions::default()
        };
        let time = measure(|| shuffled.clone(), |e| sort_entries(e, &options));
        writeln!(out, "  sort_entries {label:<14} {time}")?;
    }

    let mut tab = Tab::new(
        dir,
        SortColumn::Name,
        SortOrder::Ascending,
        String::new(),
        true,
        true,
    );
    let time = measure(|| (), |()| tab.sort_by(SortColumn::Size, true, true));
    writeln!(out, "  Tab::sort_by size (full)    {time}")?;
    tab.select_all();
    let time = measure(
        || (),
        |()| assert!(std::hint::black_box(tab.selected_bytes()) > 0),
    );
    write!(out, "  selected_bytes, all marked  {time}")?;
    Ok(out)
}

fn run_child(args: &[String]) -> Result<(), Error> {
    let [mode, vsync, t0, left, right] = args else {
        return Err("bad child arguments".into());
    };
    let t0 = UNIX_EPOCH + Duration::from_nanos(t0.parse()?);
    let since_spawn = move || ms(t0.elapsed().unwrap_or_default());
    let mut boot = vec![since_spawn()];
    let startup_only = mode == "startup";
    let paths = StartupPaths {
        left: Some(left.into()),
        right: Some(right.into()),
    };
    // 與 main.rs 相同的視窗設定（圖示除外）。
    let mut options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1200.0, 760.0])
            .with_title("RSCommander perf"),
        clipboard_shortcuts: false,
        ..Default::default()
    };
    if vsync == "novsync" {
        options.wgpu_options.surface.present_mode = eframe::wgpu::PresentMode::AutoNoVsync;
    }
    eframe::run_native(
        "RSCommander perf",
        options,
        Box::new(move |cc| {
            boot.push(since_spawn());
            let app = App::new(&cc.egui_ctx, paths);
            boot.push(since_spawn());
            Ok(Box::new(Bench {
                app,
                since_spawn: Box::new(since_spawn),
                boot,
                startup_only,
                idle: vsync == "vsync",
                step: 0,
                frame_in_step: 0,
                last_start: Instant::now(),
                pending: None,
                stats: Stats::default(),
                cpu_at_step: cpu_time(),
                step_start: Instant::now(),
                out: String::new(),
            }))
        }),
    )?;
    Err("window closed before the benchmark finished".into())
}

#[derive(Clone, Copy)]
enum Input {
    None,
    Wheel,
    PageDown,
    /// 只在第一幀按一次，記錄最慢的一幀。
    Press(Key, Modifiers),
}

/// 每一步：名稱、輸入、幀數；名稱為空表示只等畫面穩定，不記錄。
const STEPS: &[(&str, Input, usize)] = &[
    ("", Input::None, 40),
    ("repaint, no input", Input::None, 100),
    ("wheel scroll", Input::Wheel, 150),
    ("PageDown", Input::PageDown, 100),
    // 大資料夾在背景讀取，幀數要足以涵蓋讀完後套用的那一幀。
    ("refresh (F2)", Input::Press(Key::F2, Modifiers::NONE), 300),
    ("sort size", Input::Press(Key::F6, Modifiers::CTRL), 8),
    ("sort date", Input::Press(Key::F5, Modifiers::CTRL), 8),
    ("sort name", Input::Press(Key::F3, Modifiers::CTRL), 8),
    ("select all", Input::Press(Key::A, Modifiers::CTRL), 8),
    ("wheel, all selected", Input::Wheel, 100),
];

#[derive(Default)]
struct Stats {
    ui: Vec<f64>,
    frame: Vec<f64>,
    interval: Vec<f64>,
    names: HashSet<String>,
}

struct Bench {
    app: App,
    since_spawn: Box<dyn Fn() -> f64>,
    boot: Vec<f64>,
    startup_only: bool,
    idle: bool,
    step: usize,
    frame_in_step: usize,
    last_start: Instant,
    /// 上一幀的 `ui()` 時間；整幀時間要到下一幀才讀得到。
    pending: Option<f64>,
    stats: Stats,
    cpu_at_step: Duration,
    step_start: Instant,
    out: String,
}

impl Bench {
    fn finish_step(&mut self, frame: &eframe::Frame) {
        let (label, input, _) = STEPS[self.step];
        let wall = self.step_start.elapsed();
        let cpu = cpu_time().saturating_sub(self.cpu_at_step);
        let mut stats = std::mem::take(&mut self.stats);
        if label.is_empty() {
            if let Some(state) = frame.wgpu_render_state() {
                let info = state.adapter.get_info();
                let _ = writeln!(
                    self.out,
                    "  adapter: {} ({:?}, {:?})",
                    info.name, info.backend, info.device_type
                );
            }
        } else if let Input::Press(..) = input {
            let max = |v: &[f64]| v.iter().copied().fold(0.0, f64::max);
            let _ = writeln!(
                self.out,
                "  {label:<20} slowest frame: ui {:.2} ms, whole frame {:.2} ms",
                max(&stats.ui),
                max(&stats.frame)
            );
        } else {
            let summary = |v: &mut Vec<f64>| {
                v.sort_by(f64::total_cmp);
                format!(
                    "{:.2}/{:.2}/{:.2}",
                    percentile(v, 0.5),
                    percentile(v, 0.95),
                    v[v.len() - 1]
                )
            };
            let _ = writeln!(
                self.out,
                "  {label:<20} p50/p95/max ms: ui {} | whole frame {} | interval {} | process CPU {:.0}% of one core | {} names seen",
                summary(&mut stats.ui),
                summary(&mut stats.frame),
                summary(&mut stats.interval),
                cpu.as_secs_f64() / wall.as_secs_f64() * 100.0,
                stats.names.len()
            );
        }
        self.begin_step(self.step + 1);
    }

    fn begin_step(&mut self, step: usize) {
        self.step = step;
        self.frame_in_step = 0;
        self.cpu_at_step = cpu_time();
        self.step_start = Instant::now();
    }

    /// 停止要求重繪並等待，統計 App 自己觸發的幀數與 CPU 時間。
    fn idle_frame(&mut self, ctx: &egui::Context) {
        if !self.idle {
            self.quit();
        }
        if self.frame_in_step == 0 {
            ctx.request_repaint_after(IDLE);
        }
        self.frame_in_step += 1;
        let wall = self.step_start.elapsed();
        if wall < IDLE {
            ctx.request_repaint_after(IDLE - wall);
            return;
        }
        let cpu = cpu_time().saturating_sub(self.cpu_at_step);
        let _ = writeln!(
            self.out,
            "  idle {:.1} s: {} frames, CPU {:.1} ms ({:.2}% of one core)",
            wall.as_secs_f64(),
            self.frame_in_step,
            ms(cpu),
            cpu.as_secs_f64() / wall.as_secs_f64() * 100.0
        );
        self.quit();
    }

    /// 直接結束，不走關閉流程（不儲存設定）。
    fn quit(&self) -> ! {
        println!("{}", self.out);
        std::process::exit(0);
    }
}

impl eframe::App for Bench {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.app.logic(ctx, frame);
    }

    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw: &mut egui::RawInput) {
        // 丟掉真實的滑鼠鍵盤輸入，避免干擾。
        raw.events.clear();
        raw.focused = true;
        let Some(&(_, input, _)) = STEPS.get(self.step) else {
            return;
        };
        // 任何事件都會讓 egui 再重繪一次，所以閒置時（上面已返回）不可注入。
        raw.events.push(Event::ModifiersChanged(Modifiers::NONE));
        let mut press = |key, modifiers: Modifiers| {
            raw.events.push(Event::ModifiersChanged(modifiers));
            for pressed in [true, false] {
                raw.events.push(Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers,
                });
            }
        };
        match input {
            Input::None => {}
            Input::PageDown => press(Key::PageDown, Modifiers::NONE),
            Input::Press(key, mut modifiers) => {
                if self.frame_in_step == 0 {
                    modifiers.command = modifiers.ctrl && !cfg!(target_os = "macos");
                    press(key, modifiers);
                }
            }
            Input::Wheel => {
                // 每 50 幀換方向，避免小目錄停在底部。
                let down = (self.frame_in_step / 50).is_multiple_of(2);
                raw.events
                    .push(Event::PointerMoved(egui::pos2(300.0, 400.0)));
                raw.events.push(Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, if down { -200.0 } else { 200.0 }),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Wheel,
                    modifiers: Modifiers::NONE,
                });
            }
        }
    }

    fn output_hook(&mut self, _ctx: &egui::Context, output: &mut egui::FullOutput) {
        // 抽樣記下畫面上的檔名，證明清單真的有捲動；只抽部分幀以免影響中位數。
        if self.frame_in_step % 25 == 1 {
            for clipped in &output.shapes {
                if let egui::Shape::Text(text) = &clipped.shape
                    && text.galley.text().contains('_')
                {
                    self.stats.names.insert(text.galley.text().to_owned());
                }
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let start = Instant::now();
        if self.startup_only && self.boot.len() > 3 {
            // 第二幀開始時，第一幀已送出顯示。
            let mut line = String::new();
            self.boot[3] = (self.since_spawn)();
            for value in &self.boot {
                let _ = write!(line, "{value:.2} ");
            }
            println!("{line}");
            std::process::exit(0);
        }
        self.boot.push(0.0);

        let interval = ms(start - self.last_start);
        self.last_start = start;
        if self.step < STEPS.len()
            && let Some(ui_ms) = self.pending.take()
        {
            self.stats.ui.push(ui_ms);
            self.stats
                .frame
                .push(f64::from(frame.info().cpu_usage.unwrap_or_default()) * 1e3);
            self.stats.interval.push(interval);
            self.frame_in_step += 1;
            if self.frame_in_step >= STEPS[self.step].2 {
                self.finish_step(frame);
            }
        }
        if self.step >= STEPS.len() {
            self.idle_frame(ui.ctx());
            self.app.ui(ui, frame);
            return;
        }
        self.app.ui(ui, frame);
        self.pending = Some(ms(start.elapsed()));
        ui.ctx().request_repaint();
    }
}

/// 本行程至今使用的 CPU 時間（所有執行緒）。
#[cfg(windows)]
fn cpu_time() -> Duration {
    use std::ffi::c_void;
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        // FILETIME 是兩個 u32；以 [u32; 2] 對應以保持 4 位元組對齊。
        fn GetProcessTimes(
            process: *mut c_void,
            creation: *mut [u32; 2],
            exit: *mut [u32; 2],
            kernel: *mut [u32; 2],
            user: *mut [u32; 2],
        ) -> i32;
    }
    let mut t = [[0u32; 2]; 4];
    let [creation, exit, kernel, user] = &mut t;
    // SAFETY: 目前行程的虛擬控制代碼永遠有效，四個指標都指向可寫入的 FILETIME 大小緩衝區。
    unsafe { GetProcessTimes(GetCurrentProcess(), creation, exit, kernel, user) };
    let nanos = |[low, high]: [u32; 2]| (u64::from(high) << 32 | u64::from(low)) * 100;
    Duration::from_nanos(nanos(t[2]) + nanos(t[3]))
}

#[cfg(unix)]
fn cpu_time() -> Duration {
    // SAFETY: rusage 全為整數欄位，全零是有效值；getrusage 只寫入該結構。
    let usage = unsafe {
        let mut usage: libc::rusage = std::mem::zeroed();
        libc::getrusage(libc::RUSAGE_SELF, &mut usage);
        usage
    };
    let time = |t: libc::timeval| {
        Duration::from_secs(t.tv_sec as u64) + Duration::from_micros(t.tv_usec as u64)
    };
    time(usage.ru_utime) + time(usage.ru_stime)
}
