//! KDE Wayland 全域選單註冊：透過 `org_kde_kwin_appmenu` 協定告訴 KWin 選單在哪裡。
//!
//! Wayland 沒有 X11 的視窗屬性與視窗 ID，KDE 改用自有協定：把「D-Bus 服務名稱 +
//! 物件路徑」掛到視窗的 `wl_surface` 上，全域選單列再去讀 `menu_dbus` 匯出的 dbusmenu。
//! 其他 compositor（GNOME、Hyprland 等）沒有這個協定，註冊會回傳錯誤，屬正常情況。

use std::ffi::c_void;

use wayland_client::backend::{Backend, ObjectId};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_registry::WlRegistry, wl_surface::WlSurface};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop};
use wayland_protocols_plasma::appmenu::client::{
    org_kde_kwin_appmenu::OrgKdeKwinAppmenu, org_kde_kwin_appmenu_manager::OrgKdeKwinAppmenuManager,
};

/// 事件佇列的狀態；用到的物件都沒有需要處理的事件。
struct State;

// registry 的內容由 `registry_queue_init` 代為收集，這裡不需要做事。
impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: <WlRegistry as Proxy>::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
delegate_noop!(State: OrgKdeKwinAppmenuManager);
delegate_noop!(State: OrgKdeKwinAppmenu);

/// 已掛到視窗上的選單位址；要保存到程式結束。
pub struct AppMenu {
    _appmenu: OrgKdeKwinAppmenu,
    _connection: Connection,
}

/// 把 D-Bus 選單位址掛到指定的視窗上。
///
/// 使用 winit 既有的 Wayland 連線，但開自己的事件佇列，不會干擾 winit 的事件處理。
///
/// # Safety
///
/// `display` 必須是有效的 `wl_display*`，`surface` 必須是同一條連線上仍存活的
/// `wl_surface*`，且兩者在回傳值存活期間都不能被銷毀。
pub unsafe fn attach(
    display: *mut c_void,
    surface: *mut c_void,
    service_name: &str,
    object_path: &str,
) -> Result<AppMenu, String> {
    // SAFETY: 呼叫端保證 `display` 有效；此 backend 不會替我們關閉它。
    let backend = unsafe { Backend::from_foreign_display(display.cast()) };
    let connection = Connection::from_backend(backend);
    // SAFETY: 呼叫端保證 `surface` 是存活中的 wl_surface。
    let id = unsafe { ObjectId::from_ptr(WlSurface::interface(), surface.cast()) }
        .map_err(|err| err.to_string())?;
    let surface = WlSurface::from_id(&connection, id).map_err(|err| err.to_string())?;

    let (globals, queue) =
        registry_queue_init::<State>(&connection).map_err(|err| err.to_string())?;
    let handle = queue.handle();
    let manager: OrgKdeKwinAppmenuManager = globals
        .bind(&handle, 1..=1, ())
        .map_err(|err| err.to_string())?;
    let appmenu = manager.create(&surface, &handle, ());
    appmenu.set_address(service_name.to_string(), object_path.to_string());
    connection.flush().map_err(|err| err.to_string())?;
    Ok(AppMenu {
        _appmenu: appmenu,
        _connection: connection,
    })
}
