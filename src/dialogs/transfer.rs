//! 複製、移動與改名對話框。

use std::path::{Path, PathBuf};

use eframe::egui::{self, Align2, RichText, TextStyle};

use crate::app::{
    Outcome, error_red, is_plain_f2_pressed, policy_from_flags, resolve_typed_path, text_gray,
};
use crate::core::config::DefaultConflictPolicy;
use crate::core::format::display_path;
use crate::core::ops::{self, ConflictPolicy};
use crate::core::platform::same_path;
use crate::dialogs::focus::{autofocus, enter_pressed, name_part, whole};
use crate::skin::{self, Tone};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TransferKind {
    Copy,
    Move,
}

impl TransferKind {
    fn title(self) -> &'static str {
        match self {
            TransferKind::Copy => tr!("Copy"),
            TransferKind::Move => tr!("Move"),
        }
    }
}

pub(crate) struct TransferDialog {
    pub(crate) kind: TransferKind,
    pub(crate) panel: usize,
    pub(crate) sources: Vec<PathBuf>,
    pub(crate) base_dir: PathBuf,
    /// 目標資料夾；`target_with_name` 為 true 時是含檔名的完整目標路徑。
    pub(crate) dest_dir: String,
    /// 複製單一檔案：目標欄位含檔名，修改檔名即可順便改名。
    pub(crate) target_with_name: bool,
    pub(crate) conflicts: Option<Vec<PathBuf>>,
    pub(crate) overwrite_flags: Vec<bool>,
    pub(crate) error: Option<String>,
    pub(crate) cut_after_success: bool,
    /// Some(name)：同目錄複製改名模式（Shift+F5 單選），`base_dir` 下的新檔名；
    /// `dest_dir` 在此模式下不顯示也不使用。None：一般複製/移動到 `dest_dir`。
    pub(crate) rename_to: Option<String>,
    /// 衝突確認後是否送入背景作業佇列而非前景執行。
    pub(crate) queue_in_background: bool,
}

/// 複製單一檔案時，目標欄位的預設文字（含檔名的完整路徑）。
/// 多個項目、資料夾，或檔名無法從文字欄位原樣還原（例如 Unix 上非 UTF-8 或
/// 結尾有空白的檔名）時回傳 None，目標欄位維持只填資料夾。
pub(crate) fn named_copy_target(sources: &[PathBuf], dest_dir: &Path) -> Option<String> {
    let [source] = sources else {
        return None;
    };
    if source.is_dir() {
        return None;
    }
    let name = source.file_name()?;
    let text = display_path(&dest_dir.join(name));
    (resolve_typed_path(dest_dir, &text).file_name() == Some(name)).then_some(text)
}

pub(crate) struct MoveDialog {
    pub(crate) panel: usize,
    pub(crate) source: PathBuf,
    pub(crate) base_dir: PathBuf,
    pub(crate) target: String,
    pub(crate) error: Option<String>,
    pub(crate) rename_in_place: bool,
    /// 目標是已存在的檔案、等待使用者確認覆寫時為 Some（內容為解析後的目標）。
    pub(crate) confirm_overwrite: Option<PathBuf>,
}

