//! 比對視窗（`rscommander --compare <左> <右>`）。
//!
//! 和內建編輯器一樣在獨立行程執行，並共用文字緩衝區、檔案讀寫與搜尋；關閉後記憶體
//! 全部歸還，未存檔的修改也不受檔案管理器結束影響。

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui::text::{LayoutJob, TextFormat};
use eframe::egui::{
    self, Align2, Color32, FontId, Id, Key, Modifiers, Pos2, Rect, RichText, Sense, Vec2,
    ViewportCommand,
};
use encoding_rs::Encoding;

use super::buffer::Pos;
use super::find::{Find, select_next};
use super::highlight::Span;
use super::view::{Look, Rows, View};
use super::{Document, SaveError};
use crate::app::selected_red;
use crate::core::compare::{
    BinaryScan, HEX_ROW, TextDiff, TextOptions, diff_chars, diff_lines, scan_binary,
};
use crate::core::config::Config;
use crate::core::fonts::{self, FontEntry};
use crate::dialogs::focus::focus_buttons;
use crate::icons;
use crate::skin::{self, Tone};
use crate::viewer::TEXT_ENCODINGS;

const FONT_SIZES: [u8; 12] = [10, 11, 12, 13, 14, 16, 18, 20, 22, 24, 28, 32];
const DEFAULT_FONT_SIZE: u8 = 16;
const MIN_UI_FONT_SIZE: f32 = 15.0;
const BAR: f32 = 12.0;
/// 二進位檢視每列的字元數：位移、十六進位與文字。
const HEX_COLUMNS: usize = 12 + 3 * HEX_ROW as usize + 1 + HEX_ROW as usize;

/// 比對視窗行程的進入點。
pub fn run(left: &Path, right: &Path) -> eframe::Result {
    let config = Config::load_first(&Config::default_path());
    let paths = [left, right].map(absolute);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1400.0, 800.0])
            .with_min_inner_size([640.0, 360.0])
            .with_title("RSCommander")
            .with_icon(std::sync::Arc::new(icons::app_icon_data(
                config.app_icon,
                256,
            ))),
        ..Default::default()
    };
    eframe::run_native(
        "RSCommander Compare",
        options,
        Box::new(move |cc| {
            #[cfg(target_os = "macos")]
            super::quit_macos::ask_before_quit(&cc.egui_ctx);
            Ok(Box::new(CompareApp::new(
                &cc.egui_ctx,
                paths,
                config,
                Prefs::locations(),
            )))
        }),
    )
}

fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

/// 比對視窗自己記住的選項。
///
/// 另存一個檔案：主程式會以自己記憶體中的設定覆寫 `rscommander.ini`。
#[derive(Clone, Debug, PartialEq)]
struct Prefs {
    text: TextOptions,
    /// 上下排列，而不是左右排列。
    stacked: bool,
    font_size: u8,
    /// 空字串代表內建的等寬字型。
    font_family: String,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            text: TextOptions::default(),
            stacked: false,
            font_size: DEFAULT_FONT_SIZE,
            font_family: String::new(),
        }
    }
}

impl Prefs {
    /// 依序嘗試的存放位置，規則與主設定檔相同：先放執行檔旁，不能寫入時放使用者資料夾。
    fn locations() -> Vec<PathBuf> {
        [Some(Config::default_path()), Config::user_path()]
            .into_iter()
            .flatten()
            .map(|path| path.with_file_name("rscommander-compare.ini"))
            .collect()
    }

    fn parse(text: &str) -> Self {
        let mut prefs = Self::default();
        for (key, value) in text.lines().filter_map(|line| line.split_once('=')) {
            let flag = value == "1";
            match key {
                "match_case" => prefs.text.match_case = flag,
                "ignore_spaces" => prefs.text.ignore_spaces = flag,
                "ignore_frequent" => prefs.text.ignore_frequent = flag,
                "stacked" => prefs.stacked = flag,
                "font_size" => {
                    if let Some(size) = value.parse().ok().filter(|v| FONT_SIZES.contains(v)) {
                        prefs.font_size = size;
                    }
                }
                "font_family" => prefs.font_family = value.to_string(),
                _ => {}
            }
        }
        prefs
    }

    fn serialize(&self) -> String {
        format!(
            "match_case={}\nignore_spaces={}\nignore_frequent={}\nstacked={}\nfont_size={}\nfont_family={}\n",
            u8::from(self.text.match_case),
            u8::from(self.text.ignore_spaces),
            u8::from(self.text.ignore_frequent),
            u8::from(self.stacked),
            self.font_size,
            self.font_family
        )
    }
}

/// 有未存檔的修改時，存檔或捨棄後要接著做的事。
#[derive(Clone, Copy, PartialEq, Eq)]
enum After {
    Nothing,
    Close,
    Reload,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Prompt {
    Unsaved(After),
    /// 某一側的檔案已被其他程式改過。
    Overwrite(usize, After),
}

type Marks = Rc<[Vec<Range<usize>>; 2]>;

struct TextPair {
    docs: [Document; 2],
    read_only: [bool; 2],
    diff: TextDiff,
    /// `diff` 對應的內容編號。
    serials: [u64; 2],
    /// 行內差異的快取，以列為鍵。
    marks: RefCell<HashMap<usize, Marks>>,
    /// 磁碟上的兩個檔案是否完全相同。
    same_bytes: bool,
    /// 最長的行約略的寬度，以半形字元計。
    columns: usize,
}

impl TextPair {
    fn serials(&self) -> [u64; 2] {
        [0, 1].map(|side| self.docs[side].buffer.serial())
    }

    fn update(&mut self, options: TextOptions) {
        let [left, right] = &self.docs;
        self.diff = diff_lines(&left.buffer.lines, &right.buffer.lines, options);
        self.serials = self.serials();
        self.marks.borrow_mut().clear();
        self.columns = self
            .docs
            .iter()
            .flat_map(|doc| &doc.buffer.lines)
            .map(|line| line.chars().map(|c| 1 + usize::from(!c.is_ascii())).sum())
            .max()
            .unwrap_or(0);
    }

    fn line(&self, side: usize, row: usize) -> Option<&str> {
        let line = (*self.diff.lines[side].get(row)?)?;
        Some(&self.docs[side].buffer.lines[line])
    }

