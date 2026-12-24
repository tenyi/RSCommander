//! X11 全域選單註冊：讓 KDE（X11）與 GNOME 的全域選單擴充套件找得到本程式的選單。
//!
//! 桌面環境靠兩種方式發現視窗的選單：
//!
//! - 視窗屬性：KDE 讀 `_KDE_NET_WM_APPMENU_*`，GTK 風格（GNOME 擴充套件）讀 `_GTK_*`，
//!   值指向 session bus 上的服務名稱與物件路徑（見 `menu_dbus`）。
//! - `com.canonical.AppMenu.Registrar`：由 `menu_dbus` 在服務選單的同一條連線上呼叫。
//!
//! 以上都需要 X11 視窗 ID。Wayland 視窗改走 `menu_wayland`。

use raw_window_handle::RawWindowHandle;

use crate::menu_dbus::{APP_ID, APP_PATH, GMENU_PATH, MENU_PATH};

/// 從視窗控制代碼取出 X11 視窗 ID；Wayland 等非 X11 視窗回傳 `None`。
pub fn window_id(handle: RawWindowHandle) -> Option<u32> {
    match handle {
        RawWindowHandle::Xlib(handle) => u32::try_from(handle.window).ok(),
        RawWindowHandle::Xcb(handle) => Some(handle.window.get()),
        _ => None,
    }
}

/// 要寫到視窗上的屬性（名稱, 值）。`bus_name` 是服務選單那條連線的唯一名稱。
pub fn window_properties(bus_name: &str) -> Vec<(&'static str, String)> {
    vec![
        ("_KDE_NET_WM_APPMENU_SERVICE_NAME", bus_name.to_string()),
        ("_KDE_NET_WM_APPMENU_OBJECT_PATH", MENU_PATH.to_string()),
        ("_GTK_UNIQUE_BUS_NAME", bus_name.to_string()),
        ("_GTK_APPLICATION_ID", APP_ID.to_string()),
        ("_GTK_APPLICATION_OBJECT_PATH", APP_PATH.to_string()),
        ("_GTK_MENUBAR_OBJECT_PATH", GMENU_PATH.to_string()),
    ]
}

/// 把屬性寫到指定的 X11 視窗。
pub fn set_properties(window: u32, properties: &[(&'static str, String)]) -> Result<(), String> {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{ConnectionExt as _, PropMode};
    use x11rb::rust_connection::RustConnection;
    use x11rb::wrapper::ConnectionExt as _;

    let (conn, _) = RustConnection::connect(None).map_err(|err| err.to_string())?;
    let utf8 = conn
        .intern_atom(false, b"UTF8_STRING")
        .map_err(|err| err.to_string())?
        .reply()
        .map_err(|err| err.to_string())?
        .atom;
    for (name, value) in properties {
        let atom = conn
            .intern_atom(false, name.as_bytes())
            .map_err(|err| err.to_string())?
            .reply()
            .map_err(|err| err.to_string())?
            .atom;
        conn.change_property8(PropMode::REPLACE, window, atom, utf8, value.as_bytes())
            .map_err(|err| err.to_string())?;
    }
    conn.flush().map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use raw_window_handle::{WaylandWindowHandle, XcbWindowHandle, XlibWindowHandle};
    use std::num::NonZeroU32;

    #[test]
    fn xlib_and_xcb_handles_give_window_id() {
        assert_eq!(
            window_id(RawWindowHandle::Xlib(XlibWindowHandle::new(0x42))),
            Some(0x42)
        );
        assert_eq!(
            window_id(RawWindowHandle::Xcb(XcbWindowHandle::new(
                NonZeroU32::new(7).unwrap()
            ))),
            Some(7)
        );
    }

    #[test]
    fn xlib_id_that_does_not_fit_u32_is_rejected() {
        let huge = XlibWindowHandle::new(u64::MAX as std::ffi::c_ulong);
        if std::mem::size_of::<std::ffi::c_ulong>() > 4 {
            assert_eq!(window_id(RawWindowHandle::Xlib(huge)), None);
        }
    }

    #[test]
    fn wayland_window_has_no_x11_id() {
        let ptr = std::ptr::NonNull::<std::ffi::c_void>::dangling();
        assert_eq!(
            window_id(RawWindowHandle::Wayland(WaylandWindowHandle::new(ptr))),
            None
        );
    }

    #[test]
    fn properties_point_to_the_exported_menus() {
        let props = window_properties(":1.42");
        let get = |name: &str| {
            props
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.as_str())
        };
        assert_eq!(get("_KDE_NET_WM_APPMENU_SERVICE_NAME"), Some(":1.42"));
        assert_eq!(get("_KDE_NET_WM_APPMENU_OBJECT_PATH"), Some(MENU_PATH));
        assert_eq!(get("_GTK_UNIQUE_BUS_NAME"), Some(":1.42"));
        assert_eq!(get("_GTK_MENUBAR_OBJECT_PATH"), Some(GMENU_PATH));
        assert_eq!(get("_GTK_APPLICATION_OBJECT_PATH"), Some(APP_PATH));
        assert_eq!(get("_GTK_APPLICATION_ID"), Some(APP_ID));
    }
}
