//! 文件預覽（PDF、試算表、Word、PowerPoint），供 Quick View 與 Lister 共用。
//!
//! 讀檔、解析與 PDF 繪製都在背景執行緒進行；UI 端每幀呼叫 [`DocView::poll`] 收取結果，
//! 等待期間以 `request_repaint_after` 輪詢，因此不論畫在哪個視窗都會更新。

mod office;
mod pdf;
mod rich;
mod sheet;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use eframe::egui;

use crate::core::archive::read_archive_entry;
use crate::core::format::format_size;
use crate::skin;
use crate::viewer::{MAX_HEX_BYTES, decode_text_bytes, is_binary_bytes, load_file_prefix};

/// 文件預覽可讀取的最大檔案大小（位元組）。
const MAX_DOC_BYTES: usize = 128 * 1024 * 1024;

/// 開始讀檔前的等待時間；游標快速移動時，已離開的檔案不必載入。
const LOAD_DELAY: Duration = Duration::from_millis(80);

/// 等待背景結果時的重繪間隔。
const POLL_INTERVAL: Duration = Duration::from_millis(40);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Format {
    Pdf,
    Sheet,
    Docx,
    Pptx,
}

fn format_from_name(name: &str) -> Option<Format> {
    let ext = Path::new(name)
        .extension()?
        .to_string_lossy()
        .to_lowercase();
    Some(match ext.as_str() {
        "pdf" => Format::Pdf,
        "xlsx" | "xlsm" | "xltx" | "xltm" | "xlsb" | "xls" | "ods" => Format::Sheet,
        "docx" | "docm" | "dotx" | "dotm" => Format::Docx,
        "pptx" | "pptm" | "ppsx" | "ppsm" | "potx" => Format::Pptx,
        _ => return None,
    })
}

/// 判斷副檔名是否為內建支援的文件預覽格式。
pub(crate) fn is_document_extension(name: &str) -> bool {
    format_from_name(name).is_some()
}

/// 本次執行期間成功開啟過文件的密碼；只存於記憶體，重新載入時不必再問。
static KNOWN_PASSWORDS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Excel 以此固定密碼加密「僅保護結構」的活頁簿，開啟時不會詢問使用者。
const EXCEL_DEFAULT_PASSWORD: &str = "VelvetSweatshop";

/// 開啟文件失敗的原因。
enum OpenError {
    /// 需要密碼，或密碼不正確。
    Password,
    Failed(String),
}

impl OpenError {
    fn unreadable() -> Self {
        Self::Failed(tr!("Cannot read this document.").to_string())
    }
}

impl From<String> for OpenError {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}

/// 背景執行緒解析完成的文件。
enum Content {
    Pdf {
        pages: Vec<egui::Vec2>,
        requests: Sender<pdf::Request>,
    },
    Sheet(sheet::Workbook),
    Rich(rich::Document),
}

/// 背景執行緒送回 UI 的訊息。
enum Message {
    Opened {
        /// 檔案開頭，供 Hex 檢視使用。
        head: Vec<u8>,
        size: u64,
        content: Result<Content, String>,
    },
    /// 檔案已加密，等待使用者輸入密碼。
    PasswordNeeded {
        head: Vec<u8>,
        size: u64,
        /// 使用者剛輸入的密碼不正確。
        wrong: bool,
    },
    PdfPage {
        index: usize,
        image: Option<egui::ColorImage>,
    },
    PdfText(String),
}

enum State {
    Loading,
    Password { input: String, wrong: bool },
    Failed(String),
    Pdf(pdf::PdfView),
    Sheet(sheet::SheetView),
    Rich(rich::RichView),
}

/// 一份正在載入或已載入的文件。
pub(crate) struct DocView {
    messages: Receiver<Message>,
    passwords: Sender<String>,
    state: State,
    head: Vec<u8>,
    size: u64,
    /// 隨檢視器一起釋放；背景執行緒藉此得知可以停止。
    _alive: Arc<()>,
}

impl DocView {
    pub(crate) fn open_file(path: PathBuf, name: &str) -> Self {
        Self::open(name, move || {
            let loaded = load_file_prefix(&path, MAX_DOC_BYTES)?;
            check_size(loaded.file_size, loaded.bytes.len())?;
            Ok(loaded.bytes)
        })
    }

