//! 獨立更新器視窗（`rscommander --updater ...`）。
//!
//! 在獨立行程執行下載、SHA-256 驗證、安全解壓與覆寫安裝：
//! - Windows：等待主程式關閉 → 下載驗證 → 覆寫 → 自動啟動新版並關閉自己。
//! - macOS / Linux：主程式維持開啟 → 下載驗證 → 原子替換 → 透過狀態檔通知主程式並顯示完成提示。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::Duration;

use eframe::egui::{self, Layout, RichText, ViewportCommand};

use crate::core::config::Config;
use crate::core::format::format_size_short;
use crate::core::platform::{self, WaitPidOutcome};
use crate::icons;
use crate::skin::{self, Tone};

use super::install::{
    InstallTarget, UpdaterArgs, UpdaterStage, UpdaterStatus, detect_install_target,
    extract_archive_safely, install_from_staging, relaunch_app, write_status_file,
};
use super::{
    DownloadEvent, default_download_dir, download_and_verify_url, fetch_release_asset,
    release_download_url,
};

/// 等待舊主程式結束的逾時時間（Windows）。
const WAIT_MAIN_PROCESS_TIMEOUT: Duration = Duration::from_secs(15);

/// 獨立更新器行程的進入點。
pub fn run_updater(args: UpdaterArgs) -> eframe::Result {
    let config = Config::load_first(&Config::default_path());
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([500.0, 250.0])
            .with_min_inner_size([420.0, 220.0])
            .with_title("RSCommander Updater")
            .with_icon(std::sync::Arc::new(icons::app_icon_data(
                config.app_icon,
                256,
            ))),
        ..Default::default()
    };
    eframe::run_native(
        "RSCommander Updater",
        options,
        Box::new(move |cc| {
            let mut app = UpdaterApp::new(&cc.egui_ctx, args, config);
            app.start_install_worker(&cc.egui_ctx);
            Ok(Box::new(app))
        }),
    )
}

/// 背景更新執行緒送往更新器視窗的事件。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdaterEvent {
    WaitingForMainProcess,
    FetchingManifest,
    Downloading {
        filename: String,
        downloaded: u64,
        total: Option<u64>,
    },
    Verifying {
        filename: String,
    },
    Installing {
        filename: String,
    },
    Installed,
    DownloadedOnly {
        path: PathBuf,
        filename: String,
    },
    Cancelled,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Phase {
    WaitingForMainProcess,
    FetchingManifest,
    Downloading {
        filename: String,
        downloaded: u64,
        total: Option<u64>,
    },
    Verifying {
        filename: String,
    },
    Installing {
        filename: String,
    },
    Installed {
        relaunch_error: Option<String>,
    },
    DownloadedOnly {
        path: PathBuf,
        filename: String,
    },
    Cancelled,
    Failed(String),
}

impl Phase {
    fn is_installing(&self) -> bool {
        matches!(self, Self::Installing { .. })
    }

    fn is_running(&self) -> bool {
        matches!(
            self,
            Self::WaitingForMainProcess
                | Self::FetchingManifest
                | Self::Downloading { .. }
                | Self::Verifying { .. }
                | Self::Installing { .. }
        )
    }
}

/// 獨立更新器 GUI 應用程式狀態。
pub struct UpdaterApp {
    args: UpdaterArgs,
    target: InstallTarget,
    config: Config,
    phase: Phase,
    rx: Option<Receiver<UpdaterEvent>>,
    cancel: Arc<AtomicBool>,
    allow_close: bool,
    auto_relaunch_triggered: bool,
}

impl UpdaterApp {
    pub(crate) fn new(ctx: &egui::Context, args: UpdaterArgs, config: Config) -> Self {
        crate::app::apply_editor_look(ctx, &config, true);
        let target = detect_install_target(&args.target_exe);
        let initial_phase = if args.wait_pid.is_some() {
            Phase::WaitingForMainProcess
        } else {
            Phase::FetchingManifest
        };
        Self {
            args,
            target,
            config,
            phase: initial_phase,
            rx: None,
            cancel: Arc::new(AtomicBool::new(false)),
            allow_close: false,
            auto_relaunch_triggered: false,
        }
    }

