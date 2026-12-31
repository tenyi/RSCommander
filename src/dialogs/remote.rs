//! 遠端連線管理員、遠端傳輸與遠端改名對話框。

use std::path::PathBuf;

use eframe::egui::{self, Align2, RichText, TextStyle};

use crate::app::{
    Outcome, accent_blue, error_red, is_plain_f2_pressed, resolve_typed_path, text_gray,
};
use crate::core::format::display_path;
use crate::core::ops::ConflictPolicy;
use crate::core::remote::{
    self, RemoteConnectionSpec, RemoteCredentials, RemoteItem, RemoteProfile, RemoteProtocol,
    normalize_remote_path, validate_remote_segment,
};
use crate::dialogs::focus::{autofocus, enter_pressed, focus_buttons, name_part, whole};
use crate::panel::RemoteLocation;
use crate::skin::{self, Tone};
use crate::transfer_queue::TransferSpec;

/// 等待使用者確認的主機金鑰，以及確認後要重試的連線。
pub(crate) struct PendingHostKey {
    pub(crate) key: remote::UnknownHostKey,
    pub(crate) spec: RemoteConnectionSpec,
}

/// 遠端連線管理員對話框狀態（FTP / FTPS / SFTP）。
pub(crate) struct RemoteManagerDialog {
    pub(crate) panel: usize,
    pub(crate) profiles: Vec<RemoteProfile>,
    pub(crate) selected: Option<usize>,
    pub(crate) draft: RemoteProfile,
    /// 埠號輸入緩衝（避免清空再輸入時被強制補 0）。
    pub(crate) port_input: String,
    /// 僅存於記憶體的密碼／私鑰口令，絕不寫入設定檔。
    pub(crate) password: String,
    pub(crate) connecting: bool,
    /// 等待使用者確認的主機金鑰；確認前鎖定其他欄位。
    pub(crate) host_key: Option<Box<PendingHostKey>>,
    pub(crate) error: Option<String>,
    pub(crate) needs_save: bool,
}

impl RemoteManagerDialog {
    fn busy(&self) -> bool {
        self.connecting || self.host_key.is_some()
    }
}

/// 遠端傳輸方向與必要規格。
pub(crate) enum RemoteTransferDirection {
    Download {
        spec: RemoteConnectionSpec,
        items: Vec<RemoteItem>,
        base_local_dir: PathBuf,
    },
    Upload {
        spec: RemoteConnectionSpec,
        sources: Vec<PathBuf>,
        endpoint: String,
    },
}

/// 遠端上傳／下載確認對話框（支援前景執行與 `Queue (F2)` 背景排隊）。
pub(crate) struct RemoteTransferDialog {
    pub(crate) panel: usize,
    pub(crate) direction: RemoteTransferDirection,
    pub(crate) target_input: String,
    pub(crate) overwrite_existing: bool,
    pub(crate) error: Option<String>,
}

/// 遠端單項改名對話框（Shift+F6）。
pub(crate) struct RemoteRenameDialog {
    pub(crate) panel: usize,
    pub(crate) location: RemoteLocation,
    pub(crate) original_name: String,
    pub(crate) new_name: String,
    pub(crate) error: Option<String>,
}

/// 顯示未知主機的指紋，回傳使用者同意後要重試的連線。預設（Enter）不會信任。
fn render_host_key_prompt(ui: &mut egui::Ui, dialog: &mut RemoteManagerDialog) -> Outcome {
    let Some(pending) = &dialog.host_key else {
        return Outcome::Keep;
    };
    ui.label(tr!(
        "First connection to {}. Check that this fingerprint matches the server:",
        pending.spec.profile.endpoint_label()
    ));
    ui.label(
        RichText::new(format!(
            "{} {}",
            pending.key.algorithm(),
            pending.key.fingerprint()
        ))
        .monospace(),
    );
    if pending.key.other_key_recorded {
        ui.colored_label(
            error_red(),
            tr!(
                "WARNING: a different type of key is recorded for this host. Continue only if you know the server changed."
            ),
        );
    }
    ui.add_space(8.0);
    let (trust, cancel) = ui
        .horizontal(|ui| {
            let trust = skin::button_tone(ui, tr!("Trust and Connect"), Tone::Blue);
            let cancel = skin::button(ui, tr!("Cancel"));
            // 信任金鑰必須是刻意的選擇，預設焦點放在取消。
            focus_buttons(ui, &[&trust, &cancel], 1);
            (trust.clicked(), cancel.clicked())
        })
        .inner;
    if cancel {
        dialog.host_key = None;
    } else if trust {
        match remote::trust_host_key(&pending.key) {
            Ok(()) => {
                let spec = pending.spec.clone();
                dialog.host_key = None;
                return Outcome::RemoteConnect {
                    panel: dialog.panel,
                    spec,
                };
            }
            Err(err) => {
                dialog.error = Some(tr!("Cannot save the host key: {}", err));
                dialog.host_key = None;
            }
        }
    }
    Outcome::Keep
}