pub(crate) fn render_transfer_dialog(
    ctx: &egui::Context,
    dialog: &mut TransferDialog,
    default_conflict: DefaultConflictPolicy,
) -> Outcome {
    let mut outcome = Outcome::Keep;
    let title = dialog.kind.title();
    let same_dir_rename = dialog.rename_to.is_some();
    let window_title = if dialog.kind == TransferKind::Move && dialog.cut_after_success {
        tr!("Move (cut from clipboard)")
    } else if same_dir_rename {
        tr!("Copy (same folder)")
    } else {
        title
    };
    egui::Window::new(window_title)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(500.0)
        .show(ctx, |ui| {
            if same_dir_rename {
                ui.label(tr!("Copy 1 item in the same folder with a new name:"));
            } else if dialog.target_with_name {
                ui.label(tr!("Copy 1 file to (edit the name to rename the copy):"));
            } else {
                ui.label(tr!("{} {} item(s) to folder:", title, dialog.sources.len()));
            }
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
            let dest_before = dialog.dest_dir.clone();
            let rename_before = dialog.rename_to.clone();
            if dialog.rename_to.is_some() {
                // 同目錄複製改名模式：顯示可編輯的新檔名與固定所在資料夾。
                if let Some(name) = dialog.rename_to.as_mut() {
                    ui.horizontal(|ui| {
                        ui.label(tr!("New name:"));
                        let field = skin::field(
                            ui,
                            egui::TextEdit::singleline(name)
                                .desired_width(360.0)
                                .font(TextStyle::Monospace),
                        );
                        autofocus(ui, &field, || {
                            name_part(name, dialog.sources.iter().any(|s| s.is_dir()))
                        });
                    });
                }
                ui.label(
                    RichText::new(tr!("Folder: {}", display_path(&dialog.base_dir)))
                        .small()
                        .color(text_gray()),
                );
            } else if dialog.target_with_name {
                ui.label(tr!("Target path:"));
                let field = skin::field(
                    ui,
                    egui::TextEdit::singleline(&mut dialog.dest_dir)
                        .desired_width(480.0)
                        .font(TextStyle::Monospace),
                );
                autofocus(ui, &field, || name_part(&dialog.dest_dir, false));
            } else {
                ui.horizontal(|ui| {
                    ui.label(tr!("Target folder:"));
                    let field = skin::field(
                        ui,
                        egui::TextEdit::singleline(&mut dialog.dest_dir)
                            .desired_width(360.0)
                            .font(TextStyle::Monospace),
                    );
                    autofocus(ui, &field, || whole(&dialog.dest_dir));
                });
            }
            if dialog.dest_dir != dest_before || dialog.rename_to != rename_before {
                dialog.conflicts = None;
                dialog.error = None;
            }

            if let Some(err) = &dialog.error {
                ui.colored_label(error_red(), err);
            }

            if let Some(conflicts) = dialog.conflicts.clone() {
                if dialog.overwrite_flags.len() != conflicts.len() {
                    dialog.overwrite_flags = vec![true; conflicts.len()];
                }
                ui.add_space(4.0);
                ui.colored_label(
                    error_red(),
                    tr!(
                        "{} destination item(s) already exist - check items to overwrite:",
                        conflicts.len()
                    ),
                );
                egui::ScrollArea::vertical()
                    .max_height(160.0)
                    .show(ui, |ui| {
                        for (idx, conflict) in conflicts.iter().enumerate() {
                            if let Some(flag) = dialog.overwrite_flags.get_mut(idx) {
                                skin::checkbox(ui, flag, display_path(conflict));
                            }
                        }
                    });
                ui.add_space(4.0);
                skin::checkbox(
                    ui,
                    &mut dialog.queue_in_background,
                    tr!("Add to background queue (F2)"),
                );
                if is_plain_f2_pressed(ctx) {
                    dialog.queue_in_background = !dialog.queue_in_background;
                }
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    if skin::button_tone(ui, tr!("Apply choices"), Tone::Blue).clicked()
                        || enter_pressed(ctx)
                    {
                        match validate_transfer_target(dialog) {
                            Err(err) => dialog.error = Some(err),
                            Ok((dest, rename_to)) => {
                                let policy = policy_from_flags(&conflicts, &dialog.overwrite_flags);
                                outcome = Outcome::Transfer {
                                    kind: dialog.kind,
                                    panel: dialog.panel,
                                    sources: dialog.sources.clone(),
                                    dest_dir: dest,
                                    policy,
                                    cut_after_success: dialog.cut_after_success,
                                    rename_to,
                                    enqueue: dialog.queue_in_background,
                                };
                            }
                        }
                    }
                    if skin::button(ui, tr!("Overwrite all")).clicked() {
                        match validate_transfer_target(dialog) {
                            Err(err) => dialog.error = Some(err),
                            Ok((dest, rename_to)) => {
                                outcome = Outcome::Transfer {
                                    kind: dialog.kind,
                                    panel: dialog.panel,
                                    sources: dialog.sources.clone(),
                                    dest_dir: dest,
                                    policy: ConflictPolicy::Overwrite,
                                    cut_after_success: dialog.cut_after_success,
                                    rename_to,
                                    enqueue: dialog.queue_in_background,
                                };
                            }
                        }
                    }
                    if skin::button(ui, tr!("Skip all")).clicked() {
                        match validate_transfer_target(dialog) {
                            Err(err) => dialog.error = Some(err),
                            Ok((dest, rename_to)) => {
                                outcome = Outcome::Transfer {
                                    kind: dialog.kind,
                                    panel: dialog.panel,
                                    sources: dialog.sources.clone(),
                                    dest_dir: dest,
                                    policy: ConflictPolicy::Skip,
                                    cut_after_success: dialog.cut_after_success,
                                    rename_to,
                                    enqueue: dialog.queue_in_background,
                                };
                            }
                        }
                    }
                    if skin::button(ui, tr!("Cancel")).clicked() {
                        outcome = Outcome::Close;
                    }
                });
            } else {
                ui.add_space(6.0);
                let queue_hotkey = is_plain_f2_pressed(ctx);
                ui.horizontal(|ui| {
                    let fg_clicked =
                        skin::button_tone(ui, title, Tone::Blue).clicked() || enter_pressed(ctx);
                    let queue_clicked =
                        skin::button(ui, tr!("Queue (F2)")).clicked() || queue_hotkey;
                    if fg_clicked || queue_clicked {
                        let enqueue = queue_clicked && !fg_clicked;
                        match validate_transfer_target(dialog) {
                            Err(err) => {
                                dialog.error = Some(err);
                                dialog.conflicts = None;
                            }
                            Ok((dest_path, rename_to)) => {
                                // 改名模式只有單一來源；衝突清單以改名後的目的路徑為準。
                                let conflicts =
                                    match (rename_to.as_deref(), dialog.sources.as_slice()) {
                                        (Some(name), [src]) => {
                                            ops::collect_conflicts_to(src, &dest_path.join(name))
                                        }
                                        _ => ops::collect_conflicts(&dialog.sources, &dest_path),
                                    };
                                if conflicts.is_empty()
                                    || default_conflict != DefaultConflictPolicy::Ask
                                {
                                    let policy = match default_conflict {
                                        DefaultConflictPolicy::Skip => ConflictPolicy::Skip,
                                        DefaultConflictPolicy::Ask
                                        | DefaultConflictPolicy::Overwrite => {
                                            ConflictPolicy::Overwrite
                                        }
                                    };
                                    outcome = Outcome::Transfer {
                                        kind: dialog.kind,
                                        panel: dialog.panel,
                                        sources: dialog.sources.clone(),
                                        dest_dir: dest_path,
                                        policy,
                                        cut_after_success: dialog.cut_after_success,
                                        rename_to,
                                        enqueue,
                                    };
                                } else {
                                    dialog.overwrite_flags = vec![true; conflicts.len()];
                                    dialog.conflicts = Some(conflicts);
                                    dialog.queue_in_background = enqueue;
                                    dialog.error = None;
                                }
                            }
                        }
                    }
                    if skin::button(ui, tr!("Cancel")).clicked() {
                        outcome = Outcome::Close;
                    }
                });
            }
            ui.add_space(2.0);
            ui.label(
                RichText::new(if same_dir_rename {
                    tr!("The new name is created in the folder of the source item.")
                } else {
                    tr!("Destination may be an absolute path or relative to the source folder.")
                })
                .small()
                .color(text_gray()),
            );
        });
    outcome
}