    /// 測試輔助：以自訂通道取代真實網路與安裝背景執行緒。
    #[cfg(test)]
    fn with_receiver(
        ctx: &egui::Context,
        args: UpdaterArgs,
        config: Config,
        rx: Receiver<UpdaterEvent>,
        cancel: Arc<AtomicBool>,
    ) -> Self {
        let mut app = Self::new(ctx, args, config);
        app.rx = Some(rx);
        app.cancel = cancel;
        app
    }

    fn start_install_worker(&mut self, ctx: &egui::Context) {
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        self.rx = Some(rx);
        self.cancel = Arc::clone(&cancel);
        self.auto_relaunch_triggered = false;
        self.phase = if self.args.wait_pid.is_some() {
            Phase::WaitingForMainProcess
        } else {
            Phase::FetchingManifest
        };
        let args = self.args.clone();
        let target = self.target.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            run_install_pipeline(&args, &target, &cancel, &tx, &ctx);
        });
    }

    fn start_download_only_worker(&mut self, ctx: &egui::Context) {
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        self.rx = Some(rx);
        self.cancel = Arc::clone(&cancel);
        self.phase = Phase::FetchingManifest;
        let tag = self.args.tag.clone();
        let dest_dir = default_download_dir();
        let status_file = self.args.status_file.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            run_download_only_pipeline(&tag, &dest_dir, status_file.as_deref(), &cancel, &tx, &ctx);
        });
    }

    fn poll_events(&mut self, ctx: &egui::Context) {
        let Some(rx) = self.rx.as_ref() else {
            return;
        };
        let mut terminal = false;
        loop {
            match rx.try_recv() {
                Ok(event) => match event {
                    UpdaterEvent::WaitingForMainProcess => {
                        self.phase = Phase::WaitingForMainProcess;
                    }
                    UpdaterEvent::FetchingManifest => {
                        self.phase = Phase::FetchingManifest;
                    }
                    UpdaterEvent::Downloading {
                        filename,
                        downloaded,
                        total,
                    } => {
                        self.phase = Phase::Downloading {
                            filename,
                            downloaded,
                            total,
                        };
                    }
                    UpdaterEvent::Verifying { filename } => {
                        self.phase = Phase::Verifying { filename };
                    }
                    UpdaterEvent::Installing { filename } => {
                        self.phase = Phase::Installing { filename };
                    }
                    UpdaterEvent::Installed => {
                        terminal = true;
                        if self.args.relaunch && !self.auto_relaunch_triggered {
                            self.auto_relaunch_triggered = true;
                            match relaunch_app(&self.target, self.args.cleanup_dir.as_deref()) {
                                Ok(()) => {
                                    self.phase = Phase::Installed {
                                        relaunch_error: None,
                                    };
                                    self.allow_close = true;
                                    ctx.send_viewport_cmd(ViewportCommand::Close);
                                }
                                Err(err) => {
                                    self.phase = Phase::Installed {
                                        relaunch_error: Some(err),
                                    };
                                }
                            }
                        } else {
                            self.phase = Phase::Installed {
                                relaunch_error: None,
                            };
                        }
                        break;
                    }
                    UpdaterEvent::DownloadedOnly { path, filename } => {
                        terminal = true;
                        self.phase = Phase::DownloadedOnly { path, filename };
                        break;
                    }
                    UpdaterEvent::Cancelled => {
                        terminal = true;
                        self.phase = Phase::Cancelled;
                        break;
                    }
                    UpdaterEvent::Failed(msg) => {
                        terminal = true;
                        self.phase = Phase::Failed(msg);
                        break;
                    }
                },
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    if self.phase.is_running() {
                        self.phase =
                            Phase::Failed("Update worker stopped unexpectedly".to_string());
                    }
                    terminal = true;
                    break;
                }
            }
        }
        if terminal {
            self.rx = None;
        }
    }
}

