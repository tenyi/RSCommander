//! 目錄熱清單對話框。

use std::path::{Path, PathBuf};

use eframe::egui::{self, Align2, Color32, Key, RichText, TextStyle};

use crate::app::{Outcome, error_red, resolve_typed_path, text_gray};
use crate::core::config::HotlistItem;
use crate::core::wincmd;
use crate::skin::{self, Tone};

/// 目錄熱清單（Directory Hotlist）對話框狀態。
pub(crate) struct HotlistDialog {
    /// 觸發熱清單的面板索引（跳轉目標）。
    pub(crate) panel: usize,
    /// 作用中面板目前的實體路徑（封存內為空字串）。
    pub(crate) current_path: String,
    /// 對面面板目前的實體路徑（封存內為空字串）。
    pub(crate) other_path: String,
    /// 書籤清單複本。
    pub(crate) items: Vec<HotlistItem>,
    /// 各書籤路徑是否遺失的快取（避免每幀繪製對磁碟執行 stat）。
    pub(crate) missing_flags: Vec<bool>,
    /// 即時過濾關鍵字。
    pub(crate) filter: String,
    /// 過濾後清單中的目前選中索引。
    pub(crate) selected: usize,
    /// 是否展開書籤管理編輯面板。
    pub(crate) managing: bool,
    /// 管理模式中目前正在編輯的原始清單索引。
    pub(crate) edit_index: Option<usize>,
    pub(crate) edit_title: String,
    pub(crate) edit_path: String,
    pub(crate) edit_target: String,
    /// 要匯入的 `wincmd.ini` 路徑。
    pub(crate) import_path: String,
    /// 匯入結果摘要。
    pub(crate) notice: Option<String>,
    pub(crate) error: Option<String>,
    /// 開啟對話框的首幀將焦點移至篩選輸入欄。
    pub(crate) focus_filter: bool,
    /// 清單有異動，須於本幀結束前寫入 `rscommander.ini`。
    pub(crate) needs_save: bool,
}

/// 將 `wincmd.ini` 的目錄熱清單附加到書籤清單；路徑與對面路徑皆相同者視為重複。
fn import_wincmd_hotlist(dialog: &mut HotlistDialog) {
    let ini = resolve_typed_path(Path::new(&dialog.current_path), &dialog.import_path);
    dialog.notice = None;
    dialog.error = None;
    let import = match wincmd::load_hotlist(&ini) {
        Ok(import) => import,
        Err(err) => {
            dialog.error = Some(tr!("Import failed: {}", err));
            return;
        }
    };
    let (mut added, mut duplicates) = (0usize, 0usize);
    for item in import.items {
        if dialog
            .items
            .iter()
            .any(|old| old.path == item.path && old.target_path == item.target_path)
        {
            duplicates += 1;
            continue;
        }
        dialog.missing_flags.push(!Path::new(&item.path).is_dir());
        dialog.items.push(item);
        added += 1;
    }
    dialog.needs_save = added > 0;
    dialog.notice = Some(tr!(
        "Imported {} bookmark(s), skipped {} duplicate(s) and {} unsupported item(s)",
        added,
        duplicates,
        import.unsupported
    ));
}

/// 由路徑推導預設書籤標題（取最後一段資料夾名稱，若為根目錄則沿用原路徑）。
fn default_hotlist_title(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| path.to_string())
}

