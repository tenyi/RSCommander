//! Compare file lists 的差異清單對話框：列出差異項目與原因，不執行任何檔案操作。

use std::path::PathBuf;

use eframe::egui::{self, Align2, Key, RichText};

use crate::app::{Outcome, text_gray};
use crate::core::compare::{DifferenceKind, FileListComparison, ListDifference};
use crate::core::format::display_path;
use crate::dialogs::focus::enter_pressed;
use crate::skin::{self, Tone};

/// 差異清單對話框狀態。
pub(crate) struct DifferencesDialog {
    left_root: PathBuf,
    right_root: PathBuf,
    rows: Vec<ListDifference>,
    recursive: bool,
    /// 只顯示此原因；`None` 為全部。
    filter: Option<DifferenceKind>,
    /// 選取列在 `rows` 中的索引。
    selected: Option<usize>,
}

impl DifferencesDialog {
    pub(crate) fn new(
        comparison: &FileListComparison,
        left_root: PathBuf,
        right_root: PathBuf,
        recursive: bool,
    ) -> Self {
        Self {
            left_root,
            right_root,
            rows: comparison.differences(),
            recursive,
            filter: None,
            selected: None,
        }
    }

    fn count(&self, kind: DifferenceKind) -> usize {
        self.rows.iter().filter(|row| row.kind == kind).count()
    }

    /// 符合目前篩選的列索引。
    fn visible(&self) -> Vec<usize> {
        (0..self.rows.len())
            .filter(|&i| self.filter.is_none_or(|kind| self.rows[i].kind == kind))
            .collect()
    }
}

fn kind_label(kind: DifferenceKind) -> &'static str {
    match kind {
        DifferenceKind::LeftOnly => tr!("Left only"),
        DifferenceKind::RightOnly => tr!("Right only"),
        DifferenceKind::LeftNewer => tr!("Left newer"),
        DifferenceKind::RightNewer => tr!("Right newer"),
        DifferenceKind::SizeDiffers => tr!("Size differs"),
        DifferenceKind::FolderDiffers => tr!("Folder differs"),
    }
}

/// 使用中的篩選以藍色標示。
fn filter_tone(active: bool) -> Tone {
    if active { Tone::Blue } else { Tone::Silver }
}

pub(crate) fn render_differences_dialog(
    ctx: &egui::Context,
    dialog: &mut DifferencesDialog,
) -> Outcome {
    let mut outcome = Outcome::Keep;
    // 不固定位置：可拖開對話框查看後方面板的游標。
    egui::Window::new(tr!("List Differences"))
        .collapsible(false)
        .resizable(true)
        .pivot(Align2::CENTER_CENTER)
        .default_pos(ctx.content_rect().center())
        .default_width(560.0)
        .show(ctx, |ui| {
            for (side, root) in [
                (tr!("Left:"), &dialog.left_root),
                (tr!("Right:"), &dialog.right_root),
            ] {
                ui.label(
                    RichText::new(format!("{side} {}", display_path(root)))
                        .small()
                        .color(text_gray()),
                );
            }
            let mut recursive = dialog.recursive;
            if skin::checkbox(ui, &mut recursive, tr!("Include subfolders")).changed() {
                outcome = Outcome::ListDifferences { recursive };
            }
            ui.horizontal_wrapped(|ui| {
                let all = tr!("All ({})", dialog.rows.len());
                if skin::button_tone(ui, &all, filter_tone(dialog.filter.is_none())).clicked() {
                    dialog.filter = None;
                }
                for kind in DifferenceKind::ALL {
                    let count = dialog.count(kind);
                    if count == 0 {
                        continue;
                    }
                    let label = format!("{} ({count})", kind_label(kind));
                    if skin::button_tone(ui, &label, filter_tone(dialog.filter == Some(kind)))
                        .clicked()
                    {
                        dialog.filter = Some(kind);
                    }
                }
            });
            ui.separator();

            let visible = dialog.visible();
            let position = dialog
                .selected
                .and_then(|selected| visible.iter().position(|&i| i == selected));
            let (up, down) = ui.input_mut(|input| {
                (
                    input.consume_key(egui::Modifiers::NONE, Key::ArrowUp),
                    input.consume_key(egui::Modifiers::NONE, Key::ArrowDown),
                )
            });
            let mut picked = None;
            if !visible.is_empty() && (up || down) {
                let next = match position {
                    None => 0,
                    Some(at) if down => (at + 1).min(visible.len() - 1),
                    Some(at) => at.saturating_sub(1),
                };
                picked = Some(visible[next]);
            }
            let by_key = picked;
            egui::ScrollArea::vertical()
                .max_height(300.0)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if visible.is_empty() {
                        ui.label(RichText::new(tr!("No differences.")).color(text_gray()));
                    }
                    for index in visible {
                        let row = &dialog.rows[index];
                        let text = format!(
                            "{}{}  [{}]",
                            row.name,
                            if row.is_dir { "/" } else { "" },
                            kind_label(row.kind)
                        );
                        let selected = picked.or(dialog.selected) == Some(index);
                        let response = skin::selectable_row(ui, selected, &text);
                        if by_key == Some(index) {
                            response.scroll_to_me(None);
                        }
                        if response.clicked() {
                            picked = Some(index);
                        }
                    }
                });
            if let Some(index) = picked {
                dialog.selected = Some(index);
                let row = &dialog.rows[index];
                outcome = Outcome::ShowDifference {
                    name: row.name.clone(),
                    is_dir: row.is_dir,
                };
            }
            ui.separator();
            if skin::button_tone(ui, tr!("Close"), Tone::Blue).clicked() || enter_pressed(ctx) {
                outcome = Outcome::Close;
            }
        });
    outcome
}
