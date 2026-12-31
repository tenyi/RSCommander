//! 分割與合併檔案對話框。

use std::path::PathBuf;

use eframe::egui::{self, Align2, Color32, TextStyle};

use crate::app::{Outcome, error_red, resolve_typed_path, text_gray};
use crate::core::format::{display_path, format_size};
use crate::core::split::{
    CombinePlan, SPLIT_PRESETS, SizeUnit as SplitSizeUnit, SplitMode, compute_part_plan,
};
use crate::dialogs::focus::{autofocus, enter_pressed, name_part, whole};
use crate::skin::{self, Tone};

/// 分割檔案對話框狀態。
pub(crate) struct SplitDialog {
    pub(crate) panel: usize,
    pub(crate) source: PathBuf,
    pub(crate) file_size: u64,
    pub(crate) base_dir: PathBuf,
    pub(crate) dest_dir: String,
    /// `false` 為依每片大小分割，`true` 為依份數平均分割。
    pub(crate) by_parts: bool,
    pub(crate) size_input: String,
    pub(crate) size_unit: SplitSizeUnit,
    /// 點選精確預設（如 1.44 MB 軟碟或 4.7 GB DVD）時保留精確位元組數，使用者手動修改輸入後歸零。
    pub(crate) exact_preset_bytes: Option<u64>,
    pub(crate) parts_input: String,
    pub(crate) overwrite: bool,
    pub(crate) error: Option<String>,
}

/// 合併檔案對話框狀態。
pub(crate) struct CombineDialog {
    pub(crate) panel: usize,
    pub(crate) plan: CombinePlan,
    pub(crate) base_dir: PathBuf,
    pub(crate) dest_file: String,
    /// 輸出檔是否已存在（僅在路徑變更時重新檢查，避免每幀存取檔案系統）。
    pub(crate) target_exists: bool,
    pub(crate) overwrite: bool,
    pub(crate) error: Option<String>,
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
pub(crate) fn render_split_dialog(ctx: &egui::Context, dialog: &mut SplitDialog) -> Outcome {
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
                let field = skin::field(
                    ui,
                    egui::TextEdit::singleline(&mut dialog.dest_dir)
                        .desired_width(420.0)
                        .font(TextStyle::Monospace),
                )
                .labelled_by(lbl.id);
                autofocus(ui, &field, || whole(&dialog.dest_dir));
                if field.changed() {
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
                if skin::button_tone(ui, tr!("Split"), Tone::Blue).clicked() || enter_pressed(ctx) {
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
pub(crate) fn render_combine_dialog(ctx: &egui::Context, dialog: &mut CombineDialog) -> Outcome {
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
                let field = skin::field(
                    ui,
                    egui::TextEdit::singleline(&mut dialog.dest_file)
                        .desired_width(420.0)
                        .font(TextStyle::Monospace),
                )
                .labelled_by(lbl.id);
                autofocus(ui, &field, || name_part(&dialog.dest_file, false));
                if field.changed() {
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
                if skin::button_tone(ui, tr!("Combine"), Tone::Blue).clicked() || enter_pressed(ctx)
                {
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
