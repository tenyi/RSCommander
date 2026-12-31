//! 內建文字編輯器（`rscommander --edit <檔案>`）。
//!
//! 在獨立行程執行：平常不占檔案管理器的記憶體，關閉後由作業系統全部收回，
//! 編輯器當掉也不影響進行中的檔案作業。文件的儲存方式參考 MadEdit 的核心設計。

pub(crate) mod buffer;
mod compare;
pub(crate) mod file;
pub(crate) mod find;
pub(crate) mod highlight;
#[cfg(target_os = "macos")]
mod quit_macos;
mod view;

use std::path::{Path, PathBuf};

use eframe::egui::{self, Align2, Key, Modifiers, RichText, ViewportCommand};
use encoding_rs::{Encoding, UTF_16BE, UTF_16LE};

use self::buffer::Buffer;
use self::file::{Format, Newline, Stamp};
use self::find::{Find, select_next};
use self::highlight::Highlight;
use self::view::{Look, View};
use crate::core::config::Config;
use crate::dialogs::focus::focus_buttons;
use crate::icons;
use crate::skin::{self, Tone};
use crate::viewer::TEXT_ENCODINGS;

pub use self::compare::run as run_compare;

/// 編輯器行程的進入點。
pub fn run(path: &Path) -> eframe::Result {
    let config = Config::load_first(&Config::default_path());
    let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1000.0, 700.0])
            .with_min_inner_size([480.0, 240.0])
            .with_title("RSCommander")
            .with_icon(std::sync::Arc::new(icons::app_icon_data(
                config.app_icon,
                256,
            ))),
        ..Default::default()
    };
    eframe::run_native(
        "RSCommander Editor",
        options,
        Box::new(move |cc| {
            #[cfg(target_os = "macos")]
            quit_macos::ask_before_quit(&cc.egui_ctx);
            Ok(Box::new(EditorApp::new(&cc.egui_ctx, path, config)))
        }),
    )
}

/// 等待使用者決定的提示。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Prompt {
    /// 有未存檔的變更時要求關閉。
    Close,
    /// 檔案已被其他程式改過；`close` 表示存檔後要關閉。
    Overwrite { close: bool },
}

struct Document {
    buffer: Buffer,
    highlight: Highlight,
    format: Format,
    saved_format: Format,
    decode_errors: bool,
    stamp: Option<Stamp>,
}

impl Document {
    fn open(path: &Path, encoding: Option<&'static Encoding>) -> Result<(Self, bool), String> {
        let loaded = file::load(path, encoding)?;
        let buffer = Buffer::new(&loaded.text);
        Ok((
            Self {
                highlight: Highlight::new(path, &buffer.lines[0]),
                buffer,
                format: loaded.format,
                saved_format: loaded.format,
                decode_errors: loaded.decode_errors,
                stamp: loaded.stamp,
            },
            loaded.mixed_newlines,
        ))
    }

    fn is_modified(&self) -> bool {
        self.buffer.is_modified() || self.format != self.saved_format
    }

    /// 存檔；`overwrite` 為 `false` 時不蓋掉其他程式的變更。
    fn save(&mut self, path: &Path, overwrite: bool) -> Result<(), SaveError> {
        if self.decode_errors {
            return Err(SaveError::Failed(
                tr!("Not saved: some bytes could not be decoded, so saving would lose data.")
                    .to_string(),
            ));
        }
        let now = file::stamp(path);
        // 檔案已被刪除時直接重建；內容只剩在編輯器裡。
        if !overwrite && now.is_some() && now != self.stamp {
            return Err(SaveError::ChangedOnDisk);
        }
        let text = self.buffer.text(self.format.newline.as_str());
        self.stamp = file::save(path, &text, self.format).map_err(SaveError::Failed)?;
        self.saved_format = self.format;
        self.buffer.mark_saved();
        Ok(())
    }
}

enum SaveError {
    /// 檔案開啟後被其他程式改過。
    ChangedOnDisk,
    Failed(String),
}

