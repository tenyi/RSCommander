//! 多重改名工具對話框。

use std::path::PathBuf;

use eframe::egui::{self, Align2, RichText, TextStyle};

use crate::app::{Outcome, error_red, text_gray};
use crate::core::rename::{CaseMode, RenamePreset, RenameRules, build_rename_plan};
use crate::dialogs::focus::{autofocus, enter_pressed, whole};
use crate::skin::{self, Tone};

pub(crate) struct MultiRenameDialog {
    pub(crate) panel: usize,
    pub(crate) sources: Vec<PathBuf>,
    pub(crate) rules: RenameRules,
    pub(crate) preview: Result<Vec<crate::core::rename::RenamePlanItem>, Vec<String>>,
    pub(crate) dirty: bool,
    pub(crate) presets: Vec<RenamePreset>,
    pub(crate) preset_name: String,
    /// 預設組有變動，等主程式寫入設定檔。
    pub(crate) needs_save: bool,
}

/// 規則預設組：選用、以名稱儲存（同名即覆寫）與刪除；選用時傳回 `true`。
fn render_presets(ui: &mut egui::Ui, dialog: &mut MultiRenameDialog) -> bool {
    let mut applied = false;
    ui.horizontal(|ui| {
        ui.label(tr!("Preset"));
        let saved = dialog
            .presets
            .iter()
            .position(|p| p.name == dialog.preset_name.trim());
        ui.add_enabled_ui(!dialog.presets.is_empty(), |ui| {
            egui::ComboBox::from_id_salt("multi_rename_preset")
                .width(150.0)
                .selected_text(saved.map_or(tr!("(choose)"), |i| dialog.presets[i].name.as_str()))
                .show_ui(ui, |ui| {
                    for (index, preset) in dialog.presets.iter().enumerate() {
                        if ui
                            .selectable_label(saved == Some(index), &preset.name)
                            .clicked()
                        {
                            dialog.preset_name = preset.name.clone();
                            dialog.rules = preset.rules.clone();
                            applied = true;
                        }
                    }
                });
        });
        let field = skin::field(
            ui,
            egui::TextEdit::singleline(&mut dialog.preset_name)
                .desired_width(150.0)
                .hint_text(tr!("Preset name")),
        );
        // 在預設組名稱按 Enter 不應執行重新命名，焦點留在原處。
        if field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            field.request_focus();
        }
        let name = dialog.preset_name.trim().to_string();
        if skin::enabled_button(ui, !name.is_empty(), tr!("Save preset"), Tone::Silver).clicked() {
            let preset = RenamePreset {
                name,
                rules: dialog.rules.clone(),
            };
            match saved {
                Some(index) => dialog.presets[index] = preset,
                None => dialog.presets.push(preset),
            }
            dialog.needs_save = true;
        }
        if let Some(index) = saved
            && skin::button_tone(ui, tr!("Delete preset"), Tone::Red).clicked()
        {
            dialog.presets.remove(index);
            dialog.preset_name.clear();
            dialog.needs_save = true;
        }
    });
    applied
}