    fn marks(&self, row: usize, options: TextOptions) -> Marks {
        self.marks
            .borrow_mut()
            .entry(row)
            .or_insert_with(|| {
                Rc::new(match (self.line(0, row), self.line(1, row)) {
                    (Some(left), Some(right)) => diff_chars(left, right, options),
                    (left, right) => [left, right].map(|line| match line {
                        Some(line) if !line.is_empty() => std::iter::once(0..line.len()).collect(),
                        _ => Vec::new(),
                    }),
                })
            })
            .clone()
    }
}

struct BinaryPair {
    files: [File; 2],
    sizes: [u64; 2],
    scan: Arc<Mutex<BinaryScan>>,
    cancel: Arc<AtomicBool>,
    top: f64,
    /// 目前的差異區塊。
    current: Option<usize>,
}

impl BinaryPair {
    fn open(paths: &[PathBuf; 2]) -> Result<Self, String> {
        let open = |path: &Path| -> Result<(File, u64), String> {
            let fail = |err: &dyn std::fmt::Display| tr!("Cannot open {}: {}", path.display(), err);
            // 先確認是一般檔案：開啟具名管道會一直等待。
            let meta = fs::metadata(path).map_err(|err| fail(&err))?;
            if !meta.is_file() {
                return Err(fail(&tr!("This is not a regular file.")));
            }
            Ok((File::open(path).map_err(|err| fail(&err))?, meta.len()))
        };
        let (left, right) = (open(&paths[0])?, open(&paths[1])?);
        let scan = Arc::new(Mutex::new(BinaryScan::default()));
        let cancel = Arc::new(AtomicBool::new(false));
        let (worker_scan, worker_cancel) = (scan.clone(), cancel.clone());
        let [a, b] = paths.clone();
        std::thread::spawn(move || scan_binary(&a, &b, &worker_scan, &worker_cancel));
        Ok(Self {
            files: [left.0, right.0],
            sizes: [left.1, right.1],
            scan,
            cancel,
            top: 0.0,
            current: None,
        })
    }

    fn rows(&self) -> u64 {
        self.sizes[0].max(self.sizes[1]).div_ceil(HEX_ROW)
    }

    fn read(&mut self, side: usize, rows: &Range<u64>) -> Vec<u8> {
        let mut bytes = Vec::new();
        let file = &mut self.files[side];
        if file.seek(SeekFrom::Start(rows.start * HEX_ROW)).is_ok() {
            let _ = file
                .take((rows.end - rows.start) * HEX_ROW)
                .read_to_end(&mut bytes);
        }
        bytes
    }
}

impl Drop for BinaryPair {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

enum Content {
    /// 無法比對的原因。
    Failed(String),
    Text(Box<TextPair>),
    Binary(BinaryPair),
}

struct CompareApp {
    config: Config,
    prefs: Prefs,
    prefs_paths: Vec<PathBuf>,
    /// 路徑欄的內容。
    fields: [String; 2],
    /// 目前載入的檔案。
    paths: [PathBuf; 2],
    encodings: [Option<&'static Encoding>; 2],
    binary: bool,
    /// 因為不是文字檔才改用二進位；換檔案時要重新判斷。
    auto_binary: bool,
    editing: bool,
    content: Content,
    views: [View; 2],
    /// 兩側共用的捲動位置。
    scroll: (f32, f32),
    /// 最後取得焦點的一側。
    active: usize,
    heads: [Pos; 2],
    /// 下方差異列與上下一個差異的基準列。
    cursor_row: usize,
    find: Find,
    focus_find: bool,
    browse: Option<usize>,
    fonts: Option<Vec<FontEntry>>,
    font_changed: bool,
    prompt: Option<Prompt>,
    allow_close: bool,
    status: (String, bool),
    title: String,
}

impl CompareApp {
    fn new(
        ctx: &egui::Context,
        paths: [PathBuf; 2],
        mut config: Config,
        prefs_paths: Vec<PathBuf>,
    ) -> Self {
        // 比對時常要細看，工具列的字也不要太小。
        config.font_size = config.font_size.max(MIN_UI_FONT_SIZE);
        crate::app::apply_editor_look(ctx, &config, true);
        let prefs = prefs_paths
            .iter()
            .find_map(|path| fs::read_to_string(path).ok())
            .map(|text| Prefs::parse(&text))
            .unwrap_or_default();
        let mut app = Self {
            fields: [0, 1].map(|side: usize| paths[side].display().to_string()),
            paths,
            config,
            font_changed: !prefs.font_family.is_empty(),
            prefs,
            prefs_paths,
            encodings: [None; 2],
            binary: false,
            auto_binary: false,
            editing: false,
            content: Content::Failed(String::new()),
            views: Self::new_views(),
            scroll: (0.0, 0.0),
            active: 0,
            heads: Default::default(),
            cursor_row: 0,
            find: Find::default(),
            focus_find: false,
            browse: None,
            fonts: None,
            prompt: None,
            allow_close: false,
            status: Default::default(),
            title: String::new(),
        };
        app.load();
        app
    }

    fn new_views() -> [View; 2] {
        ["compare_left", "compare_right"].map(|name| View::new(Id::unique(name)))
    }

    /// 讀取路徑欄指定的檔案並比對；內容不是文字時自動改用二進位比對。
    fn load(&mut self) {
        self.status = Default::default();
        for side in 0..2 {
            // 從檔案總管「複製路徑」貼上的路徑帶有引號。
            let typed = self.fields[side].trim().trim_matches('"');
            if Path::new(typed) != self.paths[side] {
                self.paths[side] = absolute(Path::new(typed));
                self.encodings[side] = None;
                if std::mem::take(&mut self.auto_binary) {
                    self.binary = false;
                }
            }
        }
        self.views = Self::new_views();
        // 只有作用中的一側取得焦點。
        self.views[self.active].focus();
        self.scroll = (0.0, 0.0);
        self.heads = Default::default();
        self.cursor_row = 0;
        self.content = if self.binary {
            self.open_binary()
        } else {
            self.open_text()
        };
        if let Content::Text(pair) = &self.content
            && !pair.diff.blocks.is_empty()
        {
            self.go_to_block(0);
        }
    }

    fn open_binary(&self) -> Content {
        BinaryPair::open(&self.paths).map_or_else(Content::Failed, Content::Binary)
    }

