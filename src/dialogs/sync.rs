//! Synchronize directories 對話框：背景掃描、差異清單與同步動作。

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui::{self, Align, Align2, Color32, Layout, RichText, Vec2};
use egui_extras::{Column, TableBuilder};

use crate::app::{Outcome, accent_blue, error_red, selected_red, text_gray};
use crate::core::format::{display_path, format_datetime, format_size};
use crate::core::sync::{
    SyncAction, SyncItem, SyncOptions, SyncPlan, SyncProgress, SyncStatus, SyncTask, scan_sync,
};
use crate::skin::{self, Tone};

pub(crate) struct SyncDialog {
    pub(crate) left_root: PathBuf,
    pub(crate) right_root: PathBuf,
    pub(crate) include_subdirs: bool,
    pub(crate) compare_content: bool,
    /// 刪除動作移至資源回收筒／垃圾桶（預設值沿用一般刪除設定）。
    pub(crate) use_trash: bool,
    pub(crate) running: Option<SyncScanRunning>,
    pub(crate) items: Vec<SyncItem>,
    pub(crate) actions: Vec<SyncAction>,
    pub(crate) progress: SyncProgress,
    pub(crate) scanned_files: u64,
    pub(crate) scanned_dirs: u64,
    pub(crate) same_files: u64,
    pub(crate) error: Option<String>,
    pub(crate) finished: bool,
    pub(crate) cancelled: bool,
}

pub(crate) struct SyncScanRunning {
    receiver: Receiver<SyncScanEvent>,
    pub(crate) cancel: Arc<AtomicBool>,
}

enum SyncScanEvent {
    Progress(SyncProgress),
    Finished(Result<SyncPlan, String>),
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

/// 繪製 Synchronize directories 對話框，並接收背景掃描的進度與結果。
pub(crate) fn render_sync_dialog(ctx: &egui::Context, dialog: &mut SyncDialog) -> Outcome {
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
