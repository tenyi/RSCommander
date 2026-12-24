//! Linux 檔案剪貼簿：與 Nautilus、Dolphin、Thunar 等檔案管理員互通。
//!
//! 檔案清單以多種格式同時提供：`x-special/gnome-copied-files`（含複製／剪下）、
//! `text/uri-list` 加 `application/x-kde-cutselection`（KDE），以及純文字路徑。
//!
//! Wayland 走 data-control 協定（不需要視窗焦點）；compositor 不支援時（例如 GNOME）
//! 或 X11 工作階段改用 X11 的 `CLIPBOARD` selection。
//! Linux 剪貼簿的內容由擁有者即時提供，所以本程式結束後內容就會消失
//! （除非桌面有剪貼簿管理員接手）。

use std::ffi::OsString;
use std::io::{self, Read};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use super::platform::percent_encode_path;

const GNOME_FILES: &str = "x-special/gnome-copied-files";
const URI_LIST: &str = "text/uri-list";
const KDE_CUT: &str = "application/x-kde-cutselection";
const TEXT_TYPES: [&str; 4] = [
    "text/plain;charset=utf-8",
    "text/plain",
    "UTF8_STRING",
    "STRING",
];

/// 等待其他程式回應的上限，避免對方當掉時卡住介面。
const TIMEOUT: Duration = Duration::from_secs(2);
/// 讀取內容的大小上限。
const MAX_BYTES: u64 = 16 * 1024 * 1024;

type Formats = Vec<(&'static str, Vec<u8>)>;

#[derive(Clone, Copy)]
enum Backend {
    Wayland,
    X11,
}

/// 目前由本程式提供的剪貼簿內容；被其他程式取代後旗標變為 `false`。
static OWNED: Mutex<Option<(Backend, Arc<AtomicBool>)>> = Mutex::new(None);

pub(super) fn write_paths(paths: &[PathBuf], cut: bool) -> io::Result<()> {
    let formats = encode(paths, cut);
    let (backend, alive) = with_backend(|backend| {
        let formats = formats.clone();
        match backend {
            Backend::Wayland => wayland::write(formats),
            Backend::X11 => x11::write(formats),
        }
        .map(|alive| (backend, alive))
    })?;
    *OWNED.lock().unwrap_or_else(|e| e.into_inner()) = Some((backend, alive));
    Ok(())
}

/// 清空剪貼簿；內容已被其他程式取代時不動它。
pub(super) fn clear() -> io::Result<()> {
    let owned = OWNED.lock().unwrap_or_else(|e| e.into_inner()).take();
    match owned {
        Some((backend, alive)) if alive.load(Ordering::Acquire) => match backend {
            Backend::Wayland => wayland::clear(),
            Backend::X11 => x11::clear(),
        },
        _ => Ok(()),
    }
}

/// 讀取剪貼簿的檔案清單；沒有檔案時回傳空清單。第二個值為 `Some(true)` 代表剪下。
pub(super) fn read_paths() -> io::Result<(Vec<PathBuf>, Option<bool>)> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(with_backend(|backend| match backend {
            Backend::Wayland => decode(wayland::read),
            Backend::X11 => {
                let reader = x11::Reader::connect()?;
                decode(|format| reader.read(format))
            }
        }));
    });
    rx.recv_timeout(TIMEOUT).map_err(|_| {
        io::Error::new(
            io::ErrorKind::TimedOut,
            tr!("the clipboard owner did not respond"),
        )
    })?
}

/// 依序嘗試 Wayland 與 X11；都失敗時回報第一個錯誤。
fn with_backend<T>(mut run: impl FnMut(Backend) -> io::Result<T>) -> io::Result<T> {
    let is_set = |name| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    let mut first_error = None;
    for (name, backend) in [
        ("WAYLAND_DISPLAY", Backend::Wayland),
        ("DISPLAY", Backend::X11),
    ] {
        if !is_set(name) {
            continue;
        }
        match run(backend) {
            Ok(value) => return Ok(value),
            Err(err) => first_error = first_error.or(Some(err)),
        }
    }
    Err(first_error
        .unwrap_or_else(|| io::Error::new(io::ErrorKind::NotFound, tr!("no display available"))))
}

