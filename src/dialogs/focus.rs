//! 對話框共用的鍵盤焦點與 Enter 處理。

use std::ops::Range;

use eframe::egui::{self, Key, Response};

use crate::app::inline_rename_select_len;

/// 「下次聚焦輸入框時要選取內容」的旗標。
fn select_flag() -> egui::Id {
    egui::Id::unique("dialog_select_on_focus")
}

fn enter_event(event: &egui::Event) -> bool {
    matches!(
        event,
        egui::Event::Key { key: Key::Enter, pressed: true, modifiers, .. } if modifiers.is_none()
    )
}

pub(crate) fn clear_focus(ctx: &egui::Context) {
    ctx.memory_mut(|m| {
        if let Some(id) = m.focused() {
            m.surrender_focus(id);
        }
    });
}

/// 對話框剛開啟：收回主視窗的焦點，並忽略用來開啟它的那次 Enter。
pub(crate) fn dialog_opened(ctx: &egui::Context) {
    clear_focus(ctx);
    ctx.data_mut(|d| d.insert_temp(select_flag(), true));
    ctx.input_mut(|i| i.events.retain(|event| !enter_event(event)));
}

/// 沒有其他控制項取得焦點時，讓輸入框取得焦點。
/// 首次顯示與按 Enter 未通過後會選取 `range` 指定的字元，方便直接輸入取代。
pub(crate) fn autofocus(ui: &egui::Ui, field: &Response, range: impl FnOnce() -> Range<usize>) {
    if !field.enabled() {
        return;
    }
    let ctx = ui.ctx();
    // 這一幀不搶回焦點，Tab 才能移走，`enter_pressed` 也才看得到 Enter。
    let enter = ctx.input(|i| i.key_pressed(Key::Enter));
    if enter && field.lost_focus() {
        ctx.data_mut(|d| d.insert_temp(select_flag(), true));
    }
    if enter || field.lost_focus() {
        return;
    }
    if ctx.memory(|m| m.focused().is_some()) {
        return;
    }
    field.request_focus();
    if ctx
        .data_mut(|d| d.remove_temp::<bool>(select_flag()))
        .unwrap_or(false)
    {
        let range = range();
        let mut state = egui::TextEdit::load_state(ctx, field.id).unwrap_or_default();
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::two(
                egui::text::CCursor::new(range.start),
                egui::text::CCursor::new(range.end),
            )));
        state.store(ctx, field.id);
    }
}

/// 全部字元。
pub(crate) fn whole(text: &str) -> Range<usize> {
    0..text.chars().count()
}

/// 路徑最後一段的名稱；檔案不含副檔名。
pub(crate) fn name_part(path: &str, is_dir: bool) -> Range<usize> {
    let name_at = path
        .rfind(std::path::is_separator)
        .map_or(0, |index| index + 1);
    let start = path[..name_at].chars().count();
    start..start + inline_rename_select_len(&path[name_at..], is_dir)
}

/// Enter 是否要執行對話框的主要動作；在所有輸入框之後呼叫。
/// 單行輸入框按 Enter 會放開焦點；按鈕或核取方塊有焦點時，Enter 屬於該控制項。
/// 按住不放的重複事件不算，避免一路確認到覆寫。
pub(crate) fn enter_pressed(ctx: &egui::Context) -> bool {
    !ctx.any_popup_open()
        && ctx.memory(|m| m.focused().is_none())
        && ctx.input(|i| {
            i.events
                .iter()
                .any(|e| enter_event(e) && !matches!(e, egui::Event::Key { repeat: true, .. }))
        })
}

/// 焦點留在這組按鈕內，預設為 `default`，並在目前按鈕外加框。
pub(crate) fn focus_buttons(ui: &egui::Ui, buttons: &[&Response], default: usize) {
    let focused = buttons
        .iter()
        .position(|button| button.has_focus())
        .unwrap_or_else(|| {
            buttons[default].request_focus();
            default
        });
    ui.painter().rect_stroke(
        buttons[focused].rect.expand(1.0),
        6.0,
        egui::Stroke::new(1.5, ui.visuals().strong_text_color()),
        egui::StrokeKind::Outside,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_part_selects_last_component() {
        let sep = std::path::MAIN_SEPARATOR;
        assert_eq!(name_part("new.txt", false), 0..3);
        assert_eq!(name_part(&format!("資料{sep}報告.txt"), false), 3..5);
        assert_eq!(name_part(&format!("a{sep}v1.0"), true), 2..6);
    }
}