pub(crate) struct EditorApp {
    path: PathBuf,
    config: Config,
    doc: Result<Document, String>,
    view: View,
    find: Find,
    /// 下一幀把焦點放到搜尋欄。
    focus_find: bool,
    prompt: Option<Prompt>,
    allow_close: bool,
    /// 狀態列訊息與是否為錯誤。
    status: (String, bool),
    title: String,
}

impl EditorApp {
    pub(crate) fn new(ctx: &egui::Context, path: PathBuf, config: Config) -> Self {
        crate::app::apply_editor_look(ctx, &config, true);
        let mut app = Self {
            doc: Err(String::new()),
            path,
            config,
            view: View::default(),
            find: Find::default(),
            focus_find: false,
            prompt: None,
            allow_close: false,
            status: Default::default(),
            title: String::new(),
        };
        app.load(None);
        app
    }

    fn load(&mut self, encoding: Option<&'static Encoding>) {
        self.status = Default::default();
        self.doc = Document::open(&self.path, encoding).map(|(doc, mixed)| {
            if doc.decode_errors {
                self.status = (
                    tr!("Some bytes could not be decoded. Reopen with another encoding before saving.").to_string(),
                    true,
                );
            } else if mixed {
                self.status = (
                    tr!(
                        "Mixed line endings. Saving changes all of them to {}.",
                        doc.format.newline.name()
                    ),
                    true,
                );
            }
            doc
        });
        self.view = View::default();
    }

