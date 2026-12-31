//! 修改檔案屬性／權限／時間戳（Change Attributes）與建立連結（Create Link）對話框。

use std::path::PathBuf;
use std::time::SystemTime;

use eframe::egui::{self, Align2, RichText, TextStyle};

use crate::app::{Outcome, error_red, text_gray};
use crate::core::attrs::{AttrChange, parse_datetime_input, parse_unix_mode};
use crate::core::format::{display_path, format_datetime};
use crate::core::ops::LinkKind;
use crate::dialogs::focus::{autofocus, enter_pressed, name_part};
use crate::skin::{self, Tone};

pub(crate) struct ChangeAttrsDialog {
    pub(crate) panel: usize,
    pub(crate) targets: Vec<PathBuf>,
    pub(crate) has_dirs: bool,
    pub(crate) change_readonly: bool,
    pub(crate) readonly: bool,
    #[cfg(windows)]
    pub(crate) change_hidden: bool,
    #[cfg(windows)]
    pub(crate) hidden: bool,
    #[cfg(windows)]
    pub(crate) change_archive: bool,
    #[cfg(windows)]
    pub(crate) archive: bool,
    #[cfg(windows)]
    pub(crate) change_system: bool,
    #[cfg(windows)]
    pub(crate) system: bool,
    #[cfg(unix)]
    pub(crate) change_unix_mode: bool,
    #[cfg(unix)]
    pub(crate) unix_mode_text: String,
    pub(crate) change_modified: bool,
    pub(crate) modified_text: String,
    pub(crate) recursive: bool,
    pub(crate) error: Option<String>,
}

pub(crate) struct CreateLinkDialog {
    pub(crate) panel: usize,
    pub(crate) target: PathBuf,
    pub(crate) target_is_dir: bool,
    pub(crate) kind: LinkKind,
    pub(crate) link_path: String,
    pub(crate) error: Option<String>,
}

pub(crate) fn render_change_attrs_dialog(
    ctx: &egui::Context,
    dialog: &mut ChangeAttrsDialog,
) -> Outcome {
    let mut outcome = Outcome::Keep;
    egui::Window::new(tr!("Change Attributes"))
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(440.0)
        .show(ctx, |ui| {
            let summary = if dialog.targets.len() == 1 {
                dialog.targets[0]
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| display_path(&dialog.targets[0]))
            } else {
                tr!("{} item(s)", dialog.targets.len())
            };
            skin::dialog_header_strip(ui, tr!("Change Attributes"));
            ui.label(RichText::new(tr!("Target: {}", summary)).strong());
            ui.add_space(6.0);

            ui.horizontal(|ui| {
                skin::checkbox(ui, &mut dialog.change_readonly, tr!("Read-only:"));
                ui.add_enabled_ui(dialog.change_readonly, |ui| {
                    skin::checkbox(ui, &mut dialog.readonly, tr!("Enabled"));
                });
            });

            #[cfg(windows)]
            {
                ui.horizontal(|ui| {
                    skin::checkbox(ui, &mut dialog.change_hidden, tr!("Hidden:"));
                    ui.add_enabled_ui(dialog.change_hidden, |ui| {
                        skin::checkbox(ui, &mut dialog.hidden, tr!("Enabled"));
                    });
                });
                ui.horizontal(|ui| {
                    skin::checkbox(ui, &mut dialog.change_archive, tr!("Archive:"));
                    ui.add_enabled_ui(dialog.change_archive, |ui| {
                        skin::checkbox(ui, &mut dialog.archive, tr!("Enabled"));
                    });
                });
                ui.horizontal(|ui| {
                    skin::checkbox(ui, &mut dialog.change_system, tr!("System:"));
                    ui.add_enabled_ui(dialog.change_system, |ui| {
                        skin::checkbox(ui, &mut dialog.system, tr!("Enabled"));
                    });
                });
            }

            #[cfg(unix)]
            {
                ui.horizontal(|ui| {
                    skin::checkbox(
                        ui,
                        &mut dialog.change_unix_mode,
                        tr!("Permissions (chmod):"),
                    );
                    ui.add_enabled_ui(dialog.change_unix_mode, |ui| {
                        skin::field(
                            ui,
                            egui::TextEdit::singleline(&mut dialog.unix_mode_text)
                                .desired_width(80.0)
                                .font(TextStyle::Monospace),
                        );
                    });
                    if let Ok(mode) = parse_unix_mode(&dialog.unix_mode_text) {
                        ui.label(
                            RichText::new(format_rwx(mode))
                                .monospace()
                                .small()
                                .color(text_gray()),
                        );
                    }
                });
            }

            ui.separator();
            ui.horizontal(|ui| {
                skin::checkbox(ui, &mut dialog.change_modified, tr!("Modified date/time:"));
                ui.add_enabled_ui(dialog.change_modified, |ui| {
                    skin::field(
                        ui,
                        egui::TextEdit::singleline(&mut dialog.modified_text)
                            .desired_width(170.0)
                            .font(TextStyle::Monospace)
                            .hint_text("YYYY-MM-DD HH:MM:SS"),
                    );
                    if skin::button(ui, tr!("Now")).clicked() {
                        dialog.modified_text =
                            format!("{}:00", format_datetime(Some(SystemTime::now())));
                    }
                });
            });

            if dialog.has_dirs {
                ui.add_space(4.0);
                skin::checkbox(
                    ui,
                    &mut dialog.recursive,
                    tr!("Apply recursively to subfolders"),
                );
            }

            if let Some(err) = &dialog.error {
                ui.add_space(4.0);
                ui.colored_label(error_red(), err);
            }

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if skin::button_tone(ui, tr!("Apply"), Tone::Blue).clicked() || enter_pressed(ctx) {
                    match build_attr_change(dialog) {
                        Ok(change) => {
                            outcome = Outcome::ChangeAttributes {
                                panel: dialog.panel,
                                targets: dialog.targets.clone(),
                                change,
                            };
                        }
                        Err(msg) => dialog.error = Some(msg),
                    }
                }
                if skin::button(ui, tr!("Cancel")).clicked() {
                    outcome = Outcome::Close;
                }
            });
        });
    outcome
}