    fn open_text(&mut self) -> Content {
        let open = |side: usize| Document::open(&self.paths[side], self.encodings[side]);
        let docs = match (open(0), open(1)) {
            (Ok(left), Ok(right)) => [left, right],
            (Err(err), _) | (_, Err(err)) => {
                let content = self.open_binary();
                if matches!(content, Content::Binary(_)) {
                    self.binary = true;
                    self.auto_binary = true;
                    self.status = (tr!("Compared as binary: {}", err), false);
                }
                return content;
            }
        };
        if docs.iter().any(|(doc, _)| doc.decode_errors) {
            self.status = (
                tr!("Some bytes could not be decoded. Choose another encoding before saving.")
                    .to_string(),
                true,
            );
        } else if let Some((doc, _)) = docs.iter().find(|(_, mixed)| *mixed) {
            self.status = (
                tr!(
                    "Mixed line endings. Saving changes all of them to {}.",
                    doc.format.newline.name()
                ),
                true,
            );
        }
        let mut pair = TextPair {
            docs: docs.map(|(doc, _)| doc),
            read_only: [0, 1].map(|side: usize| {
                fs::metadata(&self.paths[side]).is_ok_and(|meta| meta.permissions().readonly())
            }),
            diff: TextDiff::default(),
            serials: [0; 2],
            marks: RefCell::default(),
            same_bytes: same_bytes(&self.paths),
            columns: 0,
        };
        pair.update(self.prefs.text);
        Content::Text(Box::new(pair))
    }

    fn is_modified(&self) -> bool {
        matches!(&self.content, Content::Text(pair) if pair.docs.iter().any(Document::is_modified))
    }

    /// 內容改變後更新差異。
    fn refresh(&mut self) {
        if let Content::Text(pair) = &mut self.content
            && pair.serials != pair.serials()
        {
            pair.update(self.prefs.text);
            self.cursor_row = self.cursor_row.min(pair.diff.equal.len() - 1);
        }
    }

    fn save(&mut self, ctx: &egui::Context, overwrite: Option<usize>, after: After) {
        let Content::Text(pair) = &mut self.content else {
            return;
        };
        for side in 0..2 {
            if !pair.docs[side].is_modified() {
                continue;
            }
            match pair.docs[side].save(&self.paths[side], overwrite == Some(side)) {
                Ok(()) => self.status = (tr!("Saved.").to_string(), false),
                Err(SaveError::ChangedOnDisk) => {
                    self.prompt = Some(Prompt::Overwrite(side, after));
                    return;
                }
                Err(SaveError::Failed(err)) => {
                    self.status = (err, true);
                    return;
                }
            }
        }
        pair.same_bytes = same_bytes(&self.paths);
        self.proceed(ctx, after);
    }