    fn save(&mut self, ctx: &egui::Context, overwrite: bool, close: bool) {
        let Ok(doc) = &mut self.doc else { return };
        match doc.save(&self.path, overwrite) {
            Ok(()) => {
                self.status = (tr!("Saved.").to_string(), false);
                if close {
                    self.allow_close = true;
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
            }
            Err(SaveError::ChangedOnDisk) => self.prompt = Some(Prompt::Overwrite { close }),
            Err(SaveError::Failed(err)) => self.status = (err, true),
        }
    }

    fn search(&mut self, forward: bool) {
        let Ok(doc) = &mut self.doc else { return };
        self.status = match self.find.compile() {
            Ok(None) => return,
            Ok(Some(re)) if select_next(&mut doc.buffer, &re, forward) => Default::default(),
            Ok(Some(_)) => (tr!("Not found.").to_string(), false),
            Err(err) => (err, true),
        };
        self.view.reveal();
    }

    fn replace(&mut self, all: bool) {
        let Ok(doc) = &mut self.doc else { return };
        match self.find.compile() {
            Ok(None) => {}
            Ok(Some(re)) if all => {
                let count = self.find.replace_all(&mut doc.buffer, &re);
                self.status = (tr!("Replaced {} match(es).", count), false);
                self.view.reveal();
            }
            Ok(Some(re)) => {
                self.find.replace_current(&mut doc.buffer, &re);
                self.search(true);
            }
            Err(err) => self.status = (err, true),
        }
    }

    fn open_find(&mut self) {
        if let Ok(doc) = &self.doc {
            let selected = doc.buffer.selected_text();
            if !selected.is_empty() && !selected.contains('\n') {
                self.find.query = selected;
            }
            self.find.open = true;
            self.focus_find = true;
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        const CMD: Modifiers = Modifiers::COMMAND;
        let hit = |modifiers, key| ctx.input_mut(|i| i.consume_key(modifiers, key));
        if hit(CMD, Key::S) {
            self.save(ctx, false, false);
        }
        if hit(CMD, Key::W) {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        if hit(CMD, Key::F) || hit(CMD, Key::H) {
            self.open_find();
        }
        // `consume_key` 忽略多按的 Shift，所以先比對有 Shift 的組合。
        if hit(Modifiers::SHIFT, Key::F3) || hit(CMD | Modifiers::SHIFT, Key::G) {
            self.search(false);
        } else if hit(Modifiers::NONE, Key::F3) || hit(CMD, Key::G) {
            self.search(true);
        }
        if self.find.open && hit(Modifiers::NONE, Key::Escape) {
            self.find.open = false;
            self.view.focus();
        }
    }

    fn undo_redo(&mut self, undo: bool, redo: bool) {
        let Ok(doc) = &mut self.doc else { return };
        if (undo && doc.buffer.undo()) || (redo && doc.buffer.redo()) {
            self.view.reveal();
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        let Ok(doc) = &self.doc else { return };
        let (modified, can_undo, can_redo) = (
            doc.is_modified(),
            doc.buffer.can_undo(),
            doc.buffer.can_redo(),
        );
        ui.horizontal(|ui| {
            if skin::enabled_button(ui, modified, tr!("Save"), Tone::Blue).clicked() {
                self.save(ui.ctx(), false, false);
            }
            let undo = skin::enabled_button(ui, can_undo, tr!("Undo"), Tone::Silver).clicked();
            let redo = skin::enabled_button(ui, can_redo, tr!("Redo"), Tone::Silver).clicked();
            if undo || redo {
                self.undo_redo(undo, redo);
                self.view.focus();
            }
            if skin::button(ui, tr!("Find")).clicked() {
                self.open_find();
            }
        });
        if self.find.open {
            self.find_bar(ui);
        }
    }

    fn find_bar(&mut self, ui: &mut egui::Ui) {
        let mut next = false;
        ui.horizontal_wrapped(|ui| {
            let query = skin::field(
                ui,
                egui::TextEdit::singleline(&mut self.find.query)
                    .desired_width(220.0)
                    .hint_text(tr!("Search")),
            );
            if std::mem::take(&mut self.focus_find) {
                query.request_focus();
            }
            // 按 Enter 會讓單行欄位失去焦點；繼續留在欄位才能連續找下一個。
            if query.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                next = true;
                self.focus_find = true;
            }
            skin::checkbox(ui, &mut self.find.match_case, tr!("Case sensitive"));
            skin::checkbox(ui, &mut self.find.regex, tr!("Regex"));
            next |= skin::button(ui, tr!("Find next")).clicked();
            if skin::button(ui, tr!("Find previous")).clicked() {
                self.search(false);
            }
            skin::field(
                ui,
                egui::TextEdit::singleline(&mut self.find.replacement)
                    .desired_width(180.0)
                    .hint_text(tr!("Replace")),
            );
            if skin::button(ui, tr!("Replace next")).clicked() {
                self.replace(false);
            }
            if skin::button(ui, tr!("Replace all")).clicked() {
                self.replace(true);
            }
        });
        if next {
            self.search(true);
        }
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        let Ok(doc) = &mut self.doc else { return };
        let modified = doc.is_modified();
        let mut reopen = None;
        ui.horizontal(|ui| {
            let head = doc.buffer.sel.head;
            let column = doc.buffer.lines[head.line][..head.col].chars().count() + 1;
            ui.label(tr!("Ln {}, Col {}", head.line + 1, column));
            ui.separator();
            let bom = if doc.format.bom { " BOM" } else { "" };
            ui.menu_button(format!("{}{bom}", doc.format.encoding.name()), |ui| {
                ui.menu_button(tr!("Save with encoding"), |ui| {
                    for encoding in TEXT_ENCODINGS {
                        if ui.button(encoding.name()).clicked() {
                            doc.format.encoding = encoding;
                            doc.format.bom = encoding == UTF_16LE || encoding == UTF_16BE;
                            ui.close();
                        }
                    }
                });
                // 重新載入會丟掉變更，所以要先存檔或復原。
                ui.add_enabled_ui(!modified, |ui| {
                    ui.menu_button(tr!("Reopen with encoding"), |ui| {
                        for encoding in TEXT_ENCODINGS {
                            if ui.button(encoding.name()).clicked() {
                                reopen = Some(encoding);
                                ui.close();
                            }
                        }
                    });
                });
            });
            ui.menu_button(doc.format.newline.name(), |ui| {
                for newline in Newline::ALL {
                    if ui.button(newline.name()).clicked() {
                        doc.format.newline = newline;
                        ui.close();
                    }
                }
            });
            ui.separator();
            ui.label(doc.highlight.name().unwrap_or(tr!("Plain text")));
            ui.separator();
            let (text, is_error) = &self.status;
            let color = if *is_error {
                ui.visuals().error_fg_color
            } else {
                ui.visuals().text_color()
            };
            ui.add(egui::Label::new(RichText::new(text).color(color)).truncate())
                .on_hover_text(text);
        });
        if reopen.is_some() {
            self.load(reopen);
        }
    }

    fn prompt_ui(&mut self, ctx: &egui::Context) {
        let Some(prompt) = self.prompt else { return };
        let mut answer = None;
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            answer = Some(0);
        }
        let name = self.file_name();
        let (title, text, yes, no) = match prompt {
            Prompt::Close => (
                tr!("Save changes?"),
                tr!("\"{}\" has unsaved changes.", name),
                tr!("Save"),
                Some(tr!("Don't save")),
            ),
            Prompt::Overwrite { .. } => (
                tr!("File changed on disk"),
                tr!(
                    "Another program changed \"{}\" after it was opened. Overwriting discards those changes.",
                    name
                ),
                tr!("Overwrite"),
                None,
            ),
        };
        egui::Window::new(title)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .order(egui::Order::Foreground)
            .default_width(380.0)
            .show(ctx, |ui| {
                ui.label(text);
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let tone = if no.is_some() { Tone::Blue } else { Tone::Red };
                    let yes = skin::button_tone(ui, yes, tone);
                    let no = no.map(|no| skin::button_tone(ui, no, Tone::Red));
                    let cancel = skin::button(ui, tr!("Cancel"));
                    if yes.clicked() {
                        answer = Some(1);
                    }
                    if no.as_ref().is_some_and(|no| no.clicked()) {
                        answer = Some(2);
                    }
                    if cancel.clicked() {
                        answer = Some(0);
                    }
                    // 未存檔時預設儲存；覆寫別人的變更則預設取消。
                    match &no {
                        Some(no) => focus_buttons(ui, &[&yes, no, &cancel], 0),
                        None => focus_buttons(ui, &[&yes, &cancel], 1),
                    }
                });
            });
        let Some(answer) = answer else { return };
        self.prompt = None;
        match (answer, prompt) {
            (1, Prompt::Close) => self.save(ctx, false, true),
            (1, Prompt::Overwrite { close }) => self.save(ctx, true, close),
            (2, _) => {
                self.allow_close = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
            _ => self.view.focus(),
        }
    }

    fn file_name(&self) -> String {
        self.path
            .file_name()
            .unwrap_or(self.path.as_os_str())
            .to_string_lossy()
            .into_owned()
    }

    fn is_modified(&self) -> bool {
        self.doc.as_ref().is_ok_and(Document::is_modified)
    }
}

impl eframe::App for EditorApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if ctx.input(|i| i.viewport().close_requested()) && !self.allow_close && self.is_modified()
        {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            // 視窗縮到最小時也要看得到提示。
            ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(ViewportCommand::Focus);
            self.prompt.get_or_insert(Prompt::Close);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        crate::app::apply_editor_look(&ctx, &self.config, false);
        if self.prompt.is_none() {
            self.shortcuts(&ctx);
        }
        egui::Panel::top("editor_toolbar").show(ui, |ui| {
            ui.add_enabled_ui(self.prompt.is_none(), |ui| self.toolbar(ui));
        });
        egui::Panel::bottom("editor_status").show(ui, |ui| {
            ui.add_enabled_ui(self.prompt.is_none(), |ui| self.status_bar(ui));
        });
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| match &mut self.doc {
                Ok(doc) => {
                    let enabled = self.prompt.is_none();
                    if enabled {
                        self.view.keys(ui, &mut doc.buffer, true);
                    }
                    let look = Look {
                        highlight: Some(&mut doc.highlight),
                        rows: None,
                        font: egui::TextStyle::Monospace.resolve(ui.style()),
                        color: ui.visuals().text_color(),
                        enabled,
                        label: tr!("Text editor"),
                    };
                    self.view.show(ui, &mut doc.buffer, look);
                }
                Err(err) => {
                    ui.centered_and_justified(|ui| ui.label(err.as_str()));
                }
            });
        self.prompt_ui(&ctx);
        let modified = self.is_modified();
        #[cfg(target_os = "macos")]
        quit_macos::set_modified(modified);
        let mark = if modified { "*" } else { "" };
        let title = format!("{}{mark} - RSCommander", self.file_name());
        if title != self.title {
            ctx.send_viewport_cmd(ViewportCommand::Title(title.clone()));
            self.title = title;
        }
    }
}