fn encode(paths: &[PathBuf], cut: bool) -> Formats {
    let uris: Vec<String> = paths
        .iter()
        .map(|path| format!("file://{}", percent_encode_path(path)))
        .collect();
    let action = if cut { "cut" } else { "copy" };
    let mut text = Vec::new();
    for (i, path) in paths.iter().enumerate() {
        if i > 0 {
            text.push(b'\n');
        }
        text.extend_from_slice(path.as_os_str().as_bytes());
    }
    let mut formats = vec![
        (
            GNOME_FILES,
            format!("{action}\n{}", uris.join("\n")).into_bytes(),
        ),
        (
            URI_LIST,
            uris.iter()
                .flat_map(|uri| [uri.as_str(), "\r\n"])
                .collect::<String>()
                .into_bytes(),
        ),
        (KDE_CUT, if cut { b"1".to_vec() } else { b"0".to_vec() }),
    ];
    formats.extend(TEXT_TYPES.map(|name| (name, text.clone())));
    formats
}

/// `read` 依格式名稱取得內容，沒有該格式時回傳 `None`。
fn decode(
    read: impl Fn(&str) -> io::Result<Option<Vec<u8>>>,
) -> io::Result<(Vec<PathBuf>, Option<bool>)> {
    if let Some(data) = read(GNOME_FILES)? {
        let text = String::from_utf8_lossy(&data);
        let (action, uris) = text.split_once('\n').unwrap_or((&text, ""));
        let paths = parse_uris(uris);
        if !paths.is_empty() {
            return Ok((paths, Some(action.trim() == "cut")));
        }
    }
    let Some(data) = read(URI_LIST)? else {
        return Ok((Vec::new(), None));
    };
    let paths = parse_uris(&String::from_utf8_lossy(&data));
    if paths.is_empty() {
        return Ok((paths, None));
    }
    let cut = read(KDE_CUT)?.is_some_and(|data| data.first() == Some(&b'1'));
    Ok((paths, Some(cut)))
}

fn parse_uris(text: &str) -> Vec<PathBuf> {
    text.lines()
        .filter_map(|line| parse_file_uri(line.trim_matches(['\r', '\0', ' '])))
        .collect()
}

/// 只接受本機的 `file://` 位址；註解、遠端位址與其他協定回傳 `None`。
fn parse_file_uri(uri: &str) -> Option<PathBuf> {
    let (scheme, rest) = uri.split_once(':')?;
    if !scheme.eq_ignore_ascii_case("file") {
        return None;
    }
    let path = match rest.strip_prefix("//") {
        Some(rest) => {
            let (host, _) = rest.split_once('/')?;
            if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") && !is_this_host(host) {
                return None;
            }
            &rest[host.len()..]
        }
        None => rest,
    };
    let bytes = percent_decode(path);
    (bytes.starts_with(b"/") && !bytes.contains(&0))
        .then(|| PathBuf::from(OsString::from_vec(bytes)))
}

fn is_this_host(host: &str) -> bool {
    std::fs::read_to_string(Path::new("/proc/sys/kernel/hostname"))
        .is_ok_and(|name| name.trim().eq_ignore_ascii_case(host))
}