    fn proceed(&mut self, ctx: &egui::Context, after: After) {
        match after {
            After::Nothing => {}
            After::Close => {
                self.allow_close = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
            After::Reload => self.load(),
        }
    }

    /// 重新載入；有未存檔的修改時先詢問。
    fn reload(&mut self) {
        if self.is_modified() {
            self.prompt = Some(Prompt::Unsaved(After::Reload));
        } else {
            self.load();
        }
    }

    /// 差異區塊數與目前所在的區塊。
    fn position(&self) -> (usize, Option<usize>) {
        match &self.content {
            Content::Failed(_) => (0, None),
            Content::Text(pair) => (pair.diff.blocks.len(), pair.diff.block_at(self.cursor_row)),
            Content::Binary(pair) => (pair.scan.lock().unwrap().blocks.len(), pair.current),
        }
    }

    fn go_to_block(&mut self, index: usize) {
        match &mut self.content {
            Content::Failed(_) => {}
            Content::Text(pair) => {
                let block = &pair.diff.blocks[index];
                self.cursor_row = block.rows.start;
                for side in 0..2 {
                    let buffer = &mut pair.docs[side].buffer;
                    let line = block.lines[side].start.min(buffer.lines.len() - 1);
                    buffer.set_caret(Pos::new(line, 0), false);
                    self.heads[side] = buffer.sel.head;
                }
                // 差異前面留一些上下文。
                self.scroll = (
                    (self.cursor_row as f32 - self.views[0].page / 3.0).max(0.0),
                    0.0,
                );
            }
            Content::Binary(pair) => {
                let row = pair.scan.lock().unwrap().blocks[index].start;
                pair.current = Some(index);
                pair.top = row.saturating_sub(3) as f64;
            }
        }
    }

    /// 前往下一個或上一個差異，到底後從另一端繼續。
    fn step_block(&mut self, forward: bool) {
        let (count, current) = self.position();
        if count == 0 {
            return;
        }
        let next = match (&self.content, current) {
            (_, Some(at)) if forward => at + 1,
            (_, Some(at)) => at.checked_sub(1).unwrap_or(count - 1),
            (Content::Text(pair), None) => {
                let blocks = &pair.diff.blocks;
                let after = blocks.partition_point(|b| b.rows.start < self.cursor_row);
                if forward {
                    after
                } else {
                    after.checked_sub(1).unwrap_or(count - 1)
                }
            }
            (_, None) if forward => 0,
            (_, None) => count - 1,
        };
        self.go_to_block(next % count);
    }

    /// 把目前的差異複製到 `to` 側。
    fn copy_block(&mut self, to: usize) {
        if !self.can_copy(to) {
            return;
        }
        let Content::Text(pair) = &mut self.content else {
            return;
        };
        let Some(index) = pair.diff.block_at(self.cursor_row) else {
            return;
        };
        let lines = pair.diff.blocks[index].lines.clone();
        let source = pair.docs[1 - to].buffer.lines[lines[1 - to].clone()].to_vec();
        self.cursor_row = pair.diff.blocks[index].rows.start;
        let buffer = &mut pair.docs[to].buffer;
        buffer.replace_lines(lines[to].clone(), &source);
        let line = lines[to].start.min(buffer.lines.len() - 1);
        buffer.set_caret(Pos::new(line, 0), false);
        self.heads[to] = buffer.sel.head;
        self.refresh();
    }

    fn can_copy(&self, to: usize) -> bool {
        matches!(&self.content, Content::Text(pair)
            if self.editing && !pair.read_only[to] && pair.diff.block_at(self.cursor_row).is_some())
    }

    /// 復原最近一次編輯，或重做最早被復原的編輯，不論在哪一側。
    fn undo_redo(&mut self, undo: bool) {
        let Content::Text(pair) = &mut self.content else {
            return;
        };
        let times = [0, 1].map(|side: usize| pair.docs[side].buffer.undo_redo_times());
        let side = if undo {
            usize::from(times[1].0 > times[0].0)
        } else {
            match (times[0].1, times[1].1) {
                (Some(left), Some(right)) => usize::from(right < left),
                (left, _) => usize::from(left.is_none()),
            }
        };
        let buffer = &mut pair.docs[side].buffer;
        if if undo { buffer.undo() } else { buffer.redo() } {
            self.active = side;
            self.views[side].focus();
            self.views[side].reveal();
            self.refresh();
        }
    }

    fn search(&mut self, forward: bool) {
        let Content::Text(pair) = &mut self.content else {
            return;
        };
        let buffer = &mut pair.docs[self.active].buffer;
        self.status = match self.find.compile() {
            Ok(None) => return,
            Ok(Some(re)) if select_next(buffer, &re, forward) => Default::default(),
            Ok(Some(_)) => (tr!("Not found.").to_string(), false),
            Err(err) => (err, true),
        };
        self.views[self.active].reveal();
    }

    fn open_find(&mut self) {
        if let Content::Text(pair) = &self.content {
            let selected = pair.docs[self.active].buffer.selected_text();
            if !selected.is_empty() && !selected.contains('\n') {
                self.find.query = selected;
            }
            self.find.open = true;
            self.focus_find = true;
        }
    }

    /// 還沒輸入搜尋文字時先開啟搜尋列。
    fn find_again(&mut self, forward: bool) {
        if self.find.query.is_empty() {
            self.open_find();
        } else {
            self.search(forward);
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        const CMD: Modifiers = Modifiers::COMMAND;
        let hit = |modifiers, key| ctx.input_mut(|i| i.consume_key(modifiers, key));
        if hit(CMD, Key::S) {
            self.save(ctx, None, After::Nothing);
        }
        if hit(CMD, Key::W) {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        if hit(CMD, Key::F) {
            self.open_find();
        }
        // `consume_key` 忽略多按的 Shift，所以先比對有 Shift 的組合。
        if hit(Modifiers::SHIFT, Key::F3) {
            self.find_again(false);
        } else if hit(Modifiers::NONE, Key::F3) {
            self.find_again(true);
        }
        if hit(Modifiers::NONE, Key::F7) {
            self.step_block(false);
        }
        if hit(Modifiers::NONE, Key::F8) {
            self.step_block(true);
        }
        if hit(Modifiers::NONE, Key::F5) {
            self.reload();
        }
        // 路徑欄與搜尋欄有自己的復原。
        let in_view = ctx.memory(|m| m.focused()).is_none() || self.view_focused(ctx);
        if in_view {
            if hit(CMD | Modifiers::SHIFT, Key::Z) || hit(CMD, Key::Y) {
                self.undo_redo(false);
            } else if hit(CMD, Key::Z) {
                self.undo_redo(true);
            }
        }
        if hit(Modifiers::NONE, Key::Escape) {
            if self.find.open {
                self.find.open = false;
                self.views[self.active].focus();
            } else {
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
    }

    fn view_focused(&self, ctx: &egui::Context) -> bool {
        self.views.iter().any(|view| view.has_focus(ctx))
    }

    fn path_row(&mut self, ui: &mut egui::Ui) {
        let mut submit = false;
        ui.columns(2, |columns| {
            for (side, ui) in columns.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    let button = 44.0;
                    let width = (ui.available_width() - button).max(80.0);
                    let hint = [tr!("Left file"), tr!("Right file")][side];
                    let edit = egui::TextEdit::singleline(&mut self.fields[side])
                        .desired_width(width)
                        .hint_text(hint);
                    let field = skin::field(ui, edit);
                    submit |= field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    let label = if side == 0 {
                        tr!("Choose left file")
                    } else {
                        tr!("Choose right file")
                    };
                    let browse = skin::button(ui, ">>").on_hover_text(label);
                    if browse.clicked() {
                        self.browse = Some(side);
                    }
                });
            }
        });
        if submit {
            self.reload();
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        let (count, _) = self.position();
        let modified = self.is_modified();
        let (is_text, can_undo) = match &self.content {
            Content::Text(pair) => (true, pair.docs.iter().any(|d| d.buffer.can_undo())),
            _ => (false, false),
        };
        ui.horizontal_wrapped(|ui| {
            if skin::button(ui, tr!("Compare"))
                .on_hover_text("F5")
                .clicked()
            {
                self.reload();
            }
            if skin::enabled_button(ui, count > 0, tr!("Next difference"), Tone::Silver)
                .on_hover_text("F8")
                .clicked()
            {
                self.step_block(true);
            }
            if skin::enabled_button(ui, count > 0, tr!("Previous difference"), Tone::Silver)
                .on_hover_text("F7")
                .clicked()
            {
                self.step_block(false);
            }
            self.font_menu(ui);
            if skin::enabled_button(ui, is_text, tr!("Find"), Tone::Silver).clicked() {
                self.open_find();
            }
            if skin::enabled_button(ui, is_text, tr!("Find next"), Tone::Silver)
                .on_hover_text("F3")
                .clicked()
            {
                self.find_again(true);
            }
            let mut binary = self.binary;
            if skin::checkbox(ui, &mut binary, tr!("Binary")).changed() {
                // 切換會重新載入，先處理未存檔的修改。
                if self.is_modified() {
                    self.status = (tr!("Save or undo your changes first.").to_string(), true);
                } else {
                    self.binary = binary;
                    self.auto_binary = false;
                    self.load();
                }
            }
            let before = self.prefs.text;
            let options = &mut self.prefs.text;
            ui.add_enabled_ui(is_text, |ui| {
                skin::checkbox(ui, &mut options.match_case, tr!("Match case"));
                skin::checkbox(
                    ui,
                    &mut options.ignore_spaces,
                    tr!("Ignore repeated spaces"),
                );
                skin::checkbox(
                    ui,
                    &mut options.ignore_frequent,
                    tr!("Ignore frequently occurring lines"),
                )
                .on_hover_text(tr!(
                    "Blank lines, lone brackets and other repeated lines are not used to line up the two files."
                ));
            });
            if before != self.prefs.text {
                let options = self.prefs.text;
                if let Content::Text(pair) = &mut self.content {
                    pair.update(options);
                    self.cursor_row = self.cursor_row.min(pair.diff.equal.len() - 1);
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            let tone = if self.editing {
                Tone::Blue
            } else {
                Tone::Silver
            };
            if skin::enabled_button(ui, is_text, tr!("Edit mode"), tone).clicked() {
                self.editing = !self.editing;
                self.views[self.active].focus();
            }
            let can = self.can_copy(1);
            if skin::enabled_button(ui, can, tr!("Copy to right ->"), Tone::Silver).clicked() {
                self.copy_block(1);
            }
            let can = self.can_copy(0);
            if skin::enabled_button(ui, can, tr!("Copy to left <-"), Tone::Silver).clicked() {
                self.copy_block(0);
            }
            if skin::enabled_button(ui, can_undo, tr!("Undo"), Tone::Silver).clicked() {
                self.undo_redo(true);
            }
            if skin::enabled_button(ui, modified, tr!("Save"), Tone::Blue).clicked() {
                self.save(ui.ctx(), None, After::Nothing);
            }
            let layout = if self.prefs.stacked {
                tr!("Side by side")
            } else {
                tr!("One above the other")
            };
            if skin::button(ui, layout).clicked() {
                self.prefs.stacked = !self.prefs.stacked;
            }
            self.encoding_menu(ui, modified);
        });
        if self.find.open && is_text {
            self.find_bar(ui);
        }
    }

    fn font_menu(&mut self, ui: &mut egui::Ui) {
        ui.menu_button(tr!("Font"), |ui| {
            ui.menu_button(tr!("Size: {}", self.prefs.font_size), |ui| {
                for size in FONT_SIZES {
                    let picked = self.prefs.font_size == size;
                    if ui.selectable_label(picked, size.to_string()).clicked() {
                        self.prefs.font_size = size;
                        ui.close();
                    }
                }
            });
            ui.menu_button(tr!("Font family"), |ui| {
                let fonts = self.fonts.get_or_insert_with(fonts::installed_fonts);
                let mut picked = None;
                egui::ScrollArea::vertical()
                    .max_height(360.0)
                    .show(ui, |ui| {
                        let family = &self.prefs.font_family;
                        if ui
                            .selectable_label(family.is_empty(), tr!("Built-in monospace"))
                            .clicked()
                        {
                            picked = Some(String::new());
                        }
                        for name in fonts::family_names(fonts) {
                            if ui.selectable_label(*family == name, &name).clicked() {
                                picked = Some(name);
                            }
                        }
                    });
                if let Some(family) = picked {
                    self.prefs.font_family = family;
                    self.font_changed = true;
                    ui.close();
                }
            });
        });
    }

    fn apply_font(&mut self, ctx: &egui::Context) {
        let family = self.prefs.font_family.clone();
        let mut data = None;
        if !family.is_empty() {
            let fonts = self.fonts.get_or_insert_with(fonts::installed_fonts);
            data = fonts::find_font_file(fonts, &family)
                .and_then(|entry| fonts::read_font_file(&entry.path).ok());
            if data.is_none() {
                self.status = (tr!("Font not found: {}", family), true);
            }
        }
        crate::app::set_monospace_font(ctx, data);
    }

    fn encoding_menu(&mut self, ui: &mut egui::Ui, modified: bool) {
        let Content::Text(pair) = &self.content else {
            return;
        };
        let names = [0, 1].map(|side: usize| {
            let format = pair.docs[side].format;
            let bom = if format.bom { " BOM" } else { "" };
            format!("{}{bom}", format.encoding.name())
        });
        let mut picked = None;
        // 重新載入會丟掉修改，所以要先存檔或復原。
        ui.add_enabled_ui(!modified, |ui| {
            ui.menu_button(format!("{} <-> {}", names[0], names[1]), |ui| {
                for (side, label) in [tr!("Left"), tr!("Right")].into_iter().enumerate() {
                    ui.menu_button(label, |ui| {
                        let current = self.encodings[side];
                        if ui
                            .selectable_label(current.is_none(), tr!("Detect automatically"))
                            .clicked()
                        {
                            picked = Some((side, None));
                        }
                        for encoding in TEXT_ENCODINGS {
                            let label = encoding.name();
                            if ui
                                .selectable_label(current == Some(encoding), label)
                                .clicked()
                            {
                                picked = Some((side, Some(encoding)));
                            }
                        }
                        if picked.is_some() {
                            ui.close();
                        }
                    });
                }
            });
        });
        if let Some((side, encoding)) = picked {
            self.encodings[side] = encoding;
            // 路徑欄可能已改成別的檔案；切換編碼只針對目前載入的檔案。
            self.fields = [0, 1].map(|side: usize| self.paths[side].display().to_string());
            self.load();
        }
    }

    fn find_bar(&mut self, ui: &mut egui::Ui) {
        let mut step = None;
        ui.horizontal_wrapped(|ui| {
            let query = skin::field(
                ui,
                egui::TextEdit::singleline(&mut self.find.query)
                    .desired_width(260.0)
                    .hint_text(tr!("Search")),
            );
            if std::mem::take(&mut self.focus_find) {
                query.request_focus();
            }
            // 按 Enter 會讓單行欄位失去焦點；繼續留在欄位才能連續找下一個。
            if query.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                step = Some(true);
                self.focus_find = true;
            }
            skin::checkbox(ui, &mut self.find.match_case, tr!("Case sensitive"));
            skin::checkbox(ui, &mut self.find.regex, tr!("Regex"));
            if skin::button(ui, tr!("Find previous")).clicked() {
                step = Some(false);
            }
        });
        if let Some(forward) = step {
            self.search(forward);
        }
    }

    fn summary(&self) -> String {
        let (count, current) = self.position();
        let mut text = match &self.content {
            Content::Failed(_) => return String::new(),
            Content::Binary(pair) => {
                let scan = pair.scan.lock().unwrap();
                if let Some(err) = &scan.error {
                    return tr!("Compare failed: {}", err);
                }
                if !scan.done {
                    let total = pair.sizes[0].min(pair.sizes[1]).max(1);
                    tr!(
                        "Comparing {}%: {} difference(s) so far",
                        scan.scanned * 100 / total,
                        count
                    )
                } else if count == 0 {
                    return tr!("Files are identical.").to_string();
                } else if scan.truncated {
                    tr!("More than {} differences found", count)
                } else {
                    tr!("{} difference(s) found", count)
                }
            }
            Content::Text(pair) if count == 0 => {
                let [left, right] = &pair.docs;
                return if self.is_modified() {
                    tr!("No differences.")
                } else if pair.same_bytes {
                    tr!("Files are identical.")
                } else if left.buffer.lines == right.buffer.lines {
                    tr!("Text content is the same; files differ only in encoding or line endings.")
                } else {
                    tr!("No differences with the current options.")
                }
                .to_string();
            }
            Content::Text(_) => tr!("{} difference(s) found", count),
        };
        if let Some(current) = current {
            text = format!("{text} ({}/{count})", current + 1);
        }
        text
    }

    fn bottom(&mut self, ui: &mut egui::Ui) {
        if let Content::Text(pair) = &self.content {
            self.detail(ui, pair);
            ui.separator();
        }
        ui.horizontal(|ui| {
            ui.label(self.summary());
            if let Content::Text(pair) = &self.content {
                for (side, name) in [tr!("Left"), tr!("Right")].into_iter().enumerate() {
                    if pair.read_only[side] {
                        ui.separator();
                        ui.label(tr!("{}: read-only", name));
                    }
                }
            }
            let (text, is_error) = &self.status;
            if !text.is_empty() {
                ui.separator();
                let color = if *is_error {
                    ui.visuals().error_fg_color
                } else {
                    ui.visuals().text_color()
                };
                ui.add(egui::Label::new(RichText::new(text).color(color)).truncate())
                    .on_hover_text(text);
            }
        });
    }

    /// 上下並列目前這一列的左右內容，方便看出細微差異。
    fn detail(&self, ui: &mut egui::Ui, pair: &TextPair) {
        /// 只排版前面這麼多位元組，避免超長行拖慢每一幀。
        const MAX_BYTES: usize = 4000;
        let font = self.font();
        let color = ui.visuals().text_color();
        let row = self.cursor_row;
        let marks = pair.marks(row, self.prefs.text);
        let digit = ui.fonts_mut(|f| f.glyph_width(&font, '0'));
        let height = ui.fonts_mut(|f| f.row_height(&font)).ceil();
        for side in 0..2 {
            let (rect, _) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
            let (Some(line), Some(Some(number))) =
                (pair.line(side, row), pair.diff.lines[side].get(row))
            else {
                continue;
            };
            let equal = pair.diff.equal[row];
            let painter = ui.painter_at(rect);
            painter.text(
                rect.min,
                Align2::LEFT_TOP,
                format!("{}:", number + 1),
                font.clone(),
                if equal {
                    ui.visuals().weak_text_color()
                } else {
                    selected_red()
                },
            );
            let marked = |_| {
                if equal {
                    Vec::new()
                } else {
                    marks[side].clone()
                }
            };
            let spans = rows(&pair.diff, side, row, &marked).spans(row, line.len(), color);
            let end = line.floor_char_boundary(MAX_BYTES);
            let job = job(&line[..end], &spans, &font);
            let galley = ui.fonts_mut(|f| f.layout_job(job));
            painter.galley(rect.min + Vec2::new(digit * 8.0, 0.0), galley, color);
        }
    }

    fn font(&self) -> FontId {
        FontId::monospace(f32::from(self.prefs.font_size))
    }

    /// 兩側的繪製範圍與共用的水平捲軸。
    fn split(&self, area: Rect) -> ([Rect; 2], Rect) {
        const GAP: f32 = 4.0;
        let (panes, bar) = area.split_top_bottom_at_y(area.bottom() - BAR);
        let halves = if self.prefs.stacked {
            let (a, b) = panes.split_top_bottom_at_fraction(0.5);
            [
                a.with_max_y(a.bottom() - GAP / 2.0),
                b.with_min_y(b.top() + GAP / 2.0),
            ]
        } else {
            let (a, b) = panes.split_left_right_at_fraction(0.5);
            [
                a.with_max_x(a.right() - GAP / 2.0),
                b.with_min_x(b.left() + GAP / 2.0),
            ]
        };
        (halves, bar)
    }

    fn text_ui(&mut self, ui: &mut egui::Ui, mut pair: Box<TextPair>) -> Box<TextPair> {
        let enabled = self.prompt.is_none();
        let font = self.font();
        let digit = ui.fonts_mut(|f| f.glyph_width(&font, '0'));
        let (panes, bar) = self.split(ui.available_rect_before_wrap());
        for side in 0..2 {
            if self.views[side].has_focus(ui) {
                self.active = side;
            }
        }
        for side in 0..2 {
            let buffer = &mut pair.docs[side].buffer;
            if self.heads[side] != buffer.sel.head {
                self.heads[side] = buffer.sel.head;
                if side == self.active {
                    self.cursor_row = pair.diff.row_of[side][buffer.sel.head.line];
                }
            }
        }
        // 先算好看得到的行內差異，繪製時緩衝區要供修改。
        for row in self.visible_rows(&pair.diff) {
            pair.marks(row, self.prefs.text);
        }
        let TextPair {
            docs, diff, marks, ..
        } = &mut *pair;
        let cache = marks.borrow();
        for side in 0..2 {
            let buffer = &mut docs[side].buffer;
            let marks = |row: usize| {
                cache
                    .get(&row)
                    .map_or_else(Vec::new, |m: &Marks| m[side].clone())
            };
            let look = Look {
                highlight: None,
                rows: Some(rows(diff, side, self.cursor_row, &marks)),
                font: font.clone(),
                color: ui.visuals().text_color(),
                enabled,
                label: if side == 0 {
                    tr!("Left text")
                } else {
                    tr!("Right text")
                },
            };
            let view = &mut self.views[side];
            (view.top, view.left) = self.scroll;
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(panes[side]));
            view.show(&mut child, buffer, look);
            let now = (view.top, view.left);
            if now != self.scroll {
                self.scroll = now;
                // 先畫的一側要再畫一次才會跟上。
                ui.ctx().request_repaint();
            }
            if let Some(row) = view.clicked {
                self.cursor_row = row;
                self.heads[side] = buffer.sel.head;
            }
        }
        drop(cache);
        let width = panes[0].width() - digit * 8.0;
        let mut left = f64::from(self.scroll.1);
        let total = pair.columns as f64 * f64::from(digit) + f64::from(digit) * 4.0;
        scroll_bar(ui, bar, "compare_h", false, &mut left, total, width.into());
        self.scroll.1 = left as f32;
        pair
    }

    /// 這一幀可能畫到的不同列；包含捲動一頁的範圍。
    fn visible_rows(&self, diff: &TextDiff) -> Vec<usize> {
        let page = self.views[0].page as usize + 2;
        let first = (self.scroll.0 as usize).saturating_sub(page);
        let last = (self.scroll.0 as usize + page * 2).min(diff.equal.len());
        (first.min(last)..last)
            .filter(|row| !diff.equal[*row])
            .collect()
    }

    fn binary_ui(&mut self, ui: &mut egui::Ui, pair: &mut BinaryPair) {
        let font = self.font();
        let (row_height, digit) =
            ui.fonts_mut(|f| (f.row_height(&font).ceil(), f.glyph_width(&font, '0')));
        let color = ui.visuals().text_color();
        let (panes, bar) = self.split(ui.available_rect_before_wrap());
        let page = (panes[0].height() / row_height).floor().max(1.0);
        let rows = pair.rows();

        let hovered = ui.rect_contains_pointer(ui.available_rect_before_wrap());
        if hovered && self.prompt.is_none() {
            let delta = ui.input(|i| i.smooth_scroll_delta());
            pair.top -= f64::from(delta.y / row_height);
            self.scroll.1 -= delta.x;
        }
        if ui.memory(|m| m.focused()).is_none() {
            ui.input(|i| {
                let page = f64::from(page);
                for (key, step) in [
                    (Key::ArrowUp, -1.0),
                    (Key::ArrowDown, 1.0),
                    (Key::PageUp, 1.0 - page),
                    (Key::PageDown, page - 1.0),
                    (Key::Home, f64::NEG_INFINITY),
                    (Key::End, f64::INFINITY),
                ] {
                    if i.key_pressed(key) {
                        pair.top += step;
                    }
                }
            });
        }
        pair.top = pair
            .top
            .clamp(0.0, (rows as f64 - f64::from(page)).max(0.0));
        let first = pair.top as u64;
        let shown = first..(first + page as u64 + 2).min(rows);
        let data = [0, 1].map(|side| pair.read(side, &shown));
        let current = {
            let scan = pair.scan.lock().unwrap();
            if !scan.done {
                ui.ctx().request_repaint_after(Duration::from_millis(100));
            }
            pair.current
                .map_or(0..0, |index| scan.blocks[index].clone())
        };
        for side in 0..2 {
            let mut area = panes[side];
            area.max.x -= BAR;
            let painter = ui.painter_at(area);
            painter.rect_filled(area, 0.0, ui.visuals().extreme_bg_color);
            for row in shown.clone() {
                let at = ((row - first) * HEX_ROW) as usize;
                let slice = |side: usize| {
                    let bytes = &data[side];
                    &bytes[at.min(bytes.len())..(at + HEX_ROW as usize).min(bytes.len())]
                };
                let (own, other) = (slice(side), slice(1 - side));
                let y = area.top() + (row as f64 - pair.top) as f32 * row_height;
                if own != other {
                    let tint = if current.contains(&row) { 0.2 } else { 0.09 };
                    let size = Vec2::new(area.width(), row_height);
                    painter.rect_filled(
                        Rect::from_min_size(Pos2::new(area.left(), y), size),
                        0.0,
                        color.gamma_multiply(tint),
                    );
                }
                if own.is_empty() {
                    continue;
                }
                let (text, spans) = hex_line(row * HEX_ROW, own, other, color);
                let galley = ui.fonts_mut(|f| f.layout_job(job(&text, &spans, &font)));
                painter.galley(
                    Pos2::new(area.left() + 6.0 - self.scroll.1, y),
                    galley,
                    color,
                );
            }
            let track = panes[side].with_min_x(area.right());
            let id = ["compare_v_left", "compare_v_right"][side];
            scroll_bar(ui, track, id, true, &mut pair.top, rows as f64, page.into());
        }
        let mut left = f64::from(self.scroll.1);
        let total = (HEX_COLUMNS as f32 * digit + 12.0).into();
        let width = (panes[0].width() - BAR).into();
        scroll_bar(ui, bar, "compare_h", false, &mut left, total, width);
        self.scroll.1 = left as f32;
    }

    fn prompt_ui(&mut self, ctx: &egui::Context) {
        let Some(prompt) = self.prompt else { return };
        let mut answer = None;
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            answer = Some(0);
        }
        let (title, text, yes, no) = match prompt {
            Prompt::Unsaved(_) => {
                let names: Vec<String> = match &self.content {
                    Content::Text(pair) => (0..2)
                        .filter(|side| pair.docs[*side].is_modified())
                        .map(|side| self.paths[side].display().to_string())
                        .collect(),
                    _ => Vec::new(),
                };
                (
                    tr!("Save changes?"),
                    tr!("\"{}\" has unsaved changes.", names.join("\"\n\"")),
                    tr!("Save"),
                    Some(tr!("Don't save")),
                )
            }
            Prompt::Overwrite(side, _) => (
                tr!("File changed on disk"),
                tr!(
                    "Another program changed \"{}\" after it was opened. Overwriting discards those changes.",
                    self.paths[side].display()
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
            .default_width(420.0)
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
            (1, Prompt::Unsaved(after)) => self.save(ctx, None, after),
            (1, Prompt::Overwrite(side, after)) => self.save(ctx, Some(side), after),
            (2, Prompt::Unsaved(after)) => self.proceed(ctx, after),
            _ => self.views[self.active].focus(),
        }
    }

    fn pick_file(&mut self, side: usize, frame: &eframe::Frame) {
        let mut dialog = rfd::FileDialog::new().set_parent(frame);
        if let Some(dir) = self.paths[side].parent().filter(|dir| dir.is_dir()) {
            dialog = dialog.set_directory(dir);
        }
        if let Some(path) = dialog.pick_file() {
            self.fields[side] = path.display().to_string();
            self.reload();
        }
    }

    fn update_title(&mut self, ctx: &egui::Context) {
        let modified = self.is_modified();
        #[cfg(target_os = "macos")]
        super::quit_macos::set_modified(modified);
        let mark = if modified { "*" } else { "" };
        let name = |side: usize| {
            let path = &self.paths[side];
            path.file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy()
                .into_owned()
        };
        let title = format!("{} <-> {}{mark} - RSCommander", name(0), name(1));
        if title != self.title {
            ctx.send_viewport_cmd(ViewportCommand::Title(title.clone()));
            self.title = title;
        }
    }
}

impl eframe::App for CompareApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if ctx.input(|i| i.viewport().close_requested()) && !self.allow_close && self.is_modified()
        {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            // 視窗縮到最小時也要看得到提示。
            ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(ViewportCommand::Focus);
            self.prompt.get_or_insert(Prompt::Unsaved(After::Close));
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        crate::app::apply_editor_look(&ctx, &self.config, false);
        if std::mem::take(&mut self.font_changed) {
            self.apply_font(&ctx);
        }
        let prefs = self.prefs.clone();
        let enabled = self.prompt.is_none();
        if enabled {
            self.shortcuts(&ctx);
            let editing = self.editing;
            if let Content::Text(pair) = &mut self.content {
                for side in 0..2 {
                    let editable = editing && !pair.read_only[side];
                    self.views[side].keys(ui, &mut pair.docs[side].buffer, editable);
                }
            }
        }
        egui::Panel::top("compare_toolbar").show(ui, |ui| {
            ui.add_enabled_ui(enabled, |ui| {
                self.path_row(ui);
                self.toolbar(ui);
            });
        });
        self.refresh();
        egui::Panel::bottom("compare_status").show(ui, |ui| self.bottom(ui));
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                let content = std::mem::replace(&mut self.content, Content::Failed(String::new()));
                self.content = match content {
                    Content::Failed(err) => {
                        ui.centered_and_justified(|ui| ui.label(err.as_str()));
                        Content::Failed(err)
                    }
                    Content::Text(pair) => Content::Text(self.text_ui(ui, pair)),
                    Content::Binary(mut pair) => {
                        self.binary_ui(ui, &mut pair);
                        Content::Binary(pair)
                    }
                };
            });
        self.prompt_ui(&ctx);
        if prefs != self.prefs {
            let text = self.prefs.serialize();
            // 記不住選項不影響比對，所以不另外提示。
            let _ = self.prefs_paths.iter().any(|path| {
                path.parent()
                    .is_some_and(|dir| fs::create_dir_all(dir).is_ok())
                    && fs::write(path, &text).is_ok()
            });
            ctx.request_repaint();
        }
        self.update_title(&ctx);
        if let Some(side) = self.browse.take() {
            self.pick_file(side, frame);
        }
    }
}

fn rows<'a>(
    diff: &'a TextDiff,
    side: usize,
    cursor_row: usize,
    marks: &'a dyn Fn(usize) -> Vec<Range<usize>>,
) -> Rows<'a> {
    Rows {
        lines: &diff.lines[side],
        row_of: &diff.row_of[side],
        equal: &diff.equal,
        current: diff
            .block_at(cursor_row)
            .map_or(0..0, |index| diff.blocks[index].rows.clone()),
        marks,
        mark_color: selected_red(),
    }
}

fn same_bytes(paths: &[PathBuf; 2]) -> bool {
    let read = |side: usize| fs::read(&paths[side]).ok();
    let size = |side: usize| fs::metadata(&paths[side]).ok().map(|meta| meta.len());
    size(0) == size(1) && read(0).is_some_and(|left| Some(left) == read(1))
}

fn job(text: &str, spans: &[Span], font: &FontId) -> LayoutJob {
    let mut job = LayoutJob::default();
    for span in spans {
        let [r, g, b] = span.rgb;
        let range = span.range.start.min(text.len())..span.range.end.min(text.len());
        let format = TextFormat::simple(font.clone(), Color32::from_rgb(r, g, b));
        job.append(&text[range], 0.0, format);
    }
    job
}

/// 一列十六進位內容，以及依是否與另一側相同分段的顏色。
fn hex_line(offset: u64, own: &[u8], other: &[u8], color: Color32) -> (String, Vec<Span>) {
    let (mut text, mut spans) = (String::new(), Vec::new());
    let mut push = |part: &str, color: Color32| {
        let start = text.len();
        text.push_str(part);
        spans.push(Span {
            range: start..text.len(),
            rgb: [color.r(), color.g(), color.b()],
            italic: false,
        });
    };
    let color_at = |index: usize| {
        if own.get(index) == other.get(index) {
            color
        } else {
            selected_red()
        }
    };
    push(&format!("{offset:010X}  "), color);
    for index in 0..HEX_ROW as usize {
        match own.get(index) {
            Some(byte) => push(&format!("{byte:02X} "), color_at(index)),
            None => push("   ", color),
        }
    }
    push(" ", color);
    for (index, byte) in own.iter().enumerate() {
        let c = if byte.is_ascii_graphic() || *byte == b' ' {
            char::from(*byte)
        } else {
            '.'
        };
        push(c.encode_utf8(&mut [0; 4]), color_at(index));
    }
    (text, spans)
}

/// 捲軸；`value` 會限制在有效範圍內。
fn scroll_bar(
    ui: &egui::Ui,
    track: Rect,
    id: &str,
    vertical: bool,
    value: &mut f64,
    total: f64,
    page: f64,
) {
    let max = (total - page).max(0.0);
    *value = value.clamp(0.0, max);
    if max <= 0.0 {
        return;
    }
    let (start, length) = if vertical {
        (track.top(), track.height())
    } else {
        (track.left(), track.width())
    };
    let handle = (length * (page / total) as f32).max(24.0).min(length);
    let travel = (length - handle).max(1.0);
    let response = ui.interact(track, Id::unique(id), Sense::click_and_drag());
    if let Some(pointer) = response.interact_pointer_pos() {
        let at = if vertical { pointer.y } else { pointer.x };
        *value = f64::from(((at - start - handle / 2.0) / travel).clamp(0.0, 1.0)) * max;
    }
    let at = start + (*value / max) as f32 * travel;
    let rect = if vertical {
        Rect::from_min_size(
            Pos2::new(track.left() + 2.0, at),
            Vec2::new(track.width() - 4.0, handle),
        )
    } else {
        Rect::from_min_size(
            Pos2::new(at, track.top() + 2.0),
            Vec2::new(handle, track.height() - 4.0),
        )
    };
    let color = ui.style().interact(&response).fg_stroke.color;
    ui.painter()
        .rect_filled(rect, 4.0, color.gamma_multiply(0.5));
}

#[cfg(test)]
#[path = "compare_tests.rs"]
mod tests;