#[cfg(test)]
mod tests {
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use super::*;

    type Editor = Harness<'static, EditorApp>;

    fn open(name: &str, bytes: &[u8]) -> (Editor, PathBuf) {
        let dir = std::env::temp_dir().join(format!("rsc_edit_ui_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        let file = path.clone();
        let mut harness = Harness::builder()
            .with_size(egui::Vec2::new(900.0, 500.0))
            // 測試字型沒有中文；比照正式執行時以方框代替。
            .allow_missing_glyphs()
            .build_eframe(move |cc| EditorApp::new(&cc.egui_ctx, file, Config::default()));
        harness.run_steps(3);
        (harness, path)
    }

    fn click(harness: &mut Editor, label: &str) {
        harness
            .get_by_role_and_label(egui::Role::Button, label)
            .click();
        harness.run_steps(3);
    }

    fn type_text(harness: &mut Editor, text: &str) {
        harness.event(egui::Event::Text(text.to_string()));
        harness.run_steps(2);
    }

    fn buffer(harness: &Editor) -> &Buffer {
        &harness.state().doc.as_ref().ok().unwrap().buffer
    }

    #[test]
    fn typing_saving_and_undo_work_through_the_window() {
        let (mut harness, path) = open("type.rs", b"fn a() {\r\n    x\r\n}\r\n");
        type_text(&mut harness, "// ");
        // 輸入法：組字中的按鍵不可動到內容，確定後才輸入。
        harness.event(egui::Event::Ime(egui::ImeEvent::Preedit {
            text: "ㄓㄨ".to_string(),
            active_range_chars: None,
        }));
        harness.key_press(Key::Backspace);
        harness.run_steps(2);
        assert_eq!(buffer(&harness).lines[0], "// fn a() {");
        harness.event(egui::Event::Ime(egui::ImeEvent::Commit("註解".to_string())));
        harness.run_steps(2);
        harness.key_press(Key::Enter);
        harness.run_steps(2);
        assert!(harness.state().is_modified());
        harness.key_press_modifiers(Modifiers::COMMAND, Key::S);
        harness.run_steps(2);
        assert!(!harness.state().is_modified());
        let saved = std::fs::read_to_string(&path).unwrap();
        assert_eq!(saved, "// 註解\r\nfn a() {\r\n    x\r\n}\r\n");
        harness.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        harness.run_steps(2);
        assert_eq!(buffer(&harness).lines[0], "// 註解fn a() {");
        assert!(harness.state().is_modified());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn closing_with_changes_asks_and_can_save() {
        let (mut harness, path) = open("close.txt", b"old");
        let close = |harness: &mut Editor| {
            harness
                .input_mut()
                .viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .events
                .push(egui::ViewportEvent::Close);
            harness.run_steps(3);
        };
        close(&mut harness);
        assert!(harness.state().prompt.is_none());
        type_text(&mut harness, "new ");
        close(&mut harness);
        assert!(harness.state().prompt == Some(Prompt::Close));
        // 提示開啟時不可再改到內容。
        type_text(&mut harness, "zzz");
        click(&mut harness, "Cancel");
        assert!(!harness.state().allow_close);
        assert_eq!(buffer(&harness).lines[0], "new old");

        // 其他程式改過檔案：先確認，不可直接覆寫。
        std::fs::write(&path, "changed elsewhere").unwrap();
        close(&mut harness);
        harness
            .get_all_by_role_and_label(egui::Role::Button, "Save")
            .last()
            .unwrap()
            .click();
        harness.run_steps(3);
        assert!(harness.state().prompt == Some(Prompt::Overwrite { close: true }));
        assert_eq!(std::fs::read(&path).unwrap(), b"changed elsewhere");
        // 覆寫提示按 Enter 預設取消；未存檔提示按 Enter 預設儲存。
        harness.key_press(Key::Enter);
        harness.run_steps(3);
        assert!(harness.state().prompt.is_none());
        assert_eq!(std::fs::read(&path).unwrap(), b"changed elsewhere");
        assert_eq!(buffer(&harness).lines[0], "new old");
        close(&mut harness);
        harness.key_press(Key::Enter);
        harness.run_steps(3);
        assert!(harness.state().prompt == Some(Prompt::Overwrite { close: true }));
        click(&mut harness, "Overwrite");
        assert!(harness.state().allow_close);
        assert_eq!(std::fs::read(&path).unwrap(), b"new old");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn find_bar_searches_and_replaces() {
        let (mut harness, path) = open("find.txt", "一 cat\n二 cat\n三 dog\n".as_bytes());
        harness.key_press_modifiers(Modifiers::COMMAND, Key::F);
        harness.run_steps(3);
        type_text(&mut harness, "cat");
        assert_eq!(harness.state().find.query, "cat");
        for line in [0, 1, 0] {
            harness.key_press(Key::Enter);
            harness.run_steps(3);
            assert_eq!(buffer(&harness).sel.head.line, line);
        }
        harness.state_mut().find.replacement = "貓".to_string();
        click(&mut harness, "Replace all");
        assert_eq!(buffer(&harness).text("|"), "一 貓|二 貓|三 dog|");
        harness.get_by_label("Replaced 2 match(es).");
        harness.key_press(Key::Escape);
        harness.run_steps(3);
        assert!(!harness.state().find.open);
        type_text(&mut harness, "!");
        assert!(buffer(&harness).text("").contains('!'));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn mouse_and_scrolling_reach_the_right_text() {
        let long = "a中".repeat(20_000);
        let mut text = "x = 1\n".repeat(5000);
        text.push_str(&long);
        let (mut harness, path) = open("mouse.txt", text.as_bytes());
        let area = harness.get_by_label("Text editor").rect();
        let font = egui::TextStyle::Monospace.resolve(&harness.ctx.global_style());
        let row = harness.ctx.fonts_mut(|f| f.row_height(&font)).ceil();
        let pos = egui::pos2(area.right() - 200.0, area.top() + row * 2.5);
        harness.event(egui::Event::PointerMoved(pos));
        for pressed in [true, false] {
            harness.event(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
            harness.run_steps(2);
        }
        assert_eq!(buffer(&harness).sel.head, buffer::Pos::new(2, 5));
        // 跳到檔尾的超長行：捲動後仍可在正確位置輸入。
        harness.key_press_modifiers(Modifiers::COMMAND, Key::End);
        harness.run_steps(3);
        type_text(&mut harness, "尾");
        assert!(buffer(&harness).lines[5000].ends_with("中尾"));
        assert_eq!(buffer(&harness).lines.len(), 5001);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn unreadable_content_is_reported_and_never_overwritten() {
        let (harness, path) = open("bin.dat", b"\x7fELF\0\0\0\x01");
        harness.get_by_label("This looks like a binary file, so it was not opened for editing.");
        std::fs::remove_file(path).unwrap();

        let (mut harness, path) = open("bad.txt", b"abc");
        std::fs::write(&path, b"\xFFabc").unwrap();
        harness.state_mut().load(Some(encoding_rs::UTF_8));
        harness.run_steps(2);
        type_text(&mut harness, "x");
        harness.key_press_modifiers(Modifiers::COMMAND, Key::S);
        harness.run_steps(2);
        assert_eq!(std::fs::read(&path).unwrap(), b"\xFFabc");
        assert!(harness.state().status.1);
        std::fs::remove_file(path).unwrap();
    }
}