    pub(crate) fn open_archive_entry(archive: PathBuf, inner: String, name: &str) -> Self {
        Self::open(name, move || {
            let data = read_archive_entry(&archive, &inner, Some(MAX_DOC_BYTES as u64))
                .map_err(|err| tr!("Cannot read archive entry: {}", err))?;
            check_size(data.size, data.bytes.len())?;
            Ok(data.bytes)
        })
    }

    pub(crate) fn open_bytes(bytes: Vec<u8>, name: &str) -> Self {
        Self::open(name, move || Ok(bytes))
    }

    fn open(name: &str, load: impl FnOnce() -> Result<Vec<u8>, String> + Send + 'static) -> Self {
        let (tx, messages) = channel();
        let (passwords, password_inbox) = channel();
        let alive = Arc::new(());
        let guard = Arc::downgrade(&alive);
        let format = format_from_name(name);
        let spawned = std::thread::Builder::new()
            .name("document-preview".to_string())
            // 解析器會遞迴處理巢狀結構；預設 2 MiB 的堆疊對惡意檔案太小。
            .stack_size(32 * 1024 * 1024)
            .spawn(move || run_worker(format, load, &password_inbox, &tx, &guard));
        Self {
            messages,
            passwords,
            state: match spawned {
                Ok(_) => State::Loading,
                Err(err) => State::Failed(err.to_string()),
            },
            head: Vec::new(),
            size: 0,
            _alive: alive,
        }
    }

    /// 收取背景結果；回傳是否已讀入檔案（成功、失敗或等待密碼）。
    pub(crate) fn poll(&mut self) -> bool {
        loop {
            match self.messages.try_recv() {
                Ok(Message::Opened {
                    head,
                    size,
                    content,
                }) => {
                    self.head = head;
                    self.size = size;
                    self.state = match content {
                        Ok(Content::Pdf { pages, requests }) => {
                            State::Pdf(pdf::PdfView::new(pages, requests))
                        }
                        Ok(Content::Sheet(book)) => State::Sheet(sheet::SheetView::new(book)),
                        Ok(Content::Rich(doc)) => State::Rich(rich::RichView::new(doc)),
                        Err(err) => State::Failed(err),
                    };
                }
                Ok(Message::PasswordNeeded { head, size, wrong }) => {
                    self.head = head;
                    self.size = size;
                    self.state = State::Password {
                        input: String::new(),
                        wrong,
                    };
                }
                Ok(Message::PdfPage { index, image }) => {
                    if let State::Pdf(view) = &mut self.state {
                        view.page_ready(index, image);
                    }
                }
                Ok(Message::PdfText(text)) => {
                    if let State::Pdf(view) = &mut self.state {
                        view.text_ready(text);
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    if matches!(self.state, State::Loading) {
                        self.state = State::Failed(tr!("Cannot read this document.").to_string());
                    }
                    break;
                }
            }
        }
        !matches!(self.state, State::Loading)
    }

    pub(crate) fn size(&self) -> u64 {
        self.size
    }

    /// 取走檔案開頭的位元組（最多 [`MAX_HEX_BYTES`]），供 Hex 檢視使用。
    pub(crate) fn take_head(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.head)
    }

    pub(crate) fn needs_password(&self) -> bool {
        matches!(self.state, State::Password { .. })
    }

    /// 文件的純文字內容；尚未準備好時回傳 `None`。讀取失敗的文件回傳空字串。
    pub(crate) fn text(&mut self) -> Option<String> {
        match &mut self.state {
            State::Loading | State::Password { .. } => None,
            State::Failed(_) => Some(String::new()),
            State::Pdf(view) => view.text(),
            State::Sheet(view) => Some(view.text()),
            State::Rich(view) => Some(view.text()),
        }
    }

    /// 狀態列摘要，例如頁數或工作表數量。
    pub(crate) fn summary(&self) -> String {
        match &self.state {
            State::Loading | State::Password { .. } | State::Failed(_) => String::new(),
            State::Pdf(view) => tr!("{} page(s)", view.page_count()),
            State::Sheet(view) => tr!("{} sheet(s)", view.sheet_count()),
            State::Rich(view) => match view.slide_count() {
                0 => tr!("Document").to_string(),
                n => tr!("{} slide(s)", n),
            },
        }
    }

