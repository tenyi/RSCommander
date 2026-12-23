//! Compare by content 對話框：顯示兩個檔案的差異。

use std::path::{Path, PathBuf};

use eframe::egui::{self, Align, Align2, Color32, Layout, RichText, Vec2};
use egui_extras::{Column, TableBuilder};

use crate::app::{Outcome, error_red, selected_red, text_black, text_gray};
use crate::core::compare::{
    CompareKind, CompareResult, CompareSource, DiffRow, RowKind, compare_sources,
};
use crate::core::format::{display_path, format_size};
use crate::skin::{self, Tone};

pub(crate) struct CompareDialog {
    pub(crate) left_path: PathBuf,
    pub(crate) right_path: PathBuf,
    pub(crate) left_source: CompareSource,
    pub(crate) right_source: CompareSource,
    pub(crate) ignore_whitespace: bool,
    /// 切換選項後重新比較失敗的訊息（保留上一次結果）。
    pub(crate) error: Option<String>,
    pub(crate) result: CompareResult,
    pub(crate) diff_rows: Vec<usize>,
    pub(crate) current_diff: usize,
    pub(crate) scroll_to: Option<usize>,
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
    pub(crate) fn refresh_diff_rows(&mut self) {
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

fn file_display_label(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| display_path(path))
}

/// 繪製 Compare by content 對話框。
pub(crate) fn render_compare_dialog(ctx: &egui::Context, dialog: &mut CompareDialog) -> Outcome {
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
