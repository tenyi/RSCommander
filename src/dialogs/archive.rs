//! Extract、Pack 與封存檔密碼對話框。

use std::path::{Path, PathBuf};

use eframe::egui::{self, Align2, Color32, RichText, TextStyle};

use crate::app::{
    AfterPassword, Outcome, error_red, is_plain_f2_pressed, policy_from_flags, resolve_typed_path,
    text_gray,
};
use crate::core::archive::{
    PackFormat, PasswordStatus, check_archive_password, collect_archive_conflicts,
    strip_archive_extension,
};
use crate::core::format::display_path;
use crate::core::ops::ConflictPolicy;
use crate::core::platform::{is_same_or_inside, same_path};
use crate::dialogs::focus::{autofocus, enter_pressed, name_part, whole};
use crate::skin::{self, Tone};

pub(crate) struct ExtractDialog {
    pub(crate) panel: usize,
    pub(crate) zip_path: PathBuf,
    pub(crate) selections: Vec<String>,
    pub(crate) base_dir: PathBuf,
    pub(crate) dest_dir: String,
    pub(crate) conflicts: Option<Vec<PathBuf>>,
    pub(crate) overwrite_flags: Vec<bool>,
    pub(crate) error: Option<String>,
    /// 衝突確認後是否送入背景作業佇列而非前景執行。
    pub(crate) queue_in_background: bool,
    /// 選取含加密項目，需要顯示密碼欄位。
    pub(crate) ask_password: bool,
    pub(crate) password: String,
}

/// 詢問加密封存檔密碼的對話框狀態。
pub(crate) struct ArchivePasswordDialog {
    pub(crate) zip_path: PathBuf,
    pub(crate) next: AfterPassword,
    pub(crate) password: String,
    pub(crate) error: Option<String>,
}

pub(crate) struct PackDialog {
    pub(crate) panel: usize,
    pub(crate) sources: Vec<PathBuf>,
    pub(crate) base_dir: PathBuf,
    pub(crate) zip_path: String,
    pub(crate) format: PackFormat,
    pub(crate) compress: bool,
    pub(crate) password: String,
    pub(crate) error: Option<String>,
}

/// 選取是否含有尚無有效密碼的加密項目；讀取失敗時交由後續動作回報錯誤。
pub(crate) fn needs_archive_password(zip_path: &Path, selections: &[String]) -> bool {
    matches!(
        check_archive_password(zip_path, selections, None),
        Ok(PasswordStatus::Required | PasswordStatus::Wrong)
    )
}

/// 驗證輸入的密碼並記住；失敗時回傳要顯示的錯誤訊息。
pub(crate) fn accept_archive_password(
    zip_path: &Path,
    selections: &[String],
    password: &str,
) -> Result<(), String> {
    match check_archive_password(zip_path, selections, Some(password)) {
        Ok(PasswordStatus::Ready) => Ok(()),
        Ok(PasswordStatus::Required) => Err(tr!("Enter the archive password.").to_string()),
        Ok(PasswordStatus::Wrong) => {
            Err(tr!("Wrong password, or the archive is damaged.").to_string())
        }
        Err(err) => Err(tr!("Cannot read archive: {}", err)),
    }
}

pub(crate) fn render_archive_password_dialog(
    ctx: &egui::Context,
    dialog: &mut ArchivePasswordDialog,
) -> Outcome {
    let mut outcome = Outcome::Keep;
    egui::Window::new(tr!("Archive password"))
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(420.0)
        .show(ctx, |ui| {
            ui.label(tr!("Archive: {}", display_path(&dialog.zip_path)));
            if let AfterPassword::View { inner_path, .. } = &dialog.next {
                ui.label(tr!("Encrypted entry: {}", inner_path));
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(tr!("Password:"));
                let field = skin::field(
                    ui,
                    egui::TextEdit::singleline(&mut dialog.password)
                        .password(true)
                        .desired_width(260.0),
                );
                autofocus(ui, &field, || whole(&dialog.password));
            });
            if let Some(err) = &dialog.error {
                ui.colored_label(error_red(), err);
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let go =
                    skin::button_tone(ui, tr!("OK"), Tone::Blue).clicked() || enter_pressed(ctx);
                if skin::button(ui, tr!("Cancel")).clicked() {
                    outcome = Outcome::Close;
                } else if go {
                    let selections = match &dialog.next {
                        AfterPassword::View { inner_path, .. } => std::slice::from_ref(inner_path),
                        AfterPassword::Test { selections } => selections,
                        _ => &[],
                    };
                    match accept_archive_password(&dialog.zip_path, selections, &dialog.password) {
                        Err(err) => dialog.error = Some(err),
                        Ok(()) => {
                            outcome = Outcome::ArchivePasswordAccepted {
                                zip_path: dialog.zip_path.clone(),
                                next: dialog.next.clone(),
                            };
                        }
                    }
                }
            });
            ui.label(
                RichText::new(tr!(
                    "The password is kept in memory only until the program exits."
                ))
                .small()
                .color(text_gray()),
            );
        });
    outcome
}