impl eframe::App for UpdaterApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_events(ctx);
        if ctx.input(|i| i.viewport().close_requested()) && !self.allow_close {
            if self.phase.is_installing() {
                // 最後覆寫階段不可中斷，避免檔案處於半成品狀態。
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            } else if self.phase.is_running() {
                self.cancel.store(true, Ordering::Relaxed);
                if let Some(status_file) = &self.args.status_file {
                    write_status_file(status_file, &UpdaterStatus::new(UpdaterStage::Cancelled));
                }
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        crate::app::apply_editor_look(&ctx, &self.config, false);
        let mut action: Option<UiAction> = None;

        egui::CentralPanel::default()
            .frame(egui::Frame::central_panel(ui.style()).inner_margin(egui::Margin::same(16)))
            .show(ui, |ui| {
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "{} v{} -> {}",
                            tr!("Updating RSCommander:"),
                            env!("CARGO_PKG_VERSION"),
                            self.args.tag
                        ))
                        .strong()
                        .size(16.0),
                    );
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(self.target.display_location().to_string_lossy().as_ref())
                            .small()
                            .weak(),
                    );
                    ui.add_space(12.0);

                    match &self.phase {
                        Phase::WaitingForMainProcess => {
                            ui.label(tr!("Waiting for RSCommander to close..."));
                            ui.add_space(8.0);
                            ui.add(egui::ProgressBar::new(0.1).animate(true));
                        }
                        Phase::FetchingManifest => {
                            ui.label(tr!("Fetching update checksum list..."));
                            ui.add_space(8.0);
                            ui.add(egui::ProgressBar::new(0.2).animate(true));
                        }
                        Phase::Downloading {
                            filename,
                            downloaded,
                            total,
                        } => {
                            let detail = match total {
                                Some(t) => format!(
                                    "{} {} ({} / {})",
                                    tr!("Downloading"),
                                    filename,
                                    format_size_short(*downloaded),
                                    format_size_short(*t),
                                ),
                                None => format!(
                                    "{} {} ({})",
                                    tr!("Downloading"),
                                    filename,
                                    format_size_short(*downloaded),
                                ),
                            };
                            ui.label(detail);
                            ui.add_space(8.0);
                            if let Some(t) = total.filter(|&v| v > 0) {
                                let frac = (*downloaded as f64 / t as f64).clamp(0.0, 1.0) as f32;
                                ui.add(egui::ProgressBar::new(frac).show_percentage());
                            } else {
                                ui.add(egui::ProgressBar::new(0.5).animate(true));
                            }
                        }
                        Phase::Verifying { filename } => {
                            ui.label(format!("{} {}", tr!("Verifying SHA-256:"), filename));
                            ui.add_space(8.0);
                            ui.add(egui::ProgressBar::new(0.85).animate(true));
                        }
                        Phase::Installing { filename } => {
                            ui.label(format!(
                                "{} {}",
                                tr!("Extracting and installing update:"),
                                filename
                            ));
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(tr!("Please do not close this window."))
                                    .small()
                                    .weak(),
                            );
                            ui.add_space(8.0);
                            ui.add(egui::ProgressBar::new(0.95).animate(true));
                        }
                        Phase::Installed { relaunch_error } => {
                            ui.label(
                                RichText::new(tr!(
                                    "Update {} installed. Restart RSCommander to use the new version.",
                                    &self.args.tag
                                ))
                                .strong(),
                            );
                            if let Some(err) = relaunch_error {
                                ui.add_space(6.0);
                                ui.label(
                                    RichText::new(format!(
                                        "{}: {err}",
                                        tr!("Could not relaunch automatically")
                                    ))
                                    .color(ui.visuals().error_fg_color),
                                );
                            }
                            ui.add_space(8.0);
                            ui.add(egui::ProgressBar::new(1.0).show_percentage());
                        }
                        Phase::DownloadedOnly { path, filename } => {
                            ui.label(
                                RichText::new(tr!(
                                    "Downloaded {} (SHA-256 verified)",
                                    filename
                                ))
                                .strong(),
                            );
                            ui.add_space(6.0);
                            ui.label(path.to_string_lossy().as_ref());
                        }
                        Phase::Cancelled => {
                            ui.label(tr!("Update cancelled."));
                        }
                        Phase::Failed(err) => {
                            ui.label(
                                RichText::new(tr!("Update failed"))
                                    .strong()
                                    .color(ui.visuals().error_fg_color),
                            );
                            ui.add_space(4.0);
                            ui.label(err.as_str());
                        }
                    }

                    ui.add_space(16.0);
                    ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                        match &self.phase {
                            Phase::Installing { .. } => {
                                ui.add_enabled_ui(false, |ui| {
                                    let _ = skin::button(ui, tr!("Cancel"));
                                });
                            }
                            Phase::WaitingForMainProcess
                            | Phase::FetchingManifest
                            | Phase::Downloading { .. }
                            | Phase::Verifying { .. } => {
                                if skin::button(ui, tr!("Cancel")).clicked() {
                                    action = Some(UiAction::Cancel);
                                }
                            }
                            Phase::Installed { .. } => {
                                if skin::button(ui, tr!("Close")).clicked() {
                                    action = Some(UiAction::Close);
                                }
                                if skin::button_tone(ui, tr!("Launch RSCommander"), Tone::Blue)
                                    .clicked()
                                {
                                    action = Some(UiAction::LaunchApp);
                                }
                            }
                            Phase::DownloadedOnly { path, .. } => {
                                if skin::button(ui, tr!("Close")).clicked() {
                                    action = Some(UiAction::Close);
                                }
                                if let Some(parent) = path.parent()
                                    && skin::button_tone(
                                        ui,
                                        tr!("Open download folder"),
                                        Tone::Blue,
                                    )
                                    .clicked()
                                {
                                    action = Some(UiAction::OpenFolder(parent.to_path_buf()));
                                }
                            }
                            Phase::Cancelled => {
                                if skin::button(ui, tr!("Close")).clicked() {
                                    action = Some(UiAction::Close);
                                }
                                if skin::button_tone(ui, tr!("Retry"), Tone::Blue).clicked() {
                                    action = Some(UiAction::Retry);
                                }
                            }
                            Phase::Failed(_) => {
                                if skin::button(ui, tr!("Close")).clicked() {
                                    action = Some(UiAction::Close);
                                }
                                if skin::button(ui, tr!("Download only")).clicked() {
                                    action = Some(UiAction::DownloadOnly);
                                }
                                if skin::button_tone(ui, tr!("Retry"), Tone::Blue).clicked() {
                                    action = Some(UiAction::Retry);
                                }
                            }
                        }
                    });
                });
            });

        if let Some(act) = action {
            match act {
                UiAction::Cancel => {
                    self.cancel.store(true, Ordering::Relaxed);
                }
                UiAction::Retry => {
                    self.start_install_worker(&ctx);
                }
                UiAction::DownloadOnly => {
                    self.start_download_only_worker(&ctx);
                }
                UiAction::LaunchApp => {
                    if let (Some(status_file), Some(main_pid)) =
                        (self.args.status_file.as_deref(), self.args.main_pid)
                        && platform::is_process_alive(main_pid)
                    {
                        // 背景更新模式且舊主程式仍在執行：通知舊主程式存檔、啟動新版並關閉自己，
                        // 避免更新器直接另開新版而留下舊視窗。
                        write_status_file(
                            status_file,
                            &UpdaterStatus::new(UpdaterStage::RestartRequested),
                        );
                        self.allow_close = true;
                        ctx.send_viewport_cmd(ViewportCommand::Close);
                    } else {
                        match relaunch_app(&self.target, self.args.cleanup_dir.as_deref()) {
                            Ok(()) => {
                                self.allow_close = true;
                                ctx.send_viewport_cmd(ViewportCommand::Close);
                            }
                            Err(err) => {
                                self.phase = Phase::Installed {
                                    relaunch_error: Some(err),
                                };
                            }
                        }
                    }
                }
                UiAction::OpenFolder(dir) => {
                    let _ = platform::open_file(&dir);
                }
                UiAction::Close => {
                    self.allow_close = true;
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
            }
        }
    }
}