/// 驗證對話框目前的輸入，回傳「實際目標資料夾」與「可選的新檔名」。
/// 新檔名只在同目錄複製改名模式（`rename_to` 為 Some），或複製單一檔案且目標檔名
/// 與來源不同時出現；其他情況驗證目標資料夾並沿用來源檔名。
fn validate_transfer_target(dialog: &TransferDialog) -> Result<(PathBuf, Option<String>), String> {
    if let Some(name) = &dialog.rename_to {
        let trimmed = name.trim();
        let Some(source) = dialog.sources.first() else {
            return Err(tr!("No file or folder selected to copy.").to_string());
        };
        if dialog.sources.len() != 1 {
            return Err(tr!("Copy with rename only works with one item at a time.").to_string());
        }
        ops::validate_item_name(trimmed)?;
        let dest = dialog.base_dir.join(trimmed);
        ops::validate_copy_to(source, &dest).map_err(|e| e.to_string())?;
        return Ok((dialog.base_dir.clone(), Some(trimmed.to_string())));
    }
    let mut dest = resolve_typed_path(&dialog.base_dir, &dialog.dest_dir);
    // 既有資料夾或以路徑分隔符結尾時視為目標資料夾，否則最後一段是檔名。
    if dialog.target_with_name
        && let [source] = dialog.sources.as_slice()
        && !dest.is_dir()
        && !dialog
            .dest_dir
            .trim()
            .trim_matches('"')
            .ends_with(std::path::is_separator)
        && let (Some(parent), Some(name)) = (dest.parent(), dest.file_name())
    {
        let parent = parent.to_path_buf();
        if source.file_name() != Some(name) {
            ops::validate_copy_to(source, &dest).map_err(|e| e.to_string())?;
            return Ok((parent, Some(name.to_string_lossy().into_owned())));
        }
        // 檔名沒改：與一般複製相同。
        dest = parent;
    }
    let validated = match dialog.kind {
        TransferKind::Copy => ops::validate_copy(&dialog.sources, &dest),
        TransferKind::Move => ops::validate_move_to_dir(&dialog.sources, &dest),
    };
    validated.map_err(|e| e.to_string())?;
    Ok((dest, None))
}

