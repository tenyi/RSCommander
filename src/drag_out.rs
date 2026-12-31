//! 把檔案拖放到其他程式：交由作業系統進行拖放（Windows OLE、macOS NSDraggingSession）。
//! 其他平台沒有實作，[`cursor`] 一律回傳 `None`，因此不會啟動系統拖放。

#[cfg(target_os = "macos")]
use macos_impl as imp;
#[cfg(not(any(windows, target_os = "macos")))]
use other_impl as imp;
#[cfg(windows)]
use windows_impl as imp;

pub(crate) use imp::{cursor, start};

/// 向作業系統查詢到的游標狀態；系統拖放期間 egui 收不到游標移動，只能直接查詢。
pub(crate) struct Cursor {
    /// 游標下最上層的視窗是否為本視窗。
    pub(crate) over_window: bool,
    /// 相對於視窗內容左上角的位置（Windows 為實體像素，macOS 為 point）。
    pub(crate) pos: (f32, f32),
}

#[cfg(windows)]
mod windows_impl {
    use super::Cursor;
    use crate::core::platform::strip_extended_prefix;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::io;
    use std::path::PathBuf;
    use windows::Win32::Foundation::{HWND, POINT};
    use windows::Win32::Graphics::Gdi::ScreenToClient;
    use windows::Win32::System::Com::IDataObject;
    use windows::Win32::System::Ole::{DROPEFFECT_COPY, DROPEFFECT_LINK};
    use windows::Win32::UI::Shell::Common::ITEMIDLIST;
    use windows::Win32::UI::Shell::{
        BHID_DataObject, ILCreateFromPathW, ILFree, SHCreateShellItemArrayFromIDLists, SHDoDragDrop,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, WindowFromPoint};
    use windows_core::HSTRING;

    fn hwnd(window: &impl HasWindowHandle) -> Option<HWND> {
        match window.window_handle().ok()?.as_raw() {
            RawWindowHandle::Win32(handle) => Some(HWND(handle.hwnd.get() as *mut _)),
            _ => None,
        }
    }

    pub(crate) fn cursor(window: &impl HasWindowHandle) -> Option<Cursor> {
        let hwnd = hwnd(window)?;
        let mut point = POINT::default();
        // SAFETY: `hwnd` 是呼叫端仍持有的視窗，`point` 在呼叫期間有效。
        unsafe {
            GetCursorPos(&mut point).ok()?;
            let over_window = WindowFromPoint(point) == hwnd;
            ScreenToClient(hwnd, &mut point).ok().ok()?;
            Some(Cursor {
                over_window,
                pos: (point.x as f32, point.y as f32),
            })
        }
    }

    /// 開始系統拖放，直到使用者放開或取消才返回。
    /// 只提供複製與連結，避免檔案總管在同一磁碟機預設改為搬移。
    pub(crate) fn start(window: &impl HasWindowHandle, paths: &[PathBuf]) -> io::Result<()> {
        let hwnd = hwnd(window).ok_or(io::ErrorKind::Unsupported)?;
        let data = data_object(paths)?;
        // SAFETY: 在建立視窗的執行緒呼叫，winit 已在此執行緒執行 `OleInitialize`。
        unsafe { SHDoDragDrop(Some(hwnd), &data, None, DROPEFFECT_COPY | DROPEFFECT_LINK)? };
        Ok(())
    }

    /// 由 Shell 建立資料物件，內含一般程式讀取的 `CF_HDROP`。
    pub(super) fn data_object(paths: &[PathBuf]) -> io::Result<IDataObject> {
        struct IdLists(Vec<*const ITEMIDLIST>);
        impl Drop for IdLists {
            fn drop(&mut self) {
                for &id in &self.0 {
                    // SAFETY: 皆由 `ILCreateFromPathW` 配置，且只釋放一次。
                    unsafe { ILFree(Some(id)) };
                }
            }
        }
        let mut ids = IdLists(Vec::with_capacity(paths.len()));
        for path in paths {
            let text = HSTRING::from(strip_extended_prefix(&path.to_string_lossy()));
            // SAFETY: `text` 以 NUL 結尾，且在呼叫期間有效。
            let id = unsafe { ILCreateFromPathW(&text) };
            if id.is_null() {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    path.display().to_string(),
                ));
            }
            ids.0.push(id);
        }
        // SAFETY: `ids` 內的指標在呼叫期間皆有效。
        unsafe {
            let items = SHCreateShellItemArrayFromIDLists(&ids.0)?;
            Ok(items.BindToHandler(None, &BHID_DataObject)?)
        }
    }
}