    pub(crate) fn ui(&mut self, ui: &mut egui::Ui, max_height: f32) {
        self.poll();
        match &mut self.state {
            State::Loading => loading_ui(ui),
            State::Password { input, wrong } => {
                if password_ui(ui, input, *wrong) {
                    let _ = self.passwords.send(std::mem::take(input));
                    self.state = State::Loading;
                    loading_ui(ui);
                }
            }
            State::Failed(message) => {
                ui.label(message.as_str());
            }
            State::Pdf(view) => view.ui(ui, max_height),
            State::Sheet(view) => view.ui(ui, max_height),
            State::Rich(view) => view.ui(ui, max_height),
        }
    }
}

pub(crate) fn loading_ui(ui: &mut egui::Ui) {
    ui.label(tr!("Loading preview..."));
    ui.ctx().request_repaint_after(POLL_INTERVAL);
}

/// 密碼輸入列；回傳是否送出。不主動取得焦點，以免中斷用方向鍵瀏覽檔案。
fn password_ui(ui: &mut egui::Ui, input: &mut String, wrong: bool) -> bool {
    ui.label(tr!("This document is password protected."));
    if wrong {
        ui.colored_label(
            egui::Color32::from_rgb(0xd0, 0x38, 0x38),
            tr!("Wrong password."),
        );
    }
    ui.horizontal(|ui| {
        let label = ui.label(tr!("Password:"));
        let field = skin::field(
            ui,
            egui::TextEdit::singleline(input)
                .password(true)
                .desired_width(200.0),
        )
        .labelled_by(label.id);
        let entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let clicked = skin::button(ui, tr!("Unlock")).clicked();
        (entered || clicked) && !input.is_empty()
    })
    .inner
}

fn check_size(size: u64, read: usize) -> Result<(), String> {
    if size > read as u64 {
        return Err(tr!(
            "Document too large for preview ({} bytes)",
            format_size(size)
        ));
    }
    Ok(())
}

/// 執行可能因損壞檔案而 panic 的第三方解析程式。
fn guarded<T>(work: impl FnOnce() -> T) -> Option<T> {
    catch_unwind(AssertUnwindSafe(work)).ok()
}

fn run_worker(
    format: Option<Format>,
    load: impl FnOnce() -> Result<Vec<u8>, String>,
    passwords: &Receiver<String>,
    tx: &Sender<Message>,
    alive: &Weak<()>,
) {
    std::thread::sleep(LOAD_DELAY);
    if alive.strong_count() == 0 {
        return;
    }
    let opened = |head, size, content| Message::Opened {
        head,
        size,
        content,
    };
    let bytes = match load() {
        Ok(bytes) => bytes,
        Err(err) => {
            let _ = tx.send(opened(Vec::new(), 0, Err(err)));
            return;
        }
    };
    let head = bytes[..bytes.len().min(MAX_HEX_BYTES)].to_vec();
    let size = bytes.len() as u64;
    if bytes.is_empty() {
        let message = tr!("The file is empty.").to_string();
        let _ = tx.send(opened(head, size, Err(message)));
        return;
    }
    let bytes = Arc::new(bytes);
    let mut entered: Option<String> = None;
    let opened_file = loop {
        let candidates = match &entered {
            Some(password) => vec![password.clone()],
            None => {
                let known = KNOWN_PASSWORDS
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                let mut list = vec![String::new(), EXCEL_DEFAULT_PASSWORD.to_string()];
                list.extend(known.iter().cloned());
                list
            }
        };
        let result = open_with(format, &bytes, &candidates);
        if !matches!(result, Err(OpenError::Password)) {
            if let (Ok(_), Some(password)) = (&result, entered) {
                KNOWN_PASSWORDS
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(password);
            }
            break result;
        }
        let ask = Message::PasswordNeeded {
            head: head.clone(),
            size,
            wrong: entered.is_some(),
        };
        if tx.send(ask).is_err() {
            return;
        }
        // 檢視器關閉時傳送端消失，執行緒隨之結束。
        let Ok(password) = passwords.recv() else {
            return;
        };
        entered = Some(password);
    };
    match opened_file {
        Ok(Opened::Pdf(document, pages)) => {
            let (requests, inbox) = channel();
            let content = Ok(Content::Pdf { pages, requests });
            if tx.send(opened(head, size, content)).is_ok() {
                pdf::serve(&document, &inbox, tx, alive);
            }
        }
        Ok(Opened::Office(content)) => {
            let _ = tx.send(opened(head, size, Ok(content)));
        }
        Err(err) => {
            let message = match err {
                OpenError::Failed(message) => message,
                OpenError::Password => tr!("Wrong password.").to_string(),
            };
            let _ = tx.send(opened(head, size, Err(message)));
        }
    }
}