pub(crate) fn render_move_dialog(ctx: &egui::Context, dialog: &mut MoveDialog) -> Outcome {
    let mut outcome = Outcome::Keep;
    let title = if dialog.rename_in_place {
        tr!("Rename")
    } else {
        tr!("Move / Rename")
    };
    egui::Window::new(title)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(480.0)
        .show(ctx, |ui| {
            ui.label(tr!("Source: {}", display_path(&dialog.source)));
            ui.add_space(4.0);
            ui.label(tr!("Target path:"));
            let target_before = dialog.target.clone();
            let field = skin::field(
                ui,
                egui::TextEdit::singleline(&mut dialog.target)
                    .desired_width(440.0)
                    .font(TextStyle::Monospace),
            );
            autofocus(ui, &field, || {
                name_part(&dialog.target, dialog.source.is_dir())
            });
            if dialog.target != target_before {
                dialog.confirm_overwrite = None;
                dialog.error = None;
            }
            if let Some(err) = &dialog.error {
                ui.colored_label(error_red(), err);
            }
            ui.add_space(6.0);
            if let Some(existing) = dialog.confirm_overwrite.clone() {
                // 目標是既有檔案：和 Total Commander 一樣詢問是否覆寫（維持單列避免視窗高度跳動）。
                // Overwrite 明確走前景，Queue (F2) 明確走背景佇列，避免隱藏狀態混淆。
                let queue_hotkey = !dialog.rename_in_place && is_plain_f2_pressed(ctx);
                ui.horizontal(|ui| {
                    if skin::button_tone(ui, tr!("Overwrite"), Tone::Red).clicked()
                        || enter_pressed(ctx)
                    {
                        outcome = Outcome::Move {
                            panel: dialog.panel,
                            source: dialog.source.clone(),
                            target: existing.clone(),
                            base_dir: dialog.base_dir.clone(),
                            overwrite: true,
                            enqueue: false,
                        };
                    }
                    if !dialog.rename_in_place
                        && (skin::button(ui, tr!("Queue (F2)")).clicked() || queue_hotkey)
                    {
                        outcome = Outcome::Move {
                            panel: dialog.panel,
                            source: dialog.source.clone(),
                            target: existing.clone(),
                            base_dir: dialog.base_dir.clone(),
                            overwrite: true,
                            enqueue: true,
                        };
                    }
                    if skin::button(ui, tr!("Cancel")).clicked() {
                        outcome = Outcome::Close;
                    }
                });
                return;
            }
            let queue_hotkey = !dialog.rename_in_place && is_plain_f2_pressed(ctx);
            ui.horizontal(|ui| {
                let fg_clicked =
                    skin::button_tone(ui, title, Tone::Blue).clicked() || enter_pressed(ctx);
                let queue_clicked = !dialog.rename_in_place
                    && (skin::button(ui, tr!("Queue (F2)")).clicked() || queue_hotkey);
                if fg_clicked || queue_clicked {
                    let enqueue = queue_clicked && !fg_clicked;
                    let target = resolve_typed_path(&dialog.base_dir, &dialog.target);
                    let target_meta = std::fs::symlink_metadata(&target).ok();
                    let source_is_dir =
                        std::fs::symlink_metadata(&dialog.source).is_ok_and(|m| m.is_dir());
                    if dialog.target.trim().is_empty() {
                        dialog.error = Some(tr!("Enter a target path.").to_string());
                    } else if same_path(&dialog.source, &target) {
                        dialog.error =
                            Some(tr!("The new name is identical to the current name.").to_string());
                    } else if let Some(meta) = target_meta {
                        if meta.is_dir() {
                            // 同名資料夾 → 合併到其所在資料夾；其他既有資料夾 → 搬進該資料夾。
                            let same_name = source_is_dir
                                && same_path(
                                    Path::new(&dialog.source.file_name().unwrap_or_default()),
                                    Path::new(&target.file_name().unwrap_or_default()),
                                );
                            let dest_dir = if same_name {
                                target
                                    .parent()
                                    .map(Path::to_path_buf)
                                    .unwrap_or(target.clone())
                            } else {
                                target.clone()
                            };
                            outcome = Outcome::MoveIntoFolder {
                                panel: dialog.panel,
                                source: dialog.source.clone(),
                                base_dir: dialog.base_dir.clone(),
                                dest_dir,
                                enqueue,
                            };
                        } else {
                            dialog.error =
                                Some(tr!("The target already exists. Overwrite it?").to_string());
                            dialog.confirm_overwrite = Some(target);
                        }
                    } else if !target.parent().map(|p| p.is_dir()).unwrap_or(false) {
                        dialog.error = Some(tr!("The target folder does not exist.").to_string());
                    } else {
                        outcome = Outcome::Move {
                            panel: dialog.panel,
                            source: dialog.source.clone(),
                            target: PathBuf::from(dialog.target.clone()),
                            base_dir: dialog.base_dir.clone(),
                            overwrite: false,
                            enqueue,
                        };
                    }
                }
                if skin::button(ui, tr!("Cancel")).clicked() {
                    outcome = Outcome::Close;
                }
            });
        });
    outcome
}