pub(crate) fn render_multi_rename_dialog(
    ctx: &egui::Context,
    dialog: &mut MultiRenameDialog,
) -> Outcome {
    let mut outcome = Outcome::Keep;
    if dialog.dirty {
        dialog.preview = build_rename_plan(&dialog.sources, &dialog.rules);
        dialog.dirty = false;
    }
    egui::Window::new(tr!("Multi-rename tool"))
        .collapsible(false)
        .resizable(true)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(650.0)
        .show(ctx, |ui| {
            ui.label(tr!("{} item(s) selected", dialog.sources.len()));
            let mut changed = render_presets(ui, dialog);
            egui::Grid::new("multi_rename_rules")
                .num_columns(2)
                .spacing([8.0, 4.0])
                .show(ui, |ui| {
                    ui.label(tr!("Name pattern"));
                    let field = skin::field(
                        ui,
                        egui::TextEdit::singleline(&mut dialog.rules.pattern)
                            .desired_width(460.0)
                            .font(TextStyle::Monospace),
                    );
                    autofocus(ui, &field, || whole(&dialog.rules.pattern));
                    changed |= field.changed();
                    ui.end_row();
                    ui.label(tr!("Tokens"));
                    ui.label(
                        RichText::new(tr!(
                            "[N] original name, [E] extension, [C] counter, [YYYY] [MM] [DD] [hh] [nn] [ss] modification time"
                        ))
                            .small()
                            .color(text_gray()),
                    );
                    ui.end_row();
                    ui.label(tr!("Search"));
                    changed |= skin::field(
                        ui,
                        egui::TextEdit::singleline(&mut dialog.rules.search)
                            .desired_width(460.0)
                            .font(TextStyle::Monospace),
                    )
                    .changed();
                    ui.end_row();
                    ui.label(tr!("Replace"));
                    changed |= skin::field(
                        ui,
                        egui::TextEdit::singleline(&mut dialog.rules.replace)
                            .desired_width(460.0)
                            .font(TextStyle::Monospace),
                    )
                    .changed();
                    ui.end_row();
                    ui.label("");
                    changed |= skin::checkbox(
                        ui,
                        &mut dialog.rules.regex,
                        tr!("Regular expression ($1 = first group)"),
                    )
                    .changed();
                    ui.end_row();
                    ui.label(tr!("Prefix"));
                    changed |= skin::field(
                        ui,
                        egui::TextEdit::singleline(&mut dialog.rules.prefix).desired_width(200.0),
                    )
                    .changed();
                    ui.end_row();
                    ui.label(tr!("Suffix"));
                    changed |= skin::field(
                        ui,
                        egui::TextEdit::singleline(&mut dialog.rules.suffix).desired_width(200.0),
                    )
                    .changed();
                    ui.end_row();
                    ui.label(tr!("Case"));
                    egui::ComboBox::from_id_salt("multi_rename_case")
                        .selected_text(match dialog.rules.case_mode {
                            CaseMode::Keep => tr!("Keep"),
                            CaseMode::Lower => tr!("lowercase"),
                            CaseMode::Upper => tr!("UPPERCASE"),
                        })
                        .show_ui(ui, |ui| {
                            if ui
                                .selectable_value(
                                    &mut dialog.rules.case_mode,
                                    CaseMode::Keep,
                                    tr!("Keep"),
                                )
                                .changed()
                            {
                                changed = true;
                            }
                            if ui
                                .selectable_value(
                                    &mut dialog.rules.case_mode,
                                    CaseMode::Lower,
                                    tr!("lowercase"),
                                )
                                .changed()
                            {
                                changed = true;
                            }
                            if ui
                                .selectable_value(
                                    &mut dialog.rules.case_mode,
                                    CaseMode::Upper,
                                    tr!("UPPERCASE"),
                                )
                                .changed()
                            {
                                changed = true;
                            }
                        });
                    ui.end_row();
                    ui.label(tr!("Counter start / digits"));
                    ui.horizontal(|ui| {
                        changed |= ui
                            .add(
                                egui::DragValue::new(&mut dialog.rules.counter_start)
                                    .range(0..=9_999_999),
                            )
                            .changed();
                        changed |= ui
                            .add(
                                egui::DragValue::new(&mut dialog.rules.counter_digits)
                                    .range(1..=12),
                            )
                            .changed();
                    });
                    ui.end_row();
                });
            if changed {
                dialog.preview = build_rename_plan(&dialog.sources, &dialog.rules);
            }
            ui.separator();
            match &dialog.preview {
                Ok(plan) => {
                    let changes = plan.iter().filter(|item| !item.unchanged).count();
                    ui.label(tr!(
                        "Preview: {} item(s), {} will be renamed",
                        plan.len(),
                        changes
                    ));
                    egui::ScrollArea::vertical()
                        .max_height(260.0)
                        .show(ui, |ui| {
                            for item in plan.iter().take(300) {
                                if item.unchanged {
                                    ui.add(egui::Label::new(
                                        RichText::new(tr!("{}  (unchanged)", item.old_name))
                                            .small()
                                            .color(text_gray()),
                                    ));
                                } else {
                                    ui.add(egui::Label::new(
                                        RichText::new(format!(
                                            "{}  ->  {}",
                                            item.old_name, item.new_name
                                        ))
                                        .monospace(),
                                    ));
                                }
                            }
                            if plan.len() > 300 {
                                ui.label(tr!("... and {} more", plan.len() - 300));
                            }
                        });
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if skin::enabled_button(ui, changes > 0, tr!("Rename"), Tone::Blue)
                            .clicked()
                            || (changes > 0 && enter_pressed(ctx))
                        {
                            outcome = Outcome::MultiRename {
                                panel: dialog.panel,
                                plan: plan.clone(),
                            };
                        }
                        if skin::button(ui, tr!("Cancel")).clicked() {
                            outcome = Outcome::Close;
                        }
                    });
                }
                Err(errors) => {
                    ui.colored_label(error_red(), tr!("Fix these issues before renaming:"));
                    egui::ScrollArea::vertical()
                        .max_height(160.0)
                        .show(ui, |ui| {
                            for err in errors.iter().take(50) {
                                ui.add(egui::Label::new(
                                    RichText::new(format!("- {err}")).color(error_red()),
                                ));
                            }
                            if errors.len() > 50 {
                                ui.label(tr!("... and {} more", errors.len() - 50));
                            }
                        });
                    ui.add_space(6.0);
                    if skin::button(ui, tr!("Cancel")).clicked() {
                        outcome = Outcome::Close;
                    }
                }
            }
        });
    outcome
}
