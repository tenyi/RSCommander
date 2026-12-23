//! 選取遮罩、快速篩選、磁碟機、命令歷史與訊息對話框。

use std::path::PathBuf;

use eframe::egui::{self, Align2, Key, RichText, TextStyle};

use crate::app::{LEFT, Outcome};
use crate::core::format::format_size_short;
use crate::core::platform::DriveInfo;
use crate::skin::{self, Tone};

pub(crate) struct SelectMaskDialog {
    pub(crate) panel: usize,
    /// 由「選取」或「取消選取」指令開啟：決定主要按鈕與 Enter 的動作。
    pub(crate) select: bool,
    pub(crate) mask: String,
}

pub(crate) struct QuickFilterDialog {
    pub(crate) panel: usize,
    pub(crate) mask: String,
}

pub(crate) struct DrivesDialog {
    pub(crate) panel: usize,
    pub(crate) drives: Vec<DriveInfo>,
}

pub(crate) struct CommandHistoryDialog {
    pub(crate) history: Vec<String>,
}

pub(crate) struct MessageDialog {
    pub(crate) title: String,
    pub(crate) text: String,
}

pub(crate) fn render_select_mask_dialog(
    ctx: &egui::Context,
    dialog: &mut SelectMaskDialog,
) -> Outcome {
    let mut outcome = Outcome::Keep;
    egui::Window::new(tr!("Select by mask"))
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(400.0)
        .show(ctx, |ui| {
            ui.label(tr!("File mask (wildcards * and ?, separate with ;):"));
            skin::field(
                ui,
                egui::TextEdit::singleline(&mut dialog.mask)
                    .desired_width(360.0)
                    .font(TextStyle::Monospace),
            );
            ui.add_space(6.0);
            let tone = |primary: bool| if primary { Tone::Blue } else { Tone::Silver };
            let enter = ui.input(|i| i.key_pressed(Key::Enter));
            ui.horizontal(|ui| {
                let select_clicked =
                    skin::button_tone(ui, tr!("Select matching"), tone(dialog.select)).clicked();
                let deselect_clicked =
                    skin::button_tone(ui, tr!("Deselect matching"), tone(!dialog.select)).clicked();
                if select_clicked || deselect_clicked || enter {
                    outcome = Outcome::SelectMask {
                        panel: dialog.panel,
                        mask: dialog.mask.clone(),
                        select: if select_clicked || deselect_clicked {
                            select_clicked
                        } else {
                            dialog.select
                        },
                    };
                }
                if skin::button(ui, tr!("Cancel")).clicked() {
                    outcome = Outcome::Close;
                }
            });
        });
    outcome
}

pub(crate) fn render_quick_filter_dialog(
    ctx: &egui::Context,
    dialog: &mut QuickFilterDialog,
) -> Outcome {
    let mut outcome = Outcome::Keep;
    egui::Window::new(tr!("Quick Filter"))
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(400.0)
        .show(ctx, |ui| {
            ui.label(tr!(
                "Show only files matching this mask (empty = all files). Folders stay visible."
            ));
            skin::field(
                ui,
                egui::TextEdit::singleline(&mut dialog.mask)
                    .desired_width(360.0)
                    .font(TextStyle::Monospace),
            );
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if skin::button_tone(ui, tr!("Apply"), Tone::Blue).clicked() {
                    outcome = Outcome::QuickFilter {
                        panel: dialog.panel,
                        mask: Some(dialog.mask.trim().to_string()),
                    };
                }
                if skin::button(ui, tr!("Clear filter")).clicked() {
                    outcome = Outcome::QuickFilter {
                        panel: dialog.panel,
                        mask: None,
                    };
                }
                if skin::button(ui, tr!("Cancel")).clicked() {
                    outcome = Outcome::Close;
                }
            });
        });
    outcome
}

pub(crate) fn render_drives_dialog(ctx: &egui::Context, dialog: &mut DrivesDialog) -> Outcome {
    let mut outcome = Outcome::Keep;
    let title = if dialog.panel == LEFT {
        tr!("Drive - left panel")
    } else {
        tr!("Drive - right panel")
    };
    egui::Window::new(title)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(380.0)
        .show(ctx, |ui| {
            if dialog.drives.is_empty() {
                ui.label(tr!("No drives were found."));
            }
            for drive in &dialog.drives {
                let mut text = format!("{}  ({})", drive.root, drive.kind);
                if let Some(free) = drive.free_bytes {
                    text.push_str(&tr!("  - {} free", format_size_short(free)));
                }
                if ui
                    .add(egui::Button::new(RichText::new(text).monospace()).frame(false))
                    .clicked()
                {
                    outcome = Outcome::Navigate {
                        panel: dialog.panel,
                        path: PathBuf::from(&drive.root),
                    };
                }
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if skin::button(ui, tr!("Cancel")).clicked() {
                    outcome = Outcome::Close;
                }
            });
        });
    outcome
}

pub(crate) fn render_command_history_dialog(
    ctx: &egui::Context,
    dialog: &mut CommandHistoryDialog,
) -> Outcome {
    let mut outcome = Outcome::Keep;
    egui::Window::new(tr!("Command history"))
        .collapsible(false)
        .resizable(true)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(540.0)
        .show(ctx, |ui| {
            egui::ScrollArea::vertical()
                .max_height(300.0)
                .show(ui, |ui| {
                    for command in dialog.history.iter().rev() {
                        if ui
                            .add(egui::Button::new(RichText::new(command).monospace()).frame(false))
                            .clicked()
                        {
                            outcome = Outcome::SetCommandLine(command.clone());
                        }
                    }
                });
            ui.separator();
            if skin::button(ui, tr!("Close")).clicked() {
                outcome = Outcome::Close;
            }
        });
    outcome
}

pub(crate) fn render_message_dialog(ctx: &egui::Context, dialog: &mut MessageDialog) -> Outcome {
    let mut outcome = Outcome::Keep;
    egui::Window::new(&dialog.title)
        .collapsible(false)
        .resizable(true)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(520.0)
        .default_height(260.0)
        .show(ctx, |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .max_height(420.0)
                .show(ui, |ui| {
                    ui.add(egui::Label::new(
                        RichText::new(&dialog.text).monospace().size(12.0),
                    ));
                });
            ui.separator();
            ui.horizontal(|ui| {
                if skin::button_tone(ui, tr!("OK"), Tone::Blue).clicked() {
                    outcome = Outcome::Close;
                }
            });
        });
    if ctx.input(|i| i.key_pressed(Key::Enter)) {
        return Outcome::Close;
    }
    outcome
}