#[cfg(target_os = "macos")]
mod macos_impl {
    use super::Cursor;
    use objc2::rc::Retained;
    use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
    use objc2::{AnyThread, MainThreadMarker, MainThreadOnly, define_class, msg_send};
    use objc2_app_kit::{
        NSDragOperation, NSDraggingContext, NSDraggingItem, NSDraggingSession, NSDraggingSource,
        NSEvent, NSEventModifierFlags, NSEventType, NSView, NSWindow, NSWorkspace,
    };
    use objc2_foundation::{NSArray, NSPoint, NSProcessInfo, NSRect, NSSize, NSString, NSURL};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::io;
    use std::path::PathBuf;

    define_class!(
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "RSCommanderDragSource"]
        struct DragSource;

        unsafe impl NSObjectProtocol for DragSource {}

        unsafe impl NSDraggingSource for DragSource {
            /// 只提供複製與連結，避免 Finder 在同一磁碟區預設改為搬移。
            #[unsafe(method(draggingSession:sourceOperationMaskForDraggingContext:))]
            fn operation_mask(
                &self,
                _session: &NSDraggingSession,
                _context: NSDraggingContext,
            ) -> NSDragOperation {
                NSDragOperation::Copy | NSDragOperation::Link | NSDragOperation::Generic
            }
        }
    );

    fn view(window: &impl HasWindowHandle) -> Option<(MainThreadMarker, Retained<NSView>)> {
        let mtm = MainThreadMarker::new()?;
        match window.window_handle().ok()?.as_raw() {
            // SAFETY: handle 指向呼叫端仍持有的 NSView，且目前在主執行緒。
            RawWindowHandle::AppKit(handle) => {
                unsafe { Retained::retain(handle.ns_view.as_ptr().cast::<NSView>()) }
                    .map(|view| (mtm, view))
            }
            _ => None,
        }
    }

    pub(crate) fn cursor(window: &impl HasWindowHandle) -> Option<Cursor> {
        let (mtm, view) = view(window)?;
        let ns_window = view.window()?;
        let top = NSWindow::windowNumberAtPoint_belowWindowWithWindowNumber(
            NSEvent::mouseLocation(),
            0,
            mtm,
        );
        // winit 的 NSView 為翻轉座標，原點在左上角。
        let pos = view.convertPoint_fromView(ns_window.mouseLocationOutsideOfEventStream(), None);
        Some(Cursor {
            over_window: top == ns_window.windowNumber(),
            pos: (pos.x as f32, pos.y as f32),
        })
    }

    /// 開始系統拖放；拖放由 AppKit 接手，呼叫後立即返回。
    pub(crate) fn start(window: &impl HasWindowHandle, paths: &[PathBuf]) -> io::Result<()> {
        // 左鍵已放開時不可啟動，否則拖放會一直跟著游標。
        if NSEvent::pressedMouseButtons() & 1 == 0 {
            return Ok(());
        }
        let (mtm, view) = view(window).ok_or(io::ErrorKind::Unsupported)?;
        let ns_window = view.window().ok_or(io::ErrorKind::Unsupported)?;
        let location = ns_window.mouseLocationOutsideOfEventStream();
        let origin = view.convertPoint_fromView(location, None);
        let frame = NSRect::new(
            NSPoint::new(origin.x - 16.0, origin.y - 16.0),
            NSSize::new(32.0, 32.0),
        );
        let workspace = NSWorkspace::sharedWorkspace();
        let items: Vec<_> = paths
            .iter()
            .map(|path| {
                let path = NSString::from_str(&path.to_string_lossy());
                let item = NSDraggingItem::initWithPasteboardWriter(
                    NSDraggingItem::alloc(),
                    ProtocolObject::from_ref(&*NSURL::fileURLWithPath(&path)),
                );
                let icon = workspace.iconForFile(&path);
                // SAFETY: 內容為 NSImage，是此方法接受的型別。
                unsafe { item.setDraggingFrame_contents(frame, Some(&icon)) };
                item
            })
            .collect();
        // 此時不在滑鼠事件處理中，`currentEvent` 不一定是拖曳事件，因此自行建立。
        let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            NSEventType::LeftMouseDragged,
            location,
            NSEventModifierFlags::empty(),
            NSProcessInfo::processInfo().systemUptime(),
            ns_window.windowNumber(),
            None,
            0,
            1,
            1.0,
        )
        .ok_or_else(|| io::Error::other("NSEvent"))?;
        // SAFETY: `DragSource` 沒有實例變數，父類別 NSObject 的 `init` 即完成初始化。
        let source: Retained<DragSource> = unsafe { msg_send![DragSource::alloc(mtm), init] };
        view.beginDraggingSessionWithItems_event_source(
            &NSArray::from_retained_slice(&items),
            &event,
            ProtocolObject::from_ref(&*source),
        );
        Ok(())
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod other_impl {
    use super::Cursor;
    use raw_window_handle::HasWindowHandle;
    use std::io;
    use std::path::PathBuf;

    pub(crate) fn cursor(_window: &impl HasWindowHandle) -> Option<Cursor> {
        None
    }

    pub(crate) fn start(_window: &impl HasWindowHandle, _paths: &[PathBuf]) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::windows_impl::data_object;
    use std::path::PathBuf;
    use windows::Win32::System::Com::{DVASPECT_CONTENT, FORMATETC, TYMED_HGLOBAL};
    use windows::Win32::System::Ole::{CF_HDROP, OleInitialize, ReleaseStgMedium};
    use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};

    fn hdrop_paths(paths: &[PathBuf]) -> Vec<PathBuf> {
        unsafe {
            OleInitialize(None).unwrap();
            let format = FORMATETC {
                cfFormat: CF_HDROP.0,
                ptd: std::ptr::null_mut(),
                dwAspect: DVASPECT_CONTENT.0,
                lindex: -1,
                tymed: TYMED_HGLOBAL.0 as u32,
            };
            let mut medium = data_object(paths).unwrap().GetData(&format).unwrap();
            let hdrop = HDROP(medium.u.hGlobal.0);
            let count = DragQueryFileW(hdrop, u32::MAX, None);
            let out = (0..count)
                .map(|i| {
                    let mut buf = [0u16; 1024];
                    let len = DragQueryFileW(hdrop, i, Some(&mut buf)) as usize;
                    PathBuf::from(String::from_utf16_lossy(&buf[..len]))
                })
                .collect();
            ReleaseStgMedium(&mut medium);
            out
        }
    }

    #[test]
    fn data_object_lists_files_from_different_folders() {
        let root = std::env::temp_dir().join(format!("rsc_drag_out_{}", std::process::id()));
        std::fs::create_dir_all(root.join("子資料夾")).unwrap();
        // 暫存路徑可能是 8.3 短檔名，Shell 回傳的則是長檔名。
        let root = crate::panel::normalize_dir(&root).unwrap();
        let sub = root.join("子資料夾");
        let a = root.join("a b.txt");
        let b = sub.join("中文.txt");
        std::fs::write(&a, "a").unwrap();
        std::fs::write(&b, "b").unwrap();

        let paths = vec![a, b, sub];
        assert_eq!(hdrop_paths(&paths), paths);

        let missing = root.join("missing.txt");
        assert!(data_object(&[missing]).is_err());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