fn percent_decode(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let hex = |i: usize| {
        bytes
            .get(i)
            .and_then(|b| (*b as char).to_digit(16))
            .map(|d| d as u8)
    };
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let (Some(high), Some(low)) = (hex(i + 1), hex(i + 2))
        {
            out.push(high << 4 | low);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    out
}

mod wayland {
    use super::*;
    use wl_clipboard_rs::{copy, paste};

    pub(super) fn write(formats: Formats) -> io::Result<Arc<AtomicBool>> {
        let sources = formats
            .into_iter()
            .map(|(name, data)| copy::MimeSource {
                source: copy::Source::Bytes(data.into_boxed_slice()),
                mime_type: copy::MimeType::Specific(name.to_string()),
            })
            .collect();
        let alive = Arc::new(AtomicBool::new(true));
        let thread_alive = Arc::clone(&alive);
        let (tx, rx) = mpsc::channel();
        // `PreparedCopy` 不能跨執行緒，準備與提供內容都在同一個執行緒進行。
        std::thread::spawn(move || {
            let mut options = copy::Options::new();
            options
                .foreground(true)
                .omit_additional_text_mime_types(true);
            match options.prepare_copy_multi(sources) {
                Ok(prepared) => {
                    let _ = tx.send(Ok(()));
                    let _ = prepared.serve();
                    thread_alive.store(false, Ordering::Release);
                }
                Err(err) => {
                    let _ = tx.send(Err(io::Error::other(err)));
                }
            }
        });
        rx.recv().map_err(io::Error::other)??;
        Ok(alive)
    }

    pub(super) fn clear() -> io::Result<()> {
        copy::clear(copy::ClipboardType::Regular, copy::Seat::All).map_err(io::Error::other)
    }

    pub(super) fn read(format: &str) -> io::Result<Option<Vec<u8>>> {
        let result = paste::get_contents(
            paste::ClipboardType::Regular,
            paste::Seat::Unspecified,
            paste::MimeType::Specific(format),
        );
        match result {
            Ok((pipe, _)) => {
                let mut data = Vec::new();
                pipe.take(MAX_BYTES).read_to_end(&mut data)?;
                Ok(Some(data))
            }
            Err(paste::Error::ClipboardEmpty | paste::Error::NoMimeType) => Ok(None),
            Err(err) => Err(io::Error::other(err)),
        }
    }
}

mod x11 {
    use super::*;
    use x11rb::connection::{Connection as _, RequestConnection as _};
    use x11rb::protocol::Event;
    use x11rb::protocol::xproto::{
        Atom, AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, PropMode, Property,
        SELECTION_NOTIFY_EVENT, SelectionNotifyEvent, SelectionRequestEvent, Window, WindowClass,
    };
    use x11rb::rust_connection::RustConnection;
    use x11rb::wrapper::ConnectionExt as _;
    use x11rb::{COPY_DEPTH_FROM_PARENT, CURRENT_TIME, NONE};

    fn atom(conn: &RustConnection, name: &str) -> io::Result<Atom> {
        let cookie = conn
            .intern_atom(false, name.as_bytes())
            .map_err(io::Error::other)?;
        Ok(cookie.reply().map_err(io::Error::other)?.atom)
    }

    /// 連線並建立一個不顯示的視窗，供收發 selection 使用。
    fn connect() -> io::Result<(RustConnection, Window)> {
        let (conn, screen) = RustConnection::connect(None).map_err(io::Error::other)?;
        let root = conn.setup().roots[screen].root;
        let window = conn.generate_id().map_err(io::Error::other)?;
        conn.create_window(
            COPY_DEPTH_FROM_PARENT,
            window,
            root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_OUTPUT,
            0,
            &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )
        .map_err(io::Error::other)?
        .check()
        .map_err(io::Error::other)?;
        Ok((conn, window))
    }

    fn owner(conn: &RustConnection, clipboard: Atom) -> io::Result<Window> {
        let cookie = conn
            .get_selection_owner(clipboard)
            .map_err(io::Error::other)?;
        Ok(cookie.reply().map_err(io::Error::other)?.owner)
    }

    pub(super) fn write(formats: Formats) -> io::Result<Arc<AtomicBool>> {
        let (conn, window) = connect()?;
        let clipboard = atom(&conn, "CLIPBOARD")?;
        let targets = atom(&conn, "TARGETS")?;
        let formats = formats
            .into_iter()
            .map(|(name, data)| Ok((atom(&conn, name)?, data)))
            .collect::<io::Result<Vec<_>>>()?;
        conn.set_selection_owner(window, clipboard, CURRENT_TIME)
            .map_err(io::Error::other)?;
        if owner(&conn, clipboard)? != window {
            return Err(io::Error::other(tr!("cannot take over the clipboard")));
        }
        let alive = Arc::new(AtomicBool::new(true));
        let thread_alive = Arc::clone(&alive);
        std::thread::spawn(move || {
            while let Ok(event) = conn.wait_for_event() {
                match event {
                    Event::SelectionClear(_) => break,
                    Event::SelectionRequest(request) => {
                        let answered = answer(&conn, &request, targets, &formats);
                        if answered.is_err() {
                            break;
                        }
                    }
                    _ => {}
                }
            }
            thread_alive.store(false, Ordering::Release);
        });
        Ok(alive)
    }

    fn answer(
        conn: &RustConnection,
        request: &SelectionRequestEvent,
        targets: Atom,
        formats: &[(Atom, Vec<u8>)],
    ) -> Result<(), x11rb::errors::ConnectionError> {
        // 舊式程式可能不給屬性名稱，依慣例改用 target。
        let property = if request.property == NONE {
            request.target
        } else {
            request.property
        };
        let mut sent = false;
        if request.target == targets {
            let mut list = vec![targets];
            list.extend(formats.iter().map(|(atom, _)| *atom));
            conn.change_property32(
                PropMode::REPLACE,
                request.requestor,
                property,
                AtomEnum::ATOM,
                &list,
            )?
            .ignore_error();
            sent = true;
        } else if let Some((_, data)) = formats.iter().find(|(atom, _)| *atom == request.target)
            // 不支援分段傳送（INCR）；上限通常是 16 MiB，遠大於一般檔案清單。
            && data.len() + 64 < conn.maximum_request_bytes()
        {
            conn.change_property8(
                PropMode::REPLACE,
                request.requestor,
                property,
                request.target,
                data,
            )?
            .ignore_error();
            sent = true;
        }
        let notify = SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: request.time,
            requestor: request.requestor,
            selection: request.selection,
            target: request.target,
            property: if sent { property } else { NONE },
        };
        conn.send_event(false, request.requestor, EventMask::NO_EVENT, notify)?
            .ignore_error();
        conn.flush()
    }

    pub(super) fn clear() -> io::Result<()> {
        let (conn, _) = connect()?;
        let clipboard = atom(&conn, "CLIPBOARD")?;
        conn.set_selection_owner(NONE, clipboard, CURRENT_TIME)
            .map_err(io::Error::other)?
            .check()
            .map_err(io::Error::other)
    }

    pub(super) struct Reader {
        conn: RustConnection,
        window: Window,
        clipboard: Atom,
        property: Atom,
        incr: Atom,
        deadline: Instant,
    }

    impl Reader {
        pub(super) fn connect() -> io::Result<Self> {
            let (conn, window) = connect()?;
            Ok(Self {
                clipboard: atom(&conn, "CLIPBOARD")?,
                property: atom(&conn, "RSCOMMANDER_CLIPBOARD")?,
                incr: atom(&conn, "INCR")?,
                deadline: Instant::now() + TIMEOUT,
                conn,
                window,
            })
        }

        /// 等待符合條件的事件，逾時回報錯誤。
        fn wait<T>(&self, pick: impl Fn(Event) -> Option<T>) -> io::Result<T> {
            loop {
                match self.conn.poll_for_event().map_err(io::Error::other)? {
                    Some(event) => {
                        if let Some(value) = pick(event) {
                            return Ok(value);
                        }
                    }
                    None if Instant::now() >= self.deadline => {
                        return Err(io::ErrorKind::TimedOut.into());
                    }
                    None => std::thread::sleep(Duration::from_millis(2)),
                }
            }
        }

        /// 取出屬性內容並刪除屬性；刪除也是分段傳送時要求下一段的訊號。
        fn take_property(&self) -> io::Result<(Atom, Vec<u8>)> {
            let reply = self
                .conn
                .get_property(
                    true,
                    self.window,
                    self.property,
                    AtomEnum::ANY,
                    0,
                    (MAX_BYTES / 4) as u32,
                )
                .map_err(io::Error::other)?
                .reply()
                .map_err(io::Error::other)?;
            Ok((reply.type_, reply.value))
        }

        pub(super) fn read(&self, format: &str) -> io::Result<Option<Vec<u8>>> {
            if owner(&self.conn, self.clipboard)? == NONE {
                return Ok(None);
            }
            let target = atom(&self.conn, format)?;
            self.conn
                .convert_selection(
                    self.window,
                    self.clipboard,
                    target,
                    self.property,
                    CURRENT_TIME,
                )
                .map_err(io::Error::other)?;
            self.conn.flush().map_err(io::Error::other)?;
            let property = self.wait(|event| match event {
                Event::SelectionNotify(notify) if notify.target == target => Some(notify.property),
                _ => None,
            })?;
            if property == NONE {
                return Ok(None);
            }
            let (kind, data) = self.take_property()?;
            if kind != self.incr {
                return Ok(Some(data));
            }
            let mut data = Vec::new();
            loop {
                self.wait(|event| match event {
                    Event::PropertyNotify(notify)
                        if notify.atom == self.property && notify.state == Property::NEW_VALUE =>
                    {
                        Some(())
                    }
                    _ => None,
                })?;
                let (kind, chunk) = self.take_property()?;
                // 上一段的通知可能較晚才處理到，此時屬性已不存在。
                if kind == NONE {
                    continue;
                }
                if chunk.is_empty() || (data.len() + chunk.len()) as u64 > MAX_BYTES {
                    return Ok(Some(data));
                }
                data.extend_from_slice(&chunk);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode_formats(formats: &[(&str, &[u8])]) -> (Vec<PathBuf>, Option<bool>) {
        decode(|name| {
            Ok(formats
                .iter()
                .find(|(format, _)| *format == name)
                .map(|(_, data)| data.to_vec()))
        })
        .unwrap()
    }

    fn sample_paths() -> Vec<PathBuf> {
        vec![
            PathBuf::from("/tmp/a b#1%.txt"),
            PathBuf::from("/tmp/深 層/中文\n換行.txt"),
            PathBuf::from(OsString::from_vec(b"/tmp/\xff\xfe.bin".to_vec())),
        ]
    }

    #[test]
    fn every_file_format_round_trips() {
        let paths = sample_paths();
        for cut in [false, true] {
            let formats = encode(&paths, cut);
            let all: Vec<(&str, &[u8])> = formats.iter().map(|(n, d)| (*n, &d[..])).collect();
            assert_eq!(decode_formats(&all), (paths.clone(), Some(cut)));
            // 只有 KDE 使用的格式時也要分得出剪下。
            let kde: Vec<_> = all
                .iter()
                .copied()
                .filter(|(n, _)| *n != GNOME_FILES)
                .collect();
            assert_eq!(decode_formats(&kde), (paths.clone(), Some(cut)));
        }
    }

    #[test]
    fn encodes_what_file_managers_expect() {
        let formats = encode(&[PathBuf::from("/a b"), PathBuf::from("/c")], true);
        let get = |name| &formats.iter().find(|(n, _)| *n == name).unwrap().1[..];
        assert_eq!(get(GNOME_FILES), b"cut\nfile:///a%20b\nfile:///c");
        assert_eq!(get(URI_LIST), b"file:///a%20b\r\nfile:///c\r\n");
        assert_eq!(get(KDE_CUT), b"1");
        assert_eq!(get("text/plain"), b"/a b\n/c");
    }

    #[test]
    fn ignores_text_comments_and_remote_uris() {
        assert_eq!(
            decode_formats(&[("text/plain", b"/tmp/a")]),
            (Vec::new(), None)
        );
        let list = b"# comment\r\nfile://localhost/ok\r\nsftp://host/x\r\nfile://other.invalid/y\r\nhttps://a/b\r\n";
        assert_eq!(
            decode_formats(&[(URI_LIST, list)]),
            (vec![PathBuf::from("/ok")], Some(false))
        );
        assert_eq!(parse_file_uri("file:relative"), None);
        assert_eq!(parse_file_uri("file:///a%00b"), None);
        assert_eq!(parse_file_uri("file:///100%"), Some("/100%".into()));
    }

    /// 會改動真正的剪貼簿，只在隔離的工作階段手動執行（見 Handoff.md 第 7 節）。
    #[test]
    #[ignore = "uses the real clipboard"]
    fn real_clipboard_round_trip() {
        let paths = sample_paths();
        write_paths(&paths, true).unwrap();
        assert_eq!(read_paths().unwrap(), (paths.clone(), Some(true)));
        write_paths(&paths[..1], false).unwrap();
        assert_eq!(read_paths().unwrap(), (paths[..1].to_vec(), Some(false)));
        // 大量檔案。
        let many: Vec<PathBuf> = (0..50_000)
            .map(|i| PathBuf::from(format!("/tmp/some/folder/file {i}.txt")))
            .collect();
        write_paths(&many, false).unwrap();
        assert_eq!(read_paths().unwrap(), (many, Some(false)));
        clear().unwrap();
        assert_eq!(read_paths().unwrap(), (Vec::new(), None));
    }
}