enum Opened {
    /// PDF 要留在背景執行緒，供之後逐頁繪製。
    Pdf(hayro::hayro_syntax::Pdf, Vec<egui::Vec2>),
    Office(Content),
}

/// 依序嘗試密碼；未加密的文件在第一次嘗試就會成功。
fn open_with(
    format: Option<Format>,
    bytes: &Arc<Vec<u8>>,
    passwords: &[String],
) -> Result<Opened, OpenError> {
    for password in passwords {
        let result = guarded(|| {
            if format == Some(Format::Pdf) {
                let (document, pages) = pdf::open(bytes.clone(), password)?;
                return Ok(Opened::Pdf(document, pages));
            }
            let content = match decrypt_office(bytes, password)? {
                Some(plain) => parse_office(format, &plain)?,
                None => parse_office(format, bytes)?,
            };
            Ok(Opened::Office(content))
        })
        .unwrap_or_else(|| Err(OpenError::unreadable()));
        if !matches!(result, Err(OpenError::Password)) {
            return result;
        }
    }
    Err(OpenError::Password)
}

/// 解密受密碼保護的 Office 文件；未加密時回傳 `None`。
fn decrypt_office(bytes: &[u8], password: &str) -> Result<Option<Vec<u8>>, OpenError> {
    use msoffice_crypto::{Document, Error, classify, decrypt_binary_office, decrypt_ooxml};
    let found = classify(bytes);
    if !found.is_encrypted() {
        return Ok(None);
    }
    if password.is_empty() {
        return Err(OpenError::Password);
    }
    let plain = if found.document == Document::OoxmlPackage {
        decrypt_ooxml(bytes, password)
    } else {
        decrypt_binary_office(bytes, password)
    };
    plain.map(Some).map_err(|err| match err {
        Error::WrongPassword => OpenError::Password,
        err => OpenError::Failed(tr!("Cannot decrypt this document: {}", err)),
    })
}