/// 繪製遠端連線管理員（FTP / FTPS / SFTP / SMB）擬物化對話框。
pub(crate) fn render_remote_manager_dialog(
    ctx: &egui::Context,
    dialog: &mut RemoteManagerDialog,
) -> Outcome {
    let mut outcome = Outcome::Keep;
    egui::Window::new(tr!("Remote Connections (FTP / SFTP / SMB)"))
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(660.0)
        .show(ctx, |ui| {
            skin::dialog_header_strip(ui, tr!("Remote Connections"));
            ui.label(
                RichText::new(tr!(
                    "Connect to SFTP, FTPS, FTP, or SMB servers. Passwords are kept in memory only."
                ))
                .small()
                .color(text_gray()),
            );
            ui.add_space(6.0);
            ui.horizontal_top(|ui| {
                // 左側：已儲存連線清單與新增／刪除控制。
                ui.vertical(|ui| {
                    ui.set_width(190.0);
                    ui.label(RichText::new(tr!("Saved connections")).strong());
                    ui.add_space(4.0);
                    egui::ScrollArea::vertical()
                        .id_salt("remote_profiles_list")
                        .max_height(190.0)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            if dialog.profiles.is_empty() {
                                ui.label(
                                    RichText::new(tr!("No saved connections yet."))
                                        .small()
                                        .color(text_gray()),
                                );
                            }
                            for idx in 0..dialog.profiles.len() {
                                let p = &dialog.profiles[idx];
                                let selected = dialog.selected == Some(idx);
                                let label =
                                    format!("[{}] {}", p.protocol.label(), p.display_name());
                                if skin::selectable_row(ui, selected, &label).clicked()
                                    && !dialog.busy()
                                {
                                    dialog.selected = Some(idx);
                                    dialog.draft = dialog.profiles[idx].clone();
                                    dialog.port_input = dialog.draft.port.to_string();
                                    dialog.password.clear();
                                    dialog.error = None;
                                }
                            }
                        });
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if skin::enabled_button(ui, !dialog.busy(), tr!("New"), Tone::Silver)
                            .clicked()
                        {
                            dialog.selected = None;
                            dialog.draft = RemoteProfile::default();
                            dialog.port_input = dialog.draft.port.to_string();
                            dialog.password.clear();
                            dialog.error = None;
                        }
                        let can_delete = !dialog.busy() && dialog.selected.is_some();
                        if skin::enabled_button(ui, can_delete, tr!("Delete"), Tone::Red).clicked()
                            && let Some(idx) = dialog.selected
                        {
                            dialog.profiles.remove(idx);
                            if dialog.profiles.is_empty() {
                                dialog.selected = None;
                                dialog.draft = RemoteProfile::default();
                            } else {
                                let next = idx.min(dialog.profiles.len() - 1);
                                dialog.selected = Some(next);
                                dialog.draft = dialog.profiles[next].clone();
                            }
                            dialog.port_input = dialog.draft.port.to_string();
                            dialog.password.clear();
                            dialog.error = None;
                            dialog.needs_save = true;
                        }
                    });
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        let position = dialog.selected.filter(|_| !dialog.busy());
                        let up = position.and_then(|idx| idx.checked_sub(1));
                        let down = position
                            .map(|idx| idx + 1)
                            .filter(|next| *next < dialog.profiles.len());
                        for (label, target) in [(tr!("Move Up"), up), (tr!("Move Down"), down)] {
                            if skin::enabled_button(ui, target.is_some(), label, Tone::Silver)
                                .clicked()
                                && let (Some(from), Some(to)) = (position, target)
                            {
                                dialog.profiles.swap(from, to);
                                dialog.selected = Some(to);
                                dialog.needs_save = true;
                            }
                        }
                    });
                });

                ui.add_space(10.0);

                // 右側：單一連線編輯表單。
                ui.vertical(|ui| {
                    ui.set_min_width(430.0);
                    ui.add_enabled_ui(!dialog.busy(), |ui| {
                        egui::Grid::new("remote_profile_grid")
                            .num_columns(2)
                            .spacing([8.0, 6.0])
                            .show(ui, |ui| {
                                ui.label(tr!("Name:"));
                                skin::field(
                                    ui,
                                    egui::TextEdit::singleline(&mut dialog.draft.name)
                                        .desired_width(310.0)
                                        .hint_text(tr!("Optional display name")),
                                );
                                ui.end_row();

                                ui.label(tr!("Protocol:"));
                                let prev_proto = dialog.draft.protocol;
                                egui::ComboBox::from_id_salt("remote_protocol_combo")
                                    .selected_text(dialog.draft.protocol.label())
                                    .width(120.0)
                                    .show_ui(ui, |ui| {
                                        for proto in RemoteProtocol::ALL {
                                            ui.selectable_value(
                                                &mut dialog.draft.protocol,
                                                proto,
                                                proto.label(),
                                            );
                                        }
                                    });
                                if dialog.draft.protocol != prev_proto
                                    && dialog.port_input.trim()
                                        == prev_proto.default_port().to_string()
                                {
                                    dialog.draft.port = dialog.draft.protocol.default_port();
                                    dialog.port_input = dialog.draft.port.to_string();
                                }
                                ui.end_row();

                                ui.label(tr!("Host:"));
                                ui.horizontal(|ui| {
                                    skin::field(
                                        ui,
                                        egui::TextEdit::singleline(&mut dialog.draft.host)
                                            .desired_width(215.0)
                                            .font(TextStyle::Monospace)
                                            .hint_text("example.com"),
                                    );
                                    ui.label(tr!("Port:"));
                                    skin::field(
                                        ui,
                                        egui::TextEdit::singleline(&mut dialog.port_input)
                                            .desired_width(56.0)
                                            .font(TextStyle::Monospace),
                                    );
                                });
                                ui.end_row();

                                ui.label(tr!("Username:"));
                                let mut user_edit =
                                    egui::TextEdit::singleline(&mut dialog.draft.username)
                                        .desired_width(310.0)
                                        .font(TextStyle::Monospace);
                                if dialog.draft.protocol == RemoteProtocol::Smb {
                                    user_edit = user_edit
                                        .hint_text(tr!("Optional (blank = guest; DOMAIN\\user)"));
                                }
                                skin::field(ui, user_edit);
                                ui.end_row();

                                let pw_label = if dialog.draft.protocol == RemoteProtocol::Sftp
                                    && !dialog.draft.key_path.trim().is_empty()
                                {
                                    tr!("Key passphrase:")
                                } else {
                                    tr!("Password:")
                                };
                                ui.label(pw_label);
                                skin::field(
                                    ui,
                                    egui::TextEdit::singleline(&mut dialog.password)
                                        .password(true)
                                        .desired_width(310.0)
                                        .hint_text(tr!("Not saved to disk")),
                                );
                                ui.end_row();

                                ui.label(tr!("Remote folder:"));
                                let dir_hint = if dialog.draft.protocol == RemoteProtocol::Smb {
                                    tr!("/share/folder (blank = list shares)")
                                } else {
                                    "/"
                                };
                                skin::field(
                                    ui,
                                    egui::TextEdit::singleline(&mut dialog.draft.remote_dir)
                                        .desired_width(310.0)
                                        .font(TextStyle::Monospace)
                                        .hint_text(dir_hint),
                                );
                                ui.end_row();

                                if dialog.draft.protocol == RemoteProtocol::Sftp {
                                    ui.label(tr!("Private key:"));
                                    skin::field(
                                        ui,
                                        egui::TextEdit::singleline(&mut dialog.draft.key_path)
                                            .desired_width(310.0)
                                            .font(TextStyle::Monospace)
                                            .hint_text(tr!("Optional SSH key path")),
                                    );
                                    ui.end_row();
                                }

                                if dialog.draft.protocol == RemoteProtocol::Ftps {
                                    ui.label("");
                                    skin::checkbox(
                                        ui,
                                        &mut dialog.draft.accept_invalid_certs,
                                        tr!("Accept self-signed TLS certificate"),
                                    );
                                    ui.end_row();
                                }
                            });
                    });
                });
            });

            if dialog.connecting {
                ui.add_space(4.0);
                ui.colored_label(accent_blue(), tr!("Connecting..."));
            }
            if let Some(err) = &dialog.error {
                ui.add_space(4.0);
                ui.colored_label(error_red(), err);
            }

            ui.add_space(8.0);
            if dialog.host_key.is_some() {
                outcome = render_host_key_prompt(ui, dialog);
                return;
            }
            ui.horizontal(|ui| {
                let save_clicked =
                    skin::enabled_button(ui, !dialog.busy(), tr!("Save"), Tone::Silver).clicked();
                let connect_clicked =
                    skin::enabled_button(ui, !dialog.busy(), tr!("Connect"), Tone::Blue).clicked()
                        || (!dialog.busy() && enter_pressed(ctx));
                let close_clicked =
                    skin::enabled_button(ui, !dialog.busy(), tr!("Close"), Tone::Silver).clicked();

                let parse_port = |text: &str| -> Result<u16, String> {
                    text.trim()
                        .parse::<u16>()
                        .ok()
                        .filter(|p| *p > 0)
                        .ok_or_else(|| tr!("Port must be between 1 and 65535.").to_string())
                };
                if save_clicked {
                    match parse_port(&dialog.port_input).and_then(|p| {
                        dialog.draft.port = p;
                        dialog.draft.validate().map_err(|e| e.to_string())
                    }) {
                        Err(err) => dialog.error = Some(err),
                        Ok(()) => {
                            let mut saved = dialog.draft.clone();
                            saved.host = saved.host.trim().to_string();
                            if saved.name.trim().is_empty() {
                                saved.name = saved.host.clone();
                            }
                            if let Some(idx) = dialog.selected {
                                dialog.profiles[idx] = saved.clone();
                            } else {
                                dialog.profiles.push(saved.clone());
                                dialog.selected = Some(dialog.profiles.len() - 1);
                            }
                            dialog.draft = saved;
                            dialog.error = None;
                            dialog.needs_save = true;
                        }
                    }
                } else if connect_clicked {
                    match parse_port(&dialog.port_input).and_then(|p| {
                        dialog.draft.port = p;
                        dialog.draft.validate().map_err(|e| e.to_string())
                    }) {
                        Err(err) => dialog.error = Some(err),
                        Ok(()) => {
                            let spec = RemoteConnectionSpec {
                                profile: dialog.draft.clone(),
                                credentials: RemoteCredentials {
                                    password: dialog.password.clone(),
                                },
                            };
                            outcome = Outcome::RemoteConnect {
                                panel: dialog.panel,
                                spec,
                            };
                        }
                    }
                } else if close_clicked {
                    outcome = Outcome::Close;
                }
            });
        });
    outcome
}

