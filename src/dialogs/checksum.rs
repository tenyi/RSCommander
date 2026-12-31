//! 建立與驗證校驗檔對話框。

use std::path::PathBuf;

use eframe::egui::{self, Align, Align2, Color32, Layout, RichText, TextStyle};

use crate::app::{Outcome, error_red, resolve_typed_path, text_gray};
use crate::core::checksum::{
    ChecksumAlgo, ChecksumOutput, ChecksumVerifyReport, VerifyStatus, replace_checksum_ext,
    validate_checksum_output,
};
use crate::core::format::display_path;
use crate::core::platform::same_path;
use crate::dialogs::focus::{autofocus, enter_pressed, name_part};
use crate::skin::{self, Tone};

/// 建立校驗檔（SHA-256 / MD5）對話框狀態。
pub(crate) struct CreateChecksumDialog {
    pub(crate) panel: usize,
    pub(crate) sources: Vec<PathBuf>,
    pub(crate) base_dir: PathBuf,
    pub(crate) algo: ChecksumAlgo,
    pub(crate) output_path: String,
    pub(crate) separate_per_file: bool,
    pub(crate) error: Option<String>,
}

/// 驗證校驗檔結果視窗狀態。
pub(crate) struct VerifyChecksumDialog {
    pub(crate) report: ChecksumVerifyReport,
    pub(crate) only_errors: bool,
    pub(crate) copied_notice: bool,
}

/// 繪製「建立校驗檔（SHA-256 / MD5）」對話框。
pub(crate) fn render_create_checksum_dialog(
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
                    let field = skin::field(
                        ui,
                        egui::TextEdit::singleline(&mut dialog.output_path)
                            .desired_width(390.0)
                            .font(TextStyle::Monospace),
                    )
                    .labelled_by(lbl.id);
                    autofocus(ui, &field, || name_part(&dialog.output_path, false));
                    if field.changed() {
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
                if skin::button_tone(ui, tr!("Create"), Tone::Blue).clicked() || enter_pressed(ctx) {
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
pub(crate) fn render_verify_checksum_dialog(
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
                if skin::button_tone(ui, tr!("Close"), Tone::Blue).clicked() || enter_pressed(ctx) {
                    outcome = Outcome::Close;
                }
            });
        });
    outcome
}