/// 繪製目錄熱清單（Directory Hotlist）對話框：支援即時過濾、鍵盤跳轉、快速加入目前目錄／雙面板與編輯排序。
pub(crate) fn render_hotlist_dialog(ctx: &egui::Context, dialog: &mut HotlistDialog) -> Outcome {
    let mut outcome = Outcome::Keep;
    let query = dialog.filter.trim().to_ascii_lowercase();
    let filtered_indices: Vec<usize> = dialog
        .items
        .iter()
        .enumerate()
        .filter(|(_, item)| {
            if query.is_empty() {
                return true;
            }
            item.title.to_ascii_lowercase().contains(&query)
                || item.path.to_ascii_lowercase().contains(&query)
                || item.target_path.to_ascii_lowercase().contains(&query)
        })
        .map(|(i, _)| i)
        .collect();
    if filtered_indices.is_empty() {
        dialog.selected = 0;
    } else if dialog.selected >= filtered_indices.len() {
        dialog.selected = filtered_indices.len() - 1;
    }

    // 一般跳轉模式下支援 Up / Down / Enter 鍵盤快速導覽。
    if !dialog.managing && !filtered_indices.is_empty() {
        let (down, up, enter) = ctx.input(|i| {
            (
                i.key_pressed(Key::ArrowDown),
                i.key_pressed(Key::ArrowUp),
                i.key_pressed(Key::Enter),
            )
        });
        // 焦點在按鈕上時，Enter 屬於該按鈕。
        let enter = enter && (ctx.text_edit_focused() || ctx.memory(|m| m.focused().is_none()));
        if down {
            dialog.selected = (dialog.selected + 1).min(filtered_indices.len() - 1);
        } else if up {
            dialog.selected = dialog.selected.saturating_sub(1);
        } else if enter
            && let Some(&raw_idx) = filtered_indices.get(dialog.selected)
            && let Some(item) = dialog.items.get(raw_idx)
        {
            let target_path = if item.target_path.trim().is_empty() {
                None
            } else {
                Some(PathBuf::from(item.target_path.trim()))
            };
            return Outcome::HotlistJump {
                panel: dialog.panel,
                path: PathBuf::from(item.path.trim()),
                target_path,
            };
        }
    }

    egui::Window::new(tr!("Directory Hotlist"))
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(580.0)
        .show(ctx, |ui| {
            skin::dialog_header_strip(ui, tr!("Directory Hotlist"));
            ui.horizontal(|ui| {
                ui.label(tr!("Filter:"));
                let resp = skin::field(
                    ui,
                    egui::TextEdit::singleline(&mut dialog.filter)
                        .desired_width(460.0)
                        .hint_text(tr!("Type to filter bookmarks (Enter to jump)...")),
                );
                if dialog.focus_filter && !dialog.managing {
                    resp.request_focus();
                    dialog.focus_filter = false;
                }
            });
            ui.add_space(6.0);

            egui::ScrollArea::vertical()
                .max_height(240.0)
                .min_scrolled_height(140.0)
                .show(ui, |ui| {
                    if filtered_indices.is_empty() {
                        let empty_msg = if dialog.items.is_empty() {
                            tr!("No bookmarked folders yet. Use '+ Add current folder' below.")
                        } else {
                            tr!("No bookmarks match the filter.")
                        };
                        ui.label(RichText::new(empty_msg).color(text_gray()));
                    } else {
                        for (pos, &raw_idx) in filtered_indices.iter().enumerate() {
                            let item = &dialog.items[raw_idx];
                            let is_selected = pos == dialog.selected;
                            let exists =
                                !dialog.missing_flags.get(raw_idx).copied().unwrap_or(false);
                            let title = if item.title.trim().is_empty() {
                                default_hotlist_title(&item.path)
                            } else {
                                item.title.clone()
                            };
                            let mut line = format!("{title}   [{}]", item.path);
                            if !item.target_path.trim().is_empty() {
                                line.push_str(&format!("  <->  {}", item.target_path));
                            }
                            if !exists {
                                line.push_str("  (missing)");
                            }
                            let text = if exists {
                                RichText::new(line).monospace()
                            } else {
                                RichText::new(line)
                                    .monospace()
                                    .color(Color32::from_rgb(180, 100, 0))
                            };
                            let resp = ui.selectable_label(is_selected, text);
                            if resp.clicked() {
                                dialog.selected = pos;
                                if dialog.managing {
                                    dialog.edit_index = Some(raw_idx);
                                    dialog.edit_title = item.title.clone();
                                    dialog.edit_path = item.path.clone();
                                    dialog.edit_target = item.target_path.clone();
                                    dialog.error = None;
                                } else {
                                    let target_path = if item.target_path.trim().is_empty() {
                                        None
                                    } else {
                                        Some(PathBuf::from(item.target_path.trim()))
                                    };
                                    outcome = Outcome::HotlistJump {
                                        panel: dialog.panel,
                                        path: PathBuf::from(item.path.trim()),
                                        target_path,
                                    };
                                }
                            }
                        }
                    }
                });

            if dialog.managing {
                ui.separator();
                ui.label(RichText::new(tr!("Edit Selected Bookmark")).strong());
                if let Some(edit_idx) = dialog.edit_index.filter(|&i| i < dialog.items.len()) {
                    ui.horizontal(|ui| {
                        ui.label(tr!("Title:"));
                        skin::field(
                            ui,
                            egui::TextEdit::singleline(&mut dialog.edit_title).desired_width(440.0),
                        );
                    });
                    ui.horizontal(|ui| {
                        ui.label(tr!("Path:"));
                        skin::field(
                            ui,
                            egui::TextEdit::singleline(&mut dialog.edit_path)
                                .desired_width(440.0)
                                .font(TextStyle::Monospace),
                        );
                    });
                    ui.horizontal(|ui| {
                        ui.label(tr!("Target (optional):"));
                        skin::field(
                            ui,
                            egui::TextEdit::singleline(&mut dialog.edit_target)
                                .desired_width(370.0)
                                .font(TextStyle::Monospace)
                                .hint_text(tr!("Also open this folder in opposite panel")),
                        );
                    });
                    ui.add_space(4.0);
                    let can_reorder = query.is_empty();
                    ui.horizontal(|ui| {
                        if skin::button_tone(ui, tr!("Save item"), Tone::Blue).clicked() {
                            let path_clean = dialog.edit_path.trim().to_string();
                            if path_clean.is_empty() {
                                dialog.error =
                                    Some(tr!("Bookmark path cannot be empty.").to_string());
                            } else {
                                let title_clean = if dialog.edit_title.trim().is_empty() {
                                    default_hotlist_title(&path_clean)
                                } else {
                                    dialog.edit_title.trim().to_string()
                                };
                                let missing = !Path::new(&path_clean).is_dir();
                                dialog.items[edit_idx] = HotlistItem {
                                    title: title_clean,
                                    path: path_clean,
                                    target_path: dialog.edit_target.trim().to_string(),
                                };
                                if let Some(slot) = dialog.missing_flags.get_mut(edit_idx) {
                                    *slot = missing;
                                }
                                dialog.error = None;
                                dialog.needs_save = true;
                            }
                        }
                        if skin::enabled_button(
                            ui,
                            can_reorder && edit_idx > 0,
                            tr!("Move Up"),
                            Tone::Silver,
                        )
                        .clicked()
                        {
                            dialog.items.swap(edit_idx, edit_idx - 1);
                            if dialog.missing_flags.len() == dialog.items.len() {
                                dialog.missing_flags.swap(edit_idx, edit_idx - 1);
                            }
                            dialog.edit_index = Some(edit_idx - 1);
                            dialog.selected = edit_idx - 1;
                            dialog.needs_save = true;
                        }
                        if skin::enabled_button(
                            ui,
                            can_reorder && edit_idx + 1 < dialog.items.len(),
                            tr!("Move Down"),
                            Tone::Silver,
                        )
                        .clicked()
                        {
                            dialog.items.swap(edit_idx, edit_idx + 1);
                            if dialog.missing_flags.len() == dialog.items.len() {
                                dialog.missing_flags.swap(edit_idx, edit_idx + 1);
                            }
                            dialog.edit_index = Some(edit_idx + 1);
                            dialog.selected = edit_idx + 1;
                            dialog.needs_save = true;
                        }
                        if skin::button_tone(ui, tr!("Remove"), Tone::Red).clicked() {
                            dialog.items.remove(edit_idx);
                            if edit_idx < dialog.missing_flags.len() {
                                dialog.missing_flags.remove(edit_idx);
                            }
                            dialog.edit_index = None;
                            dialog.edit_title.clear();
                            dialog.edit_path.clear();
                            dialog.edit_target.clear();
                            dialog.needs_save = true;
                        }
                    });
                } else {
                    ui.label(
                        RichText::new(tr!(
                            "Click a bookmark above to edit, reorder, or remove it."
                        ))
                        .small()
                        .color(text_gray()),
                    );
                }
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label(tr!("Import from wincmd.ini:"));
                    skin::field(
                        ui,
                        egui::TextEdit::singleline(&mut dialog.import_path)
                            .desired_width(300.0)
                            .font(TextStyle::Monospace)
                            .hint_text(tr!("Path to wincmd.ini")),
                    );
                    let can_import = !dialog.import_path.trim().is_empty();
                    if skin::enabled_button(ui, can_import, tr!("Import"), Tone::Silver).clicked() {
                        import_wincmd_hotlist(dialog);
                    }
                });
                if let Some(notice) = &dialog.notice {
                    ui.label(notice);
                }
            }

            if let Some(err) = &dialog.error {
                ui.colored_label(error_red(), err);
            }

            ui.separator();
            ui.horizontal(|ui| {
                let can_add = !dialog.current_path.is_empty();
                if skin::enabled_button(ui, can_add, tr!("+ Add current folder"), Tone::Green)
                    .clicked()
                {
                    let path = dialog.current_path.clone();
                    let title = default_hotlist_title(&path);
                    let missing = !Path::new(&path).is_dir();
                    dialog.items.push(HotlistItem {
                        title: title.clone(),
                        path: path.clone(),
                        target_path: String::new(),
                    });
                    dialog.missing_flags.push(missing);
                    let new_idx = dialog.items.len() - 1;
                    dialog.filter.clear();
                    dialog.selected = new_idx;
                    if dialog.managing {
                        dialog.edit_index = Some(new_idx);
                        dialog.edit_title = title;
                        dialog.edit_path = path;
                        dialog.edit_target.clear();
                    }
                    dialog.needs_save = true;
                    dialog.error = None;
                }
                let can_add_both = can_add && !dialog.other_path.is_empty();
                if skin::enabled_button(ui, can_add_both, tr!("+ Add both panels"), Tone::Silver)
                    .clicked()
                {
                    let left_title = default_hotlist_title(&dialog.current_path);
                    let right_title = default_hotlist_title(&dialog.other_path);
                    let title = format!("{left_title} <-> {right_title}");
                    let path = dialog.current_path.clone();
                    let target = dialog.other_path.clone();
                    let missing = !Path::new(&path).is_dir();
                    dialog.items.push(HotlistItem {
                        title: title.clone(),
                        path: path.clone(),
                        target_path: target.clone(),
                    });
                    dialog.missing_flags.push(missing);
                    let new_idx = dialog.items.len() - 1;
                    dialog.filter.clear();
                    dialog.selected = new_idx;
                    if dialog.managing {
                        dialog.edit_index = Some(new_idx);
                        dialog.edit_title = title;
                        dialog.edit_path = path;
                        dialog.edit_target = target;
                    }
                    dialog.needs_save = true;
                    dialog.error = None;
                }
                let manage_label = if dialog.managing {
                    tr!("Done")
                } else {
                    tr!("Manage...")
                };
                if skin::button(ui, manage_label).clicked() {
                    dialog.managing = !dialog.managing;
                    dialog.error = None;
                    if dialog.managing
                        && let Some(&raw_idx) = filtered_indices.get(dialog.selected)
                        && let Some(item) = dialog.items.get(raw_idx)
                    {
                        dialog.edit_index = Some(raw_idx);
                        dialog.edit_title = item.title.clone();
                        dialog.edit_path = item.path.clone();
                        dialog.edit_target = item.target_path.clone();
                    }
                }
                if skin::button(ui, tr!("Close")).clicked() {
                    outcome = Outcome::Close;
                }
            });
        });
    outcome
}