enum UiAction {
    Cancel,
    Retry,
    DownloadOnly,
    LaunchApp,
    OpenFolder(PathBuf),
    Close,
}

fn emit(
    tx: &Sender<UpdaterEvent>,
    ctx: &egui::Context,
    status_file: Option<&Path>,
    event: UpdaterEvent,
    status: UpdaterStatus,
) {
    if let Some(path) = status_file {
        write_status_file(path, &status);
    }
    let _ = tx.send(event);
    ctx.request_repaint();
}

fn run_install_pipeline(
    args: &UpdaterArgs,
    target: &InstallTarget,
    cancel: &AtomicBool,
    tx: &Sender<UpdaterEvent>,
    ctx: &egui::Context,
) {
    let status_file = args.status_file.as_deref();

    if let Some(pid) = args.wait_pid {
        emit(
            tx,
            ctx,
            status_file,
            UpdaterEvent::WaitingForMainProcess,
            UpdaterStatus::new(UpdaterStage::Waiting),
        );
        match platform::wait_for_process_exit(pid, WAIT_MAIN_PROCESS_TIMEOUT, cancel) {
            WaitPidOutcome::Exited => {}
            WaitPidOutcome::Cancelled => {
                emit(
                    tx,
                    ctx,
                    status_file,
                    UpdaterEvent::Cancelled,
                    UpdaterStatus::new(UpdaterStage::Cancelled),
                );
                return;
            }
            WaitPidOutcome::TimedOut => {
                let msg =
                    "RSCommander did not close in time. Close all RSCommander windows and retry."
                        .to_string();
                emit(
                    tx,
                    ctx,
                    status_file,
                    UpdaterEvent::Failed(msg.clone()),
                    UpdaterStatus::with_message(UpdaterStage::Failed, msg),
                );
                return;
            }
        }
    }

    if cancel.load(Ordering::Relaxed) {
        emit(
            tx,
            ctx,
            status_file,
            UpdaterEvent::Cancelled,
            UpdaterStatus::new(UpdaterStage::Cancelled),
        );
        return;
    }

    emit(
        tx,
        ctx,
        status_file,
        UpdaterEvent::FetchingManifest,
        UpdaterStatus::new(UpdaterStage::Fetching),
    );
    let asset = match fetch_release_asset(&args.tag) {
        Ok(asset) => asset,
        Err(err) => {
            emit(
                tx,
                ctx,
                status_file,
                UpdaterEvent::Failed(err.clone()),
                UpdaterStatus::with_message(UpdaterStage::Failed, err),
            );
            return;
        }
    };

    let work_dir =
        std::env::temp_dir().join(format!("rscommander-update-work-{}", std::process::id()));
    let _ = fs::remove_dir_all(&work_dir);
    if let Err(err) = fs::create_dir_all(&work_dir) {
        let msg = err.to_string();
        emit(
            tx,
            ctx,
            status_file,
            UpdaterEvent::Failed(msg.clone()),
            UpdaterStatus::with_message(UpdaterStage::Failed, msg),
        );
        return;
    }

    let asset_url = release_download_url(&args.tag, &asset.filename);
    let filename = asset.filename.clone();
    let dl_outcome = download_and_verify_url(
        &asset_url,
        &asset.sha256,
        &work_dir,
        &filename,
        cancel,
        |downloaded, total| {
            let status = UpdaterStatus {
                stage: UpdaterStage::Downloading,
                downloaded,
                total,
                message: filename.clone(),
            };
            emit(
                tx,
                ctx,
                status_file,
                UpdaterEvent::Downloading {
                    filename: filename.clone(),
                    downloaded,
                    total,
                },
                status,
            );
        },
    );

    let archive_path = match dl_outcome {
        DownloadEvent::Done { path, .. } => path,
        DownloadEvent::Cancelled => {
            let _ = fs::remove_dir_all(&work_dir);
            emit(
                tx,
                ctx,
                status_file,
                UpdaterEvent::Cancelled,
                UpdaterStatus::new(UpdaterStage::Cancelled),
            );
            return;
        }
        DownloadEvent::Failed(err) => {
            let _ = fs::remove_dir_all(&work_dir);
            emit(
                tx,
                ctx,
                status_file,
                UpdaterEvent::Failed(err.clone()),
                UpdaterStatus::with_message(UpdaterStage::Failed, err),
            );
            return;
        }
        DownloadEvent::Progress { .. } => unreachable!(),
    };

    emit(
        tx,
        ctx,
        status_file,
        UpdaterEvent::Verifying {
            filename: filename.clone(),
        },
        UpdaterStatus::with_message(UpdaterStage::Verifying, filename.clone()),
    );

    if cancel.load(Ordering::Relaxed) {
        let _ = fs::remove_dir_all(&work_dir);
        emit(
            tx,
            ctx,
            status_file,
            UpdaterEvent::Cancelled,
            UpdaterStatus::new(UpdaterStage::Cancelled),
        );
        return;
    }

    emit(
        tx,
        ctx,
        status_file,
        UpdaterEvent::Installing {
            filename: filename.clone(),
        },
        UpdaterStatus::with_message(UpdaterStage::Installing, filename.clone()),
    );

    let staging_dir = work_dir.join("staging");
    let install_result = extract_archive_safely(&archive_path, &staging_dir)
        .and_then(|()| install_from_staging(&staging_dir, target));
    let _ = fs::remove_dir_all(&work_dir);

    match install_result {
        Ok(()) => {
            emit(
                tx,
                ctx,
                status_file,
                UpdaterEvent::Installed,
                UpdaterStatus::with_message(UpdaterStage::Done, args.tag.clone()),
            );
        }
        Err(err) => {
            emit(
                tx,
                ctx,
                status_file,
                UpdaterEvent::Failed(err.clone()),
                UpdaterStatus::with_message(UpdaterStage::Failed, err),
            );
        }
    }
}