/// 繪製遠端下載／上傳確認對話框（支援前景傳輸與 `Queue (F2)` 背景佇列）。
pub(crate) fn render_remote_transfer_dialog(
    ctx: &egui::Context,
    dialog: &mut RemoteTransferDialog,
) -> Outcome {
    let mut outcome = Outcome::Keep;
    let is_download = matches!(dialog.direction, RemoteTransferDirection::Download { .. });
    let title = if is_download {
        tr!("Download from remote")
    } else {
        tr!("Upload to remote")
    };
    egui::Window::new(title)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(500.0)
        .show(ctx, |ui| {
            match &dialog.direction {
                RemoteTransferDirection::Download { items, .. } => {
                    ui.label(tr!("Download {} item(s) to local folder:", items.len()));
                    for item in items.iter().take(4) {
                        ui.label(format!("  - {}", item.name));
                    }
                    if items.len() > 4 {
                        ui.label(tr!("  ... and {} more", items.len() - 4));
                    }
                }
                RemoteTransferDirection::Upload {
                    sources, endpoint, ..
                } => {
                    ui.label(tr!("Upload {} item(s) to {}:", sources.len(), endpoint));
                    for src in sources.iter().take(4) {
                        let name = src
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| display_path(src));
                        ui.label(format!("  - {}", name));
                    }
                    if sources.len() > 4 {
                        ui.label(tr!("  ... and {} more", sources.len() - 4));
                    }
                }
            }
            ui.add_space(6.0);
            let field = skin::field(
                ui,
                egui::TextEdit::singleline(&mut dialog.target_input)
                    .desired_width(460.0)
                    .font(TextStyle::Monospace),
            );
            autofocus(ui, &field, || whole(&dialog.target_input));
            ui.add_space(4.0);
            skin::checkbox(
                ui,
                &mut dialog.overwrite_existing,
                if is_download {
                    tr!("Overwrite existing local files")
                } else {
                    tr!("Overwrite existing remote files")
                },
            );
            if let Some(err) = &dialog.error {
                ui.add_space(4.0);
                ui.colored_label(error_red(), err);
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let primary_label = if is_download {
                    tr!("Download")
                } else {
                    tr!("Upload")
                };
                let go_fg = skin::button_tone(ui, primary_label, Tone::Blue).clicked()
                    || enter_pressed(ctx);
                let go_bg =
                    skin::button(ui, tr!("Queue (F2)")).clicked() || is_plain_f2_pressed(ctx);
                if go_fg || go_bg {
                    let enqueue = go_bg;
                    match &dialog.direction {
                        RemoteTransferDirection::Download {
                            spec,
                            items,
                            base_local_dir,
                        } => {
                            let dest_dir =
                                resolve_typed_path(base_local_dir, dialog.target_input.trim());
                            if !dest_dir.is_dir() {
                                dialog.error =
                                    Some(tr!("Destination folder does not exist.").to_string());
                            } else {
                                let policy = if dialog.overwrite_existing {
                                    ConflictPolicy::Overwrite
                                } else {
                                    ConflictPolicy::Skip
                                };
                                outcome = Outcome::RemoteTransfer {
                                    panel: dialog.panel,
                                    spec: TransferSpec::RemoteDownload {
                                        spec: spec.clone(),
                                        items: items.clone(),
                                        dest_dir,
                                        policy,
                                    },
                                    enqueue,
                                };
                            }
                        }
                        RemoteTransferDirection::Upload { spec, sources, .. } => {
                            let remote_dir = normalize_remote_path(dialog.target_input.trim());
                            outcome = Outcome::RemoteTransfer {
                                panel: dialog.panel,
                                spec: TransferSpec::RemoteUpload {
                                    spec: spec.clone(),
                                    sources: sources.clone(),
                                    remote_dir,
                                    overwrite: dialog.overwrite_existing,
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
        });
    outcome
}

/// 繪製遠端單項改名對話框（Shift+F6）。
pub(crate) fn render_remote_rename_dialog(
    ctx: &egui::Context,
    dialog: &mut RemoteRenameDialog,
) -> Outcome {
    let mut outcome = Outcome::Keep;
    egui::Window::new(tr!("Rename on remote"))
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(420.0)
        .show(ctx, |ui| {
            ui.label(tr!("Rename '{}' to:", dialog.original_name));
            ui.add_space(4.0);
            let field = skin::field(
                ui,
                egui::TextEdit::singleline(&mut dialog.new_name)
                    .desired_width(380.0)
                    .font(TextStyle::Monospace),
            );
            autofocus(ui, &field, || name_part(&dialog.new_name, false));
            if let Some(err) = &dialog.error {
                ui.add_space(4.0);
                ui.colored_label(error_red(), err);
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let go = skin::button_tone(ui, tr!("Rename"), Tone::Blue).clicked()
                    || enter_pressed(ctx);
                if go {
                    match validate_remote_segment(&dialog.new_name) {
                        Err(err) => dialog.error = Some(err.to_string()),
                        Ok(valid) if valid == dialog.original_name => {
                            outcome = Outcome::Close;
                        }
                        Ok(valid) => {
                            outcome = Outcome::RemoteRename {
                                panel: dialog.panel,
                                location: dialog.location.clone(),
                                old_name: dialog.original_name.clone(),
                                new_name: valid.to_string(),
                            };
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