fn parse_office(format: Option<Format>, bytes: &[u8]) -> Result<Content, String> {
    // 不少網站匯出的 .xls 其實是 HTML 或 CSV；直接當文字顯示。
    if !is_binary_bytes(bytes) {
        let end = bytes.len().min(1024 * 1024);
        let text = decode_text_bytes(&bytes[..end], end as u64).text;
        return Ok(Content::Rich(rich::Document::from_plain_text(&text)));
    }
    let is_xls = matches!(format, Some(Format::Sheet));
    if bytes.starts_with(&[0xD0, 0xCF, 0x11, 0xE0]) && !is_xls {
        return Err(tr!("Old binary Office formats are not supported.").to_string());
    }
    match format {
        Some(Format::Docx) => office::parse_docx(bytes).map(Content::Rich),
        Some(Format::Pptx) => office::parse_pptx(bytes).map(Content::Rich),
        _ => sheet::parse(bytes).map(Content::Sheet),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::io::Write;

    use super::*;

    /// 以 `(路徑, 內容)` 建立 ZIP 位元組，供 OOXML 測試使用。
    pub(crate) fn zip_bytes(parts: &[(&str, &str)]) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, body) in parts {
            writer
                .start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(body.as_bytes()).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    /// 只有一頁、內容為 `Hello PDF` 的最小 PDF。
    fn minimal_pdf() -> Vec<u8> {
        let stream = "BT /F1 24 Tf 20 100 Td (Hello PDF) Tj 0 -40 Td (Second line) Tj ET";
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 150] /Contents 4 0 R \
             /Resources << /Font << /F1 5 0 R >> >> >>"
                .to_string(),
            format!(
                "<< /Length {} >>\nstream\n{stream}\nendstream",
                stream.len()
            ),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        ];
        let mut out = String::from("%PDF-1.4\n");
        let mut offsets = Vec::new();
        for (i, object) in objects.iter().enumerate() {
            offsets.push(out.len());
            out.push_str(&format!("{} 0 obj\n{object}\nendobj\n", i + 1));
        }
        let xref = out.len();
        out.push_str("xref\n0 6\n0000000000 65535 f \n");
        for offset in offsets {
            out.push_str(&format!("{offset:010} 00000 n \n"));
        }
        out.push_str(&format!(
            "trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"
        ));
        out.into_bytes()
    }

    pub(crate) fn samples() -> [(&'static str, Vec<u8>); 3] {
        [
            ("a.docx", office::tests::sample_docx()),
            ("a.xlsx", sheet::tests::sample_xlsx()),
            ("a.pdf", minimal_pdf()),
        ]
    }

    fn wait_text(view: &mut DocView) -> String {
        for _ in 0..500 {
            view.poll();
            if let Some(text) = view.text() {
                return text;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("document did not load");
    }

    #[test]
    fn recognises_document_extensions() {
        for name in ["a.PDF", "b.docx", "c.xlsx", "d.xls", "e.pptx", "f.ods"] {
            assert!(is_document_extension(name), "{name}");
        }
        assert!(!is_document_extension("a.txt"));
        assert!(!is_document_extension("pdf"));
    }

    #[test]
    fn pdf_text_and_page_count_are_available() {
        let mut view = DocView::open_bytes(minimal_pdf(), "a.pdf");
        assert_eq!(wait_text(&mut view).trim(), "Hello PDF\nSecond line");
        assert_eq!(view.summary(), "1 page(s)");
        assert!(view.take_head().starts_with(b"%PDF"));
    }

    /// 等到需要密碼，並回傳上一次輸入的密碼是否錯誤。
    fn wait_password(view: &mut DocView) -> bool {
        for _ in 0..500 {
            view.poll();
            if let State::Password { wrong, .. } = view.state {
                return wrong;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("password was not requested");
    }

    #[test]
    fn encrypted_documents_open_with_the_right_password() {
        let docx = office::tests::sample_docx();
        let pdf = include_bytes!("../../tests/fixtures/documents/encrypted.pdf").to_vec();
        for (name, bytes, password, expected) in [
            (
                "a.docx",
                msoffice_crypto::encrypt_ooxml(&docx, "docx-pass").unwrap(),
                "docx-pass",
                "nested",
            ),
            ("a.pdf", pdf, "pdf-pass", "Hello PDF"),
        ] {
            let mut view = DocView::open_bytes(bytes.clone(), name);
            assert!(!wait_password(&mut view), "{name}");
            assert!(view.text().is_none());
            view.passwords.send("nope".to_string()).unwrap();
            view.state = State::Loading;
            assert!(wait_password(&mut view), "{name}");
            view.passwords.send(password.to_string()).unwrap();
            view.state = State::Loading;
            assert!(wait_text(&mut view).contains(expected), "{name}");
            // 同一次執行期間再開啟時不必重新輸入。
            let mut again = DocView::open_bytes(bytes, name);
            assert!(wait_text(&mut again).contains(expected), "{name}");
        }
    }

    #[test]
    fn excel_default_password_is_tried_automatically() {
        let bytes =
            msoffice_crypto::encrypt_ooxml(&sheet::tests::sample_xlsx(), EXCEL_DEFAULT_PASSWORD)
                .unwrap();
        let mut view = DocView::open_bytes(bytes, "a.xlsx");
        assert!(wait_text(&mut view).contains("Bolt"));
    }

    #[test]
    fn broken_documents_report_an_error() {
        for name in ["a.pdf", "a.docx", "a.xlsx", "a.pptx"] {
            let mut view = DocView::open_bytes(b"PK\x03\x04\0\0broken\0".to_vec(), name);
            assert_eq!(wait_text(&mut view), "", "{name}");
            assert!(matches!(view.state, State::Failed(_)), "{name}");
        }
    }

    #[test]
    fn text_disguised_as_a_spreadsheet_is_shown_as_text() {
        let mut view = DocView::open_bytes(b"name,qty\nbolt,3\n".to_vec(), "export.xls");
        assert_eq!(wait_text(&mut view).trim(), "name,qty\nbolt,3");
    }
}
