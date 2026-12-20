//! 視窗內選單列（Linux / Windows）。
//!
//! macOS 由原生 NSMenu 取代（見 menu_macos 模組），此模組只負責其他平台的
//! 視窗內選單列。項目定義與原生選單、D-Bus 全域選單共用 crate::menu。

use eframe::egui::{self, Align, Layout, RichText};

use crate::core::config::ViewMode;
use crate::keymap::{Command, Keymap};
use crate::menu::{MenuEntry, TOP_MENUS};

/// 選單列繪製時需要的應用程式狀態。
pub struct MenubarState<'a> {
    /// 快捷鍵對照表（用於顯示每個項目的快捷鍵）。
    pub keymap: &'a Keymap,
    /// 作用中面板的檢視模式（用於打勾記號）。
    pub active_view_mode: ViewMode,
    /// 作用中面板是否選取了檔案（部分指令需要選取才能執行）。
    pub has_selection: bool,
}

/// 需要先選取檔案才能執行的指令。
fn requires_selection(cmd: Command) -> bool {
    matches!(
        cmd,
        Command::Delete
            | Command::DeletePermanently
            | Command::Properties
            | Command::MultiRename
            | Command::CopyFiles
            | Command::CutFiles
    )
}

/// 該指令在目前檢視模式下是否為作用中的狀態（顯示打勾記號）。
fn is_active(cmd: Command, mode: ViewMode) -> bool {
    match cmd {
        Command::ViewModeFull => mode == ViewMode::Full,
        Command::ViewModeBrief => mode == ViewMode::Brief,
        Command::ViewModeThumbnails => mode == ViewMode::Thumbnails,
        _ => false,
    }
}

/// 繪製選單列，回傳被點選的項目（沒有人點選時回傳 None）。
pub fn draw(ui: &mut egui::Ui, state: &MenubarState<'_>) -> Option<MenuEntry> {
    let mut picked = None;
    egui::MenuBar::new().ui(ui, |ui| {
        for menu in TOP_MENUS {
            ui.menu_button(menu.label(), |ui| {
                for entry in menu.entries {
                    match *entry {
                        MenuEntry::Separator => {
                            ui.separator();
                        }
                        MenuEntry::Command(cmd) => {
                            let shortcut = state.keymap.label(cmd);
                            let enabled = !requires_selection(cmd) || state.has_selection;
                            let active = is_active(cmd, state.active_view_mode);
                            let response = item_row(ui, cmd.name(), &shortcut, enabled, active);
                            if response.clicked() && enabled {
                                picked = Some(MenuEntry::Command(cmd));
                                ui.close();
                            }
                        }
                        MenuEntry::Action(action) => {
                            let response = item_row(ui, action.label(), "", true, false);
                            if response.clicked() {
                                picked = Some(MenuEntry::Action(action));
                                ui.close();
                            }
                        }
                    }
                }
            });
        }
    });
    picked
}

/// 選單列中的一個項目：左側名稱、右側快捷鍵。
fn item_row(
    ui: &mut egui::Ui,
    label: &str,
    shortcut: &str,
    enabled: bool,
    active: bool,
) -> egui::Response {
    let text = if active {
        RichText::new(format!("\u{2713} {label}")).strong()
    } else {
        RichText::new(label)
    };
    let response = ui
        .add_enabled(
            enabled,
            egui::Button::new(text).min_size(egui::vec2(160.0, 0.0)),
        )
        .on_hover_text(if enabled {
            String::new()
        } else {
            crate::i18n::tr("This command needs a selection.").to_string()
        });
    if !shortcut.is_empty() {
        // 快捷鍵靠右顯示，用弱化顏色避免與項目名稱搶視覺。
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_enabled(
                enabled,
                egui::Label::new(RichText::new(shortcut).weak().small()),
            );
        });
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keymap::Keymap;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    #[test]
    fn menu_bar_opens_top_menu_with_command_items() {
        let mut harness = Harness::new_ui(|ui| {
            let state = MenubarState {
                keymap: &Keymap::default(),
                active_view_mode: ViewMode::Full,
                has_selection: false,
            };
            draw(ui, &state);
        });
        harness.run();
        // 點開第一個頂層選單，確認選單列真的能展開並列出指令項目。
        let title = crate::menu::TOP_MENUS[0].label();
        harness
            .get_by_role_and_label(egui::Role::Button, title)
            .click();
        harness.run();
        let first_item = Command::OpenCursor.name();
        harness.get_by_role_and_label(egui::Role::Button, first_item);
    }
}