fn run_download_only_pipeline(
    tag: &str,
    dest_dir: &Path,
    status_file: Option<&Path>,
    cancel: &AtomicBool,
    tx: &Sender<UpdaterEvent>,
    ctx: &egui::Context,
) {
    emit(
        tx,
        ctx,
        status_file,
        UpdaterEvent::FetchingManifest,
        UpdaterStatus::new(UpdaterStage::Fetching),
    );
    let asset = match fetch_release_asset(tag) {
        Ok(asset) => asset,
        Err(err) => {
            emit(
                tx,
                ctx,
                status_file,
                UpdaterEvent::Failed(err.clone()),
                UpdaterStatus::with_message(UpdaterStage::Failed, err),
            );
            return;
        }
    };
    let asset_url = release_download_url(tag, &asset.filename);
    let filename = asset.filename.clone();
    let outcome = download_and_verify_url(
        &asset_url,
        &asset.sha256,
        dest_dir,
        &filename,
        cancel,
        |downloaded, total| {
            emit(
                tx,
                ctx,
                status_file,
                UpdaterEvent::Downloading {
                    filename: filename.clone(),
                    downloaded,
                    total,
                },
                UpdaterStatus {
                    stage: UpdaterStage::Downloading,
                    downloaded,
                    total,
                    message: filename.clone(),
                },
            );
        },
    );
    match outcome {
        DownloadEvent::Done { path, filename } => {
            emit(
                tx,
                ctx,
                status_file,
                UpdaterEvent::DownloadedOnly {
                    path,
                    filename: filename.clone(),
                },
                UpdaterStatus::new(UpdaterStage::Cancelled),
            );
        }
        DownloadEvent::Cancelled => {
            emit(
                tx,
                ctx,
                status_file,
                UpdaterEvent::Cancelled,
                UpdaterStatus::new(UpdaterStage::Cancelled),
            );
        }
        DownloadEvent::Failed(err) => {
            emit(
                tx,
                ctx,
                status_file,
                UpdaterEvent::Failed(err.clone()),
                UpdaterStatus::with_message(UpdaterStage::Failed, err),
            );
        }
        DownloadEvent::Progress { .. } => unreachable!(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    fn sample_args(relaunch: bool) -> UpdaterArgs {
        UpdaterArgs {
            tag: "v0.18.0".to_string(),
            target_exe: PathBuf::from("/Applications/RSCommander.app/Contents/MacOS/rscommander"),
            wait_pid: None,
            main_pid: None,
            relaunch,
            cleanup_dir: None,
            status_file: None,
        }
    }

    #[test]
    fn updater_window_transitions_through_download_install_and_done_kittest() {
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let args = sample_args(false);
        let cancel_clone = Arc::clone(&cancel);

        let mut harness = Harness::builder()
            .with_size([500.0, 260.0])
            .build_eframe(move |cc| {
                let cfg = Config {
                    language: crate::i18n::Language::English,
                    ..Default::default()
                };
                UpdaterApp::with_receiver(&cc.egui_ctx, args, cfg, rx, cancel_clone)
            });
        harness.step();

        // 1. 下載中可點擊 Cancel。
        tx.send(UpdaterEvent::Downloading {
            filename: "rscommander-v0.18.0-macos-arm64.dmg".to_string(),
            downloaded: 512,
            total: Some(1024),
        })
        .unwrap();
        harness.step();
        harness.step();
        harness
            .get_by_role_and_label(egui::Role::Button, "Cancel")
            .click();
        harness.step();
        assert!(cancel.load(Ordering::Relaxed));

        // 2. 安裝中停用 Cancel，避免覆寫一半中斷。
        tx.send(UpdaterEvent::Installing {
            filename: "rscommander-v0.18.0-macos-arm64.dmg".to_string(),
        })
        .unwrap();
        harness.step();
        harness.step();
        assert!(harness.state().phase.is_installing());

        // 3. 安裝完成（非自動重啟模式）顯示 Launch RSCommander 與 Close。
        tx.send(UpdaterEvent::Installed).unwrap();
        harness.step();
        harness.step();
        assert!(matches!(harness.state().phase, Phase::Installed { .. }));
        assert!(
            harness
                .query_by_role_and_label(egui::Role::Button, "Launch RSCommander")
                .is_some()
        );
        assert!(
            harness
                .query_by_role_and_label(egui::Role::Button, "Close")
                .is_some()
        );
    }

    #[test]
    fn updater_window_shows_retry_and_download_only_on_failure_kittest() {
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let args = sample_args(false);

        let mut harness = Harness::builder()
            .with_size([500.0, 260.0])
            .build_eframe(move |cc| {
                let cfg = Config {
                    language: crate::i18n::Language::English,
                    ..Default::default()
                };
                UpdaterApp::with_receiver(&cc.egui_ctx, args, cfg, rx, cancel)
            });
        harness.step();

        tx.send(UpdaterEvent::Failed("Permission denied".to_string()))
            .unwrap();
        harness.step();
        harness.step();

        assert!(
            harness
                .query_by_role_and_label(egui::Role::Button, "Retry")
                .is_some()
        );
        assert!(
            harness
                .query_by_role_and_label(egui::Role::Button, "Download only")
                .is_some()
        );
        assert!(
            harness
                .query_by_role_and_label(egui::Role::Button, "Close")
                .is_some()
        );
    }

    #[test]
    fn updater_window_signals_main_process_to_restart_in_background_mode_kittest() {
        let dir = std::env::temp_dir().join(format!(
            "rscommander_updater_ui_restart_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let status_file = dir.join("status.txt");
        write_status_file(&status_file, &UpdaterStatus::new(UpdaterStage::Done));

        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let mut args = sample_args(false);
        args.main_pid = Some(std::process::id());
        args.status_file = Some(status_file.clone());

        let mut harness = Harness::builder()
            .with_size([500.0, 260.0])
            .build_eframe(move |cc| {
                let cfg = Config {
                    language: crate::i18n::Language::English,
                    ..Default::default()
                };
                UpdaterApp::with_receiver(&cc.egui_ctx, args, cfg, rx, cancel)
            });
        harness.step();

        tx.send(UpdaterEvent::Installed).unwrap();
        harness.step();
        harness.step();
        harness
            .get_by_role_and_label(egui::Role::Button, "Launch RSCommander")
            .click();
        harness.step();

        let status = super::super::install::read_status_file(&status_file).unwrap();
        assert_eq!(status.stage, UpdaterStage::RestartRequested);
        assert!(harness.state().allow_close);
        let _ = fs::remove_dir_all(&dir);
    }
}
