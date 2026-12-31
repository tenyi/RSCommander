//! 建立資料夾、建立檔案與刪除對話框。

use std::path::PathBuf;

use eframe::egui::{self, Align2, TextStyle};

use crate::app::{Outcome, error_red};
use crate::core::format::display_path;
use crate::core::ops;
use crate::core::remote::{RemoteConnectionSpec, RemoteItem, validate_remote_segment};
use crate::dialogs::focus::{autofocus, enter_pressed, focus_buttons, name_part};
use crate::panel::RemoteLocation;
use crate::skin::{self, Tone};

pub(crate) struct MkdirDialog {
    pub(crate) panel: usize,
    pub(crate) parent: PathBuf,
    pub(crate) name: String,
    pub(crate) error: Option<String>,
    /// 若在遠端面板建資料夾，保存遠端位置。
    pub(crate) remote: Option<RemoteLocation>,
}

pub(crate) struct NewFileDialog {
    pub(crate) panel: usize,
    pub(crate) parent: PathBuf,
    pub(crate) name: String,
    pub(crate) error: Option<String>,
}

pub(crate) struct DeleteDialog {
    pub(crate) targets: Vec<PathBuf>,
    pub(crate) permanent: bool,
    /// 若在遠端面板刪除，保存連線規格與遠端項目清單。
    pub(crate) remote: Option<(RemoteConnectionSpec, Vec<RemoteItem>)>,
}

pub(crate) fn render_mkdir_dialog(ctx: &egui::Context, dialog: &mut MkdirDialog) -> Outcome {
    let mut outcome = Outcome::Keep;
    egui::Window::new(tr!("New Folder"))
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(420.0)
        .show(ctx, |ui| {
            ui.label(tr!("Create folder in: {}", display_path(&dialog.parent)));
            ui.add_space(4.0);
            let field = skin::field(
                ui,
                egui::TextEdit::singleline(&mut dialog.name)
                    .desired_width(380.0)
                    .font(TextStyle::Monospace),
            );
            autofocus(ui, &field, || name_part(&dialog.name, true));
            if let Some(err) = &dialog.error {
                ui.colored_label(error_red(), err);
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if skin::button_tone(ui, tr!("Create"), Tone::Blue).clicked() || enter_pressed(ctx)
                {
                    if let Some(rem) = dialog.remote.clone() {
                        match validate_remote_segment(&dialog.name) {
                            Err(err) => dialog.error = Some(err.to_string()),
                            Ok(valid) => {
                                outcome = Outcome::CreateDir {
                                    panel: dialog.panel,
                                    parent: dialog.parent.clone(),
                                    name: valid.to_string(),
                                    remote: Some(rem),
                                };
                            }
                        }
                    } else {
                        match ops::validate_item_name(&dialog.name) {
                            Err(err) => dialog.error = Some(err),
                            Ok(()) => {
                                let path = dialog.parent.join(dialog.name.trim());
                                if path.exists() {
                                    dialog.error = Some(
                                        tr!("An item with this name already exists.").to_string(),
                                    );
                                } else {
                                    outcome = Outcome::CreateDir {
                                        panel: dialog.panel,
                                        parent: dialog.parent.clone(),
                                        name: dialog.name.trim().to_string(),
                                        remote: None,
                                    };
                                }
                            }
                        }
                    }
                }
                if skin::button(ui, tr!("Cancel")).clicked() {
                    outcome = Outcome::Close;
                }
            });
        });
    outcome
}

pub(crate) fn render_new_file_dialog(ctx: &egui::Context, dialog: &mut NewFileDialog) -> Outcome {
    let mut outcome = Outcome::Keep;
    egui::Window::new(tr!("New Text File"))
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(420.0)
        .show(ctx, |ui| {
            ui.label(tr!("Create file in: {}", display_path(&dialog.parent)));
            ui.add_space(4.0);
            let field = skin::field(
                ui,
                egui::TextEdit::singleline(&mut dialog.name)
                    .desired_width(380.0)
                    .font(TextStyle::Monospace),
            );
            autofocus(ui, &field, || name_part(&dialog.name, false));
            if let Some(err) = &dialog.error {
                ui.colored_label(error_red(), err);
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if skin::button_tone(ui, tr!("Create and edit"), Tone::Blue).clicked()
                    || enter_pressed(ctx)
                {
                    match ops::validate_item_name(&dialog.name) {
                        Err(err) => dialog.error = Some(err),
                        Ok(()) => {
                            let path = dialog.parent.join(dialog.name.trim());
                            if path.exists() {
                                dialog.error =
                                    Some(tr!("An item with this name already exists.").to_string());
                            } else {
                                outcome = Outcome::CreateFile {
                                    panel: dialog.panel,
                                    parent: dialog.parent.clone(),
                                    name: dialog.name.trim().to_string(),
                                };
                            }
                        }
                    }
                }
                if skin::button(ui, tr!("Cancel")).clicked() {
                    outcome = Outcome::Close;
                }
            });
        });
    outcome
}

pub(crate) fn render_delete_dialog(ctx: &egui::Context, dialog: &mut DeleteDialog) -> Outcome {
    let mut outcome = Outcome::Keep;
    let title = if dialog.permanent {
        tr!("Delete permanently")
    } else {
        tr!("Delete")
    };
    egui::Window::new(title)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(420.0)
        .show(ctx, |ui| {
            ui.label(tr!(
                "{} item(s) selected for deletion:",
                dialog.targets.len()
            ));
            for target in dialog.targets.iter().take(5) {
                let name = target
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| display_path(target));
                ui.label(format!("  - {name}"));
            }
            if dialog.targets.len() > 5 {
                ui.label(tr!("  ... and {} more", dialog.targets.len() - 5));
            }
            ui.add_space(4.0);
            if dialog.permanent {
                ui.colored_label(error_red(), tr!("These items will be permanently deleted."));
            } else {
                ui.label(tr!("These items will be moved to the Recycle Bin."));
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let button_text = if dialog.permanent {
                    tr!("Delete permanently")
                } else {
                    tr!("Delete")
                };
                let delete = skin::button_tone(ui, button_text, Tone::Red);
                if delete.clicked() {
                    outcome = Outcome::Delete {
                        targets: dialog.targets.clone(),
                        permanent: dialog.permanent,
                        remote: dialog.remote.clone(),
                    };
                }
                let cancel = skin::button(ui, tr!("Cancel"));
                if cancel.clicked() {
                    outcome = Outcome::Close;
                }
                // 預設焦點放在刪除按鈕，Enter 可直接確認；Tab 到取消後 Enter 則是取消。
                focus_buttons(ui, &[&delete, &cancel], 0);
            });
        });
    outcome
}