fn validate_extract_target(dialog: &ExtractDialog) -> Result<PathBuf, String> {
    let dest = resolve_typed_path(&dialog.base_dir, &dialog.dest_dir);
    let meta = std::fs::metadata(&dest)
        .map_err(|_| tr!("Target folder not found: {}", display_path(&dest)))?;
    if !meta.is_dir() {
        return Err(tr!("The target is not a folder.").to_string());
    }
    Ok(dest)
}

pub(crate) fn render_extract_dialog(ctx: &egui::Context, dialog: &mut ExtractDialog) -> Outcome {
    let mut outcome = Outcome::Keep;
    egui::Window::new(tr!("Extract from archive"))
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(520.0)
        .show(ctx, |ui| {
            ui.label(tr!("Archive: {}", display_path(&dialog.zip_path)));
            ui.label(tr!(
                "{} selected item(s) to extract:", dialog.selections.len()));
            for selection in dialog.selections.iter().take(4) {
                ui.label(format!("  - {selection}"));
            }
            if dialog.selections.len() > 4 {
                ui.label(tr!("  ... and {} more", dialog.selections.len() - 4));
            }
            ui.add_space(6.0);
            let dest_before = dialog.dest_dir.clone();
            let password_first = dialog.ask_password && dialog.conflicts.is_none();
            ui.horizontal(|ui| {
                ui.label(tr!("Target folder:"));
                let field = skin::field(ui, egui::TextEdit::singleline(&mut dialog.dest_dir)
                        .desired_width(360.0)
                        .font(TextStyle::Monospace),
                );
                if !password_first {
                    autofocus(ui, &field, || whole(&dialog.dest_dir));
                }
            });
            if dialog.dest_dir != dest_before {
                dialog.conflicts = None;
                dialog.error = None;
            }
            if password_first {
                ui.horizontal(|ui| {
                    ui.label(tr!("Password:"));
                    let field = skin::field(
                        ui,
                        egui::TextEdit::singleline(&mut dialog.password)
                            .password(true)
                            .desired_width(260.0),
                    );
                    autofocus(ui, &field, || whole(&dialog.password));
                });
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
                        "{} destination item(s) already exist - check items to overwrite:", conflicts.len()),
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
                        match validate_extract_target(dialog) {
                            Err(err) => dialog.error = Some(err),
                            Ok(dest) => {
                                let policy =
                                    policy_from_flags(&conflicts, &dialog.overwrite_flags);
                                outcome = Outcome::Extract {
                                    panel: dialog.panel,
                                    zip_path: dialog.zip_path.clone(),
                                    selections: dialog.selections.clone(),
                                    dest_dir: dest,
                                    policy,
                                    enqueue: dialog.queue_in_background,
                                };
                            }
                        }
                    }
                    if skin::button(ui, tr!("Overwrite all")).clicked()
                        && let Ok(dest) = validate_extract_target(dialog) {
                            outcome = Outcome::Extract {
                                panel: dialog.panel,
                                zip_path: dialog.zip_path.clone(),
                                selections: dialog.selections.clone(),
                                dest_dir: dest,
                                policy: ConflictPolicy::Overwrite,
                                enqueue: dialog.queue_in_background,
                            };
                        }
                    if skin::button(ui, tr!("Skip all")).clicked()
                        && let Ok(dest) = validate_extract_target(dialog) {
                            outcome = Outcome::Extract {
                                panel: dialog.panel,
                                zip_path: dialog.zip_path.clone(),
                                selections: dialog.selections.clone(),
                                dest_dir: dest,
                                policy: ConflictPolicy::Skip,
                                enqueue: dialog.queue_in_background,
                            };
                        }
                    if skin::button(ui, tr!("Cancel")).clicked() {
                        outcome = Outcome::Close;
                    }
                });
            } else {
                ui.add_space(6.0);
                let queue_hotkey = is_plain_f2_pressed(ctx);
                ui.horizontal(|ui| {
                    let fg_clicked = skin::button_tone(ui, tr!("Extract"), Tone::Blue).clicked()
                        || enter_pressed(ctx);
                    let queue_clicked =
                        skin::button(ui, tr!("Queue (F2)")).clicked() || queue_hotkey;
                    if fg_clicked || queue_clicked {
                        let enqueue = queue_clicked && !fg_clicked;
                        let target = validate_extract_target(dialog).and_then(|dest| {
                            if dialog.ask_password {
                                accept_archive_password(
                                    &dialog.zip_path,
                                    &dialog.selections,
                                    &dialog.password,
                                )?;
                            }
                            Ok(dest)
                        });
                        match target {
                            Err(err) => dialog.error = Some(err),
                            Ok(dest_path) => {
                                match collect_archive_conflicts(
                                    &dialog.zip_path,
                                    &dialog.selections,
                                    &dest_path,
                                ) {
                                    Err(err) => {
                                        dialog.error =
                                            Some(tr!("Cannot read archive: {}", err));
                                    }
                                    Ok(conflicts) => {
                                        if conflicts.is_empty() {
                                            outcome = Outcome::Extract {
                                                panel: dialog.panel,
                                                zip_path: dialog.zip_path.clone(),
                                                selections: dialog.selections.clone(),
                                                dest_dir: dest_path,
                                                policy: ConflictPolicy::Overwrite,
                                                enqueue,
                                            };
                                        } else {
                                            dialog.overwrite_flags =
                                                vec![true; conflicts.len()];
                                            dialog.conflicts = Some(conflicts);
                                            dialog.queue_in_background = enqueue;
                                            dialog.error = None;
                                        }
                                    }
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
                RichText::new(
                    tr!("Extraction runs in the background with progress and Cancel. Unsafe paths are skipped."),
                )
                .small()
                .color(text_gray()),
            );
        });
    outcome
}

/// 取得封存檔對應的解壓子資料夾主檔名（正確移除 `.tar.zst` 等複合副檔名）。
pub(crate) fn archive_folder_stem(path: &Path) -> Option<String> {
    let fname = path.file_name()?.to_string_lossy().into_owned();
    let stripped = strip_archive_extension(&fname);
    let stem = if stripped.len() < fname.len() {
        stripped.to_string()
    } else {
        path.file_stem()?.to_string_lossy().into_owned()
    };
    (!stem.is_empty()).then_some(stem)
}

/// 切換 Pack 格式時替換目標路徑的封存副檔名。
pub(crate) fn replace_pack_extension(path_text: &str, new_format: PackFormat) -> String {
    let trimmed = path_text.trim();
    let base = strip_archive_extension(trimmed);
    format!("{base}.{}", new_format.extension())
}

pub(crate) fn render_pack_dialog(ctx: &egui::Context, dialog: &mut PackDialog) -> Outcome {
    let mut outcome = Outcome::Keep;
    egui::Window::new(tr!("Pack Archive"))
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(540.0)
        .show(ctx, |ui| {
            skin::dialog_header_strip(ui, tr!("Pack Archive"));
            ui.label(tr!(
                "Pack {} item(s) into an archive:",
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
            let prev_format = dialog.format;
            ui.horizontal(|ui| {
                ui.label(tr!("Format:"));
                egui::ComboBox::from_id_salt("pack_format_combo")
                    .width(240.0)
                    .selected_text(dialog.format.label())
                    .show_ui(ui, |ui| {
                        for fmt in PackFormat::ALL {
                            ui.selectable_value(&mut dialog.format, fmt, fmt.label());
                        }
                    });
            });
            if dialog.format != prev_format {
                dialog.zip_path = replace_pack_extension(&dialog.zip_path, dialog.format);
                dialog.error = None;
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(tr!("Archive file:"));
                let field = skin::field(
                    ui,
                    egui::TextEdit::singleline(&mut dialog.zip_path)
                        .desired_width(400.0)
                        .font(TextStyle::Monospace),
                );
                autofocus(ui, &field, || name_part(&dialog.zip_path, false));
            });
            skin::checkbox(
                ui,
                &mut dialog.compress,
                tr!("Compress contents (unchecked = store / fastest)"),
            );
            if dialog.format.supports_password() {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(tr!("Password (optional):"));
                    skin::field(
                        ui,
                        egui::TextEdit::singleline(&mut dialog.password)
                            .password(true)
                            .desired_width(260.0)
                            .hint_text(tr!("Leave empty for no encryption")),
                    );
                });
                if dialog.format == PackFormat::Zip && !dialog.password.is_empty() {
                    ui.label(
                        RichText::new(tr!(
                            "ZIP encrypts contents only; file names stay visible. Use 7z to hide them."
                        ))
                        .small()
                        .color(text_gray()),
                    );
                }
            }
            let target_preview = resolve_typed_path(&dialog.base_dir, &dialog.zip_path);
            if target_preview.exists() {
                ui.colored_label(
                    Color32::from_rgb(180, 100, 0),
                    tr!("Target exists and will be overwritten when packing succeeds."),
                );
            }
            if let Some(err) = &dialog.error {
                ui.colored_label(error_red(), err);
            }
            ui.add_space(6.0);
            let queue_hotkey = is_plain_f2_pressed(ctx);
            ui.horizontal(|ui| {
                let fg_clicked =
                    skin::button_tone(ui, tr!("Pack"), Tone::Blue).clicked() || enter_pressed(ctx);
                let queue_clicked = skin::button(ui, tr!("Queue (F2)")).clicked() || queue_hotkey;
                if fg_clicked || queue_clicked {
                    let enqueue = queue_clicked && !fg_clicked;
                    let text = dialog.zip_path.trim().trim_matches('"');
                    if text.is_empty() {
                        dialog.error = Some(tr!("Enter an archive file path.").to_string());
                    } else if dialog.format == PackFormat::Zst
                        && (dialog.sources.len() != 1 || dialog.sources[0].is_dir())
                    {
                        dialog.error = Some(
                            tr!("Single-file .zst only supports one regular file. Use .tar.zst for folders or multiple items.")
                                .to_string(),
                        );
                    } else {
                        let target = resolve_typed_path(&dialog.base_dir, text);
                        if target.is_dir() {
                            dialog.error = Some(tr!("The target is a folder.").to_string());
                        } else if !target.parent().map(|p| p.is_dir()).unwrap_or(false) {
                            dialog.error =
                                Some(tr!("The target folder does not exist.").to_string());
                        } else if let Some(source) = dialog
                            .sources
                            .iter()
                            .find(|source| same_path(source, &target))
                        {
                            dialog.error = Some(tr!(
                                "The archive cannot be one of the packed files: {}",
                                display_path(source)
                            ));
                        } else if let Some(source) = dialog
                            .sources
                            .iter()
                            .find(|source| source.is_dir() && is_same_or_inside(source, &target))
                        {
                            dialog.error = Some(tr!(
                                "Cannot create an archive inside a folder being packed: {}",
                                display_path(source)
                            ));
                        } else {
                            outcome = Outcome::Pack {
                                panel: dialog.panel,
                                zip_path: target,
                                sources: dialog.sources.clone(),
                                format: dialog.format,
                                compress: dialog.compress,
                                password: if dialog.format.supports_password() {
                                    dialog.password.clone()
                                } else {
                                    String::new()
                                },
                                enqueue,
                            };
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
                    "Archive creation runs in the background with progress and Cancel."
                ))
                .small()
                .color(text_gray()),
            );
        });
    outcome
}