fn build_attr_change(dialog: &ChangeAttrsDialog) -> Result<AttrChange, String> {
    let modified = if dialog.change_modified {
        Some(parse_datetime_input(&dialog.modified_text)?)
    } else {
        None
    };

    #[cfg(unix)]
    let unix_mode = if dialog.change_unix_mode {
        Some(parse_unix_mode(&dialog.unix_mode_text)?)
    } else {
        None
    };
    #[cfg(not(unix))]
    let unix_mode = {
        let _ = parse_unix_mode;
        None
    };

    #[cfg(windows)]
    let (hidden, archive, system) = (
        dialog.change_hidden.then_some(dialog.hidden),
        dialog.change_archive.then_some(dialog.archive),
        dialog.change_system.then_some(dialog.system),
    );
    #[cfg(not(windows))]
    let (hidden, archive, system) = (None, None, None);

    let change = AttrChange {
        readonly: dialog.change_readonly.then_some(dialog.readonly),
        hidden,
        archive,
        system,
        unix_mode,
        modified,
        recursive: dialog.recursive,
    };
    if change.is_empty() {
        return Err(tr!("Select at least one attribute or timestamp to change.").to_string());
    }
    Ok(change)
}

#[cfg(unix)]
fn format_rwx(mode: u32) -> String {
    let bits = [
        (0o400, 'r'),
        (0o200, 'w'),
        (0o100, 'x'),
        (0o040, 'r'),
        (0o020, 'w'),
        (0o010, 'x'),
        (0o004, 'r'),
        (0o002, 'w'),
        (0o001, 'x'),
    ];
    bits.iter()
        .map(|&(mask, ch)| if mode & mask != 0 { ch } else { '-' })
        .collect()
}

pub(crate) fn render_create_link_dialog(
    ctx: &egui::Context,
    dialog: &mut CreateLinkDialog,
) -> Outcome {
    let mut outcome = Outcome::Keep;
    egui::Window::new(tr!("Create Link"))
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(480.0)
        .show(ctx, |ui| {
            skin::dialog_header_strip(ui, tr!("Create Link"));
            ui.label(
                RichText::new(tr!("Target: {}", display_path(&dialog.target)))
                    .small()
                    .color(text_gray()),
            );
            ui.add_space(6.0);

            ui.horizontal(|ui| {
                ui.label(tr!("Link type:"));
                let sym_tone = if dialog.kind == LinkKind::Symlink {
                    Tone::Blue
                } else {
                    Tone::Silver
                };
                if skin::button_tone(ui, tr!("Symbolic link"), sym_tone).clicked() {
                    dialog.kind = LinkKind::Symlink;
                    dialog.error = None;
                }
                let hard_tone = if dialog.kind == LinkKind::Hardlink {
                    Tone::Blue
                } else {
                    Tone::Silver
                };
                ui.add_enabled_ui(!dialog.target_is_dir, |ui| {
                    if skin::button_tone(ui, tr!("Hard link"), hard_tone).clicked() {
                        dialog.kind = LinkKind::Hardlink;
                        dialog.error = None;
                    }
                });
            });
            if dialog.target_is_dir {
                ui.label(
                    RichText::new(tr!("Hard links are only supported for files."))
                        .small()
                        .color(text_gray()),
                );
            }

            ui.add_space(4.0);
            ui.label(tr!("New link path:"));
            let field = skin::field(
                ui,
                egui::TextEdit::singleline(&mut dialog.link_path)
                    .desired_width(440.0)
                    .font(TextStyle::Monospace),
            );
            autofocus(ui, &field, || {
                name_part(&dialog.link_path, dialog.target_is_dir)
            });

            if let Some(err) = &dialog.error {
                ui.add_space(4.0);
                ui.colored_label(error_red(), err);
            }

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if skin::button_tone(ui, tr!("Create"), Tone::Blue).clicked() || enter_pressed(ctx)
                {
                    let trimmed = dialog.link_path.trim();
                    if trimmed.is_empty() {
                        dialog.error = Some(tr!("Enter a link path.").to_string());
                    } else {
                        outcome = Outcome::CreateLink {
                            panel: dialog.panel,
                            target: dialog.target.clone(),
                            link_path: PathBuf::from(trimmed),
                            kind: dialog.kind,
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
