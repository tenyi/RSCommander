//! 剪下／複製／貼上按鍵的轉換。
//!
//! eframe 預設把 Ctrl+X／C／V 轉成 `Cut`／`Copy`／`Paste` 事件並吃掉原本的按鍵，
//! 剪貼簿沒有文字時 Ctrl+V 甚至不產生任何事件，檔案面板因此收不到這些快速鍵。
//! `main` 關閉該轉換（`clipboard_shortcuts: false`），改由這裡依焦點決定：
//!
//! - 文字框有焦點或獨立視窗（Lister）：行為與 eframe 預設相同。
//! - 主視窗的檔案面板：保留按鍵，交給快速鍵對照表；同時送出 `Copy`／`Cut`，
//!   讓已選取的標籤文字仍可複製。

use eframe::egui::{self, Event, Key, Modifiers, ViewportCommand, ViewportId};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Cut,
    Copy,
    Paste,
}

fn action_for(key: Key, m: Modifiers) -> Option<Action> {
    let windows = cfg!(target_os = "windows");
    match key {
        Key::Cut => Some(Action::Cut),
        Key::Copy => Some(Action::Copy),
        Key::Paste => Some(Action::Paste),
        Key::X if m.command_only() => Some(Action::Cut),
        Key::C if m.command_only() => Some(Action::Copy),
        Key::V if m.command_only() => Some(Action::Paste),
        Key::Delete if windows && m.shift => Some(Action::Cut),
        Key::Insert if windows && m.ctrl => Some(Action::Copy),
        Key::Insert if windows && m.shift => Some(Action::Paste),
        _ => None,
    }
}

/// 註冊到 egui 後，每個視窗的輸入都會先經過 [`egui::Plugin::input_hook`]。
pub(crate) struct ClipboardKeys;

impl egui::Plugin for ClipboardKeys {
    fn debug_name(&self) -> &'static str {
        "ClipboardKeys"
    }

    fn input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        let is_root = input.viewport_id == ViewportId::ROOT;
        let to_widgets = !is_root || ctx.egui_wants_keyboard_input();
        let mut events = Vec::with_capacity(input.events.len());
        for event in input.events.drain(..) {
            let action = match &event {
                Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => action_for(*key, *modifiers),
                _ => None,
            };
            let Some(action) = action else {
                events.push(event);
                continue;
            };
            if !to_widgets {
                events.push(event);
            }
            match action {
                Action::Cut => events.push(Event::Cut),
                Action::Copy => events.push(Event::Copy),
                Action::Paste if !to_widgets => {}
                // eframe 會在下一幀送來 `Paste` 事件，但只處理主視窗的要求。
                Action::Paste if is_root => {
                    ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::RequestPaste);
                }
                Action::Paste => {
                    if let Some(text) = clipboard_text() {
                        events.push(Event::Paste(text.replace("\r\n", "\n")));
                    }
                }
            }
        }
        input.events = events;
    }
}

fn clipboard_text() -> Option<String> {
    // 單元測試不讀使用者真實的系統剪貼簿。
    if cfg!(test) {
        return Some("test clipboard".to_string());
    }
    let text = arboard::Clipboard::new().ok()?.get_text().ok()?;
    (!text.is_empty()).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::Plugin as _;

    fn key(key: Key) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::COMMAND,
        }
    }

    fn hook(ctx: &egui::Context, viewport_id: ViewportId, event: Event) -> Vec<Event> {
        let mut input = egui::RawInput {
            viewport_id,
            events: vec![event],
            ..Default::default()
        };
        ClipboardKeys.input_hook(ctx, &mut input);
        input.events
    }

    #[test]
    fn file_panel_keeps_the_key_presses() {
        let ctx = egui::Context::default();
        let root = ViewportId::ROOT;
        assert_eq!(
            hook(&ctx, root, key(Key::C)),
            vec![key(Key::C), Event::Copy]
        );
        assert_eq!(hook(&ctx, root, key(Key::X)), vec![key(Key::X), Event::Cut]);
        assert_eq!(hook(&ctx, root, key(Key::V)), vec![key(Key::V)]);
        assert_eq!(hook(&ctx, root, key(Key::A)), vec![key(Key::A)]);
    }

    #[test]
    fn focused_widget_gets_clipboard_events_only() {
        let ctx = egui::Context::default();
        ctx.memory_mut(|m| m.request_focus(egui::Id::unique("text")));
        let root = ViewportId::ROOT;
        assert_eq!(hook(&ctx, root, key(Key::C)), vec![Event::Copy]);
        assert_eq!(hook(&ctx, root, key(Key::X)), vec![Event::Cut]);
        // 文字由 eframe 在下一幀送來。
        assert!(hook(&ctx, root, key(Key::V)).is_empty());
    }

    #[test]
    fn separate_window_gets_clipboard_events_only() {
        let ctx = egui::Context::default();
        let lister = ViewportId::from_hash_of("lister");
        assert_eq!(hook(&ctx, lister, key(Key::C)), vec![Event::Copy]);
        assert_eq!(
            hook(&ctx, lister, key(Key::V)),
            vec![Event::Paste("test clipboard".to_string())]
        );
    }
}
