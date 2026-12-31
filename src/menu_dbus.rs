//! Linux D-Bus 全域選單匯出。
//!
//! 在 session bus 上匯出兩種介面，讓桌面環境的全域選單列可以顯示 RSCommander 的選單：
//!
//! - `com.canonical.dbusmenu`（libdbusmenu 協定）：GNOME 的 AppMenu registrar、
//!   KDE 的全域選單列與 GTK 的 unity 模組都會讀取；點擊事件會轉成應用程式指令。
//! - `org.gtk.Menus`（GMenuModel over D-Bus）：GLib 的 `GDBusMenuModel` 客戶端
//!   （例如 GNOME Shell 的全域選單擴充套件）用它讀取選單結構。
//!
//! 選單內容與 `crate::menu` 共用同一份定義，點擊後由主迴圈執行既有指令。

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::Sender;
use std::sync::{Arc, OnceLock};

use tokio::sync::watch;
use zbus::object_server::SignalEmitter;
use zbus::{OwnedVariant, Variant};

use crate::keymap::Command;
use crate::menu::{MenuEntry, TOP_MENUS, visit_entries};

/// dbusmenu 的屬性表。
type PropMap = HashMap<String, OwnedVariant>;
/// dbusmenu 的版面節點：(id, 屬性, 子節點)；子節點是以 variant 包裝的同型別節點。
type LayoutNode = (i32, PropMap, Vec<OwnedVariant>);
/// dbusmenu `GetLayout` 的回傳：(revision, 版面節點)，簽章 `(u(ia{sv}av))`。
type LayoutReply = (u32, LayoutNode);
/// org.gtk.Menus `Start` 的回傳：(group, menu id, 項目屬性列表)。
type GtkMenuGroup = (u32, u32, Vec<PropMap>);
/// 目前不能執行的指令；由 UI 執行緒更新，兩種選單介面共同讀取。
type Disabled = watch::Receiver<HashSet<Command>>;

/// 選單項目目前是否啟用。
fn is_enabled(disabled: &HashSet<Command>, entry: Option<MenuEntry>) -> bool {
    !entry
        .and_then(MenuEntry::command)
        .is_some_and(|cmd| disabled.contains(&cmd))
}

/// 把選單事件送回主迴圈，並喚醒閒置中的 UI（否則要等下一次輸入才會處理）。
#[derive(Clone)]
pub struct EventSink {
    tx: Sender<MenuEntry>,
    wake: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
}

impl EventSink {
    /// `wake` 於每次送出事件後呼叫（通常是 `ctx.request_repaint()`）。
    pub fn new(
        tx: Sender<MenuEntry>,
        wake: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
    ) -> Self {
        Self { tx, wake }
    }

    fn send(&self, entry: MenuEntry) {
        let _ = self.tx.send(entry);
        self.wake();
    }

    fn wake(&self) {
        if let Some(wake) = &self.wake {
            wake();
        }
    }
}

/// dbusmenu 選單的物件路徑（與 libdbusmenu 慣例相同）。
pub const MENU_PATH: &str = "/MenuBar";
/// GTK 風格 GMenuModel 的物件路徑。
pub const GMENU_PATH: &str = "/org/rscommander/MenuBar";
/// GTK 風格動作（`org.gtk.Actions`）的物件路徑，即 GApplication 的應用程式路徑。
pub const APP_PATH: &str = "/org/rscommander";
/// 應用程式在 session bus 上的名稱。
pub const BUS_NAME: &str = "org.rscommander.RSCommander";
/// 應用程式 ID（與 bus 名稱相同，供 `_GTK_APPLICATION_ID` 使用）。
pub const APP_ID: &str = BUS_NAME;
/// 全域選單註冊服務（KDE kded appmenu、appmenu-gtk-module 等實作）。
const REGISTRAR_NAME: &str = "com.canonical.AppMenu.Registrar";
const REGISTRAR_PATH: &str = "/com/canonical/AppMenu/Registrar";

/// 選單項目的種類。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ItemKind {
    /// 頂層選單或子選單。
    Submenu,
    /// 一般指令項目。
    Leaf,
    /// 分隔線。
    Separator,
}

/// 匯出用的扁平選單項目。
#[derive(Clone, Debug)]
struct Item {
    id: i32,
    parent: i32,
    label: &'static str,
    kind: ItemKind,
    entry: Option<MenuEntry>,
    children: Vec<i32>,
}

/// 依 `crate::menu` 的定義建立扁平選單（編號由 1 開始，0 為隱含根節點）。
fn build_items() -> Vec<Item> {
    let mut items: Vec<Item> = Vec::new();
    let mut next_id = 1i32;
    for menu in TOP_MENUS {
        let menu_id = next_id;
        next_id += 1;
        items.push(Item {
            id: menu_id,
            parent: 0,
            label: menu.label(),
            kind: ItemKind::Submenu,
            entry: None,
            children: Vec::new(),
        });
        for entry in menu.entries {
            let id = next_id;
            next_id += 1;
            let (kind, label, action) = match *entry {
                MenuEntry::Separator => (ItemKind::Separator, "", None),
                MenuEntry::Command(cmd) => (ItemKind::Leaf, cmd.name(), Some(entry)),
                MenuEntry::Action(action) => (ItemKind::Leaf, action.label(), Some(entry)),
            };
            items.push(Item {
                id,
                parent: menu_id,
                label,
                kind,
                entry: action.copied(),
                children: Vec::new(),
            });
        }
    }
    // 填入子項編號。
    let pairs: Vec<(i32, i32)> = items.iter().map(|i| (i.parent, i.id)).collect();
    for (parent, child) in pairs {
        if let Some(item) = items.iter_mut().find(|i| i.id == parent) {
            item.children.push(child);
        }
    }
    items
}

/// 把屬性字典組成 D-Bus 的 `a{sv}`。
fn props(entries: Vec<(&str, OwnedVariant)>) -> HashMap<String, OwnedVariant> {
    entries
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect()
}

/// 產生字串屬性值。
fn str_value(text: &str) -> OwnedVariant {
    Variant::new(text.to_string())
        .try_to_owned()
        .unwrap_or_else(|_| Variant::new("").try_to_owned().unwrap())
}

/// 產生布林屬性值。
fn bool_value(flag: bool) -> OwnedVariant {
    Variant::new(flag)
        .try_to_owned()
        .unwrap_or_else(|_| Variant::new(false).try_to_owned().unwrap())
}

/// `com.canonical.dbusmenu` 介面實作。
pub struct DbusMenu {
    items: Vec<Item>,
    sink: EventSink,
    disabled: Disabled,
}

impl DbusMenu {
    fn find(&self, id: i32) -> Option<&Item> {
        if id == 0 {
            return None;
        }
        self.items.iter().find(|item| item.id == id)
    }

    /// 某節點的子項編號；根節點（0）的子項是六個頂層選單。
    fn children_of(&self, id: i32) -> Vec<i32> {
        if id == 0 {
            return self
                .items
                .iter()
                .filter(|item| item.parent == 0)
                .map(|item| item.id)
                .collect();
        }
        self.find(id)
            .map(|item| item.children.clone())
            .unwrap_or_default()
    }

    /// 組出 `GetLayout` 的回覆；`depth` 為 -1 表示展開全部，0 表示不含子節點。
    fn layout_reply(&self, id: i32, depth: i32) -> LayoutReply {
        (1, self.node(id, depth))
    }

    /// 遞迴組出版面節點與其子節點。
    fn node(&self, id: i32, depth: i32) -> LayoutNode {
        let (id, attributes) = self.layout(id, depth);
        let mut children = Vec::new();
        if depth != 0 {
            for child in self.children_of(id) {
                if let Ok(value) = Variant::new(self.node(child, depth - 1).clone()).try_to_owned()
                {
                    children.push(value);
                }
            }
        }
        (id, attributes, children)
    }

    /// 單一節點本身的屬性（不含子節點）。
    fn layout(&self, id: i32, _depth: i32) -> (i32, HashMap<String, OwnedVariant>) {
        let Some(item) = self.find(id) else {
            return (0, props(vec![("children-display", str_value("submenu"))]));
        };
        let mut entries: Vec<(&str, OwnedVariant)> = vec![
            ("label", str_value(item.label)),
            ("visible", bool_value(true)),
            (
                "enabled",
                bool_value(is_enabled(&self.disabled.borrow(), item.entry)),
            ),
        ];
        match item.kind {
            ItemKind::Submenu => {
                entries.push(("children-display", str_value("submenu")));
            }
            ItemKind::Separator => {
                entries.push(("type", str_value("separator")));
            }
            ItemKind::Leaf => {
                entries.push(("type", str_value("standard")));
                entries.push(("default-action", str_value("click")));
            }
        }
        (item.id, props(entries))
    }
}

#[zbus::interface(name = "com.canonical.dbusmenu")]
impl DbusMenu {
    /// 取得版面：回傳 revision 與指定節點（含子節點）。
    #[zbus(name = "GetLayout")]
    fn get_layout(
        &self,
        parent_id: i32,
        recursion_depth: i32,
        _property_names: Vec<String>,
    ) -> zbus::fdo::Result<LayoutReply> {
        Ok(self.layout_reply(parent_id, recursion_depth))
    }

    /// 取得多個項目的屬性。
    #[zbus(name = "GetGroupProperties")]
    fn get_group_properties(
        &self,
        ids: Vec<i32>,
        _property_names: Vec<String>,
    ) -> zbus::fdo::Result<Vec<(i32, PropMap)>> {
        Ok(ids
            .into_iter()
            .filter(|id| *id == 0 || self.find(*id).is_some())
            .map(|id| (id, self.layout(id, 0).1))
            .collect())
    }

    /// 取得單一屬性。
    #[zbus(name = "GetProperty")]
    fn get_property(&self, id: i32, name: String) -> zbus::fdo::Result<OwnedVariant> {
        let (_, attributes) = self.layout(id, 0);
        Ok(attributes
            .get(&name)
            .cloned()
            .unwrap_or_else(|| bool_value(false)))
    }

    /// 選單事件；`clicked` 會把對應指令送回主迴圈執行。
    #[zbus(name = "Event")]
    fn event(
        &self,
        id: i32,
        event_id: String,
        _data: OwnedVariant,
        _timestamp: u32,
    ) -> zbus::fdo::Result<()> {
        if event_id != "clicked" {
            return Ok(());
        }
        if let Some(item) = self.find(id)
            && let Some(entry) = item.entry
        {
            self.sink.send(entry);
        }
        Ok(())
    }

    /// 選單即將顯示；本選單內容固定，回傳 false 表示不需重新取得。
    #[zbus(name = "AboutToShow")]
    fn about_to_show(&self, _id: i32) -> zbus::fdo::Result<bool> {
        Ok(false)
    }

    /// 通知項目屬性已變更：(更新的屬性, 移除的屬性名稱)。
    #[zbus(signal)]
    async fn items_properties_updated(
        emitter: &SignalEmitter<'_>,
        updated: Vec<(i32, PropMap)>,
        removed: Vec<(i32, Vec<String>)>,
    ) -> zbus::Result<()>;
}

/// GMenuModel 中的一個項目。
#[derive(Clone, Debug, PartialEq, Eq)]
enum GItem {
    /// 子選單：連結到 (群組 0, 選單編號)。
    Submenu { label: &'static str, menu: u32 },
    /// 區段：連結到另一個選單；GTK 以「區段」表示以分隔線隔開的一組項目。
    Section { menu: u32 },
    /// 一般項目，`action` 為 `app.` 開頭的動作名稱。
    Leaf { label: &'static str, action: String },
}

/// 動作名稱（不含 `app.` 前綴）。
fn action_name(entry: MenuEntry) -> Option<String> {
    match entry {
        MenuEntry::Command(cmd) => Some(format!("cmd-{}", cmd.id())),
        MenuEntry::Action(action) => Some(format!("action-{action:?}").to_lowercase()),
        MenuEntry::Separator => None,
    }
}

/// 依 `crate::menu` 建立 GMenuModel：`menus[0]` 是選單列根節點，
/// 其下依序是六個頂層選單（編號 1..=6），再往後是各頂層選單的區段。
fn build_gmenu() -> Vec<Vec<GItem>> {
    let mut menus: Vec<Vec<GItem>> = vec![Vec::new()];
    for top in TOP_MENUS {
        let top_index = menus.len() as u32;
        menus.push(Vec::new());
        menus[0].push(GItem::Submenu {
            label: top.label(),
            menu: top_index,
        });
    }
    for (offset, top) in TOP_MENUS.iter().enumerate() {
        let top_index = offset + 1;
        for run in top.entries.split(|entry| entry.is_separator()) {
            if run.is_empty() {
                continue;
            }
            let leaves: Vec<GItem> = run
                .iter()
                .filter_map(|entry| {
                    Some(GItem::Leaf {
                        label: entry.label()?,
                        action: format!("app.{}", action_name(*entry)?),
                    })
                })
                .collect();
            let section = menus.len() as u32;
            menus.push(leaves);
            menus[top_index].push(GItem::Section { menu: section });
        }
    }
    menus
}

/// 取得 `(u, u)` 形式的選單連結值。
fn link_value(menu: u32) -> OwnedVariant {
    Variant::new((0u32, menu))
        .try_to_owned()
        .unwrap_or_else(|_| bool_value(false))
}

/// 轉成 GMenuModel 的項目字典（`a{sv}`）。
fn gmenu_item_props(item: &GItem) -> PropMap {
    match item {
        GItem::Submenu { label, menu } => props(vec![
            ("label", str_value(label)),
            (":submenu", link_value(*menu)),
        ]),
        GItem::Section { menu } => props(vec![(":section", link_value(*menu))]),
        GItem::Leaf { label, action } => props(vec![
            ("label", str_value(label)),
            ("action", str_value(action)),
        ]),
    }
}

/// `org.gtk.Menus` 介面實作（GMenuModel over D-Bus）。
pub struct GtkMenu {
    menus: Vec<Vec<GItem>>,
}

impl GtkMenu {
    fn new() -> Self {
        Self {
            menus: build_gmenu(),
        }
    }

    /// 群組 0 內的所有選單；其他群組不存在，回傳空。
    fn groups(&self, requested: &[u32]) -> Vec<GtkMenuGroup> {
        if !requested.contains(&0) {
            return Vec::new();
        }
        self.menus
            .iter()
            .enumerate()
            .map(|(index, items)| {
                (
                    0,
                    index as u32,
                    items.iter().map(gmenu_item_props).collect(),
                )
            })
            .collect()
    }
}

#[zbus::interface(name = "org.gtk.Menus")]
impl GtkMenu {
    /// 訂閱選單群組：回傳群組內每個選單的全部項目。
    #[zbus(name = "Start")]
    fn start(&self, groups: Vec<u32>) -> zbus::fdo::Result<Vec<GtkMenuGroup>> {
        Ok(self.groups(&groups))
    }

    /// 取消訂閱選單群組。
    #[zbus(name = "End")]
    fn end(&self, _groups: Vec<u32>) -> zbus::fdo::Result<()> {
        Ok(())
    }
}

/// `org.gtk.Actions` 的動作描述：(啟用, 參數簽章, 狀態)。
type ActionDescription = (bool, zbus::Signature, Vec<OwnedVariant>);

/// `org.gtk.Actions` 介面實作：選單項目被點選時由這裡把指令送回主迴圈。
pub struct GtkActions {
    actions: Vec<(String, MenuEntry)>,
    sink: EventSink,
    disabled: Disabled,
}

impl GtkActions {
    fn new(sink: EventSink, disabled: Disabled) -> Self {
        let mut actions = Vec::new();
        visit_entries(|entry| {
            if let Some(name) = action_name(entry) {
                actions.push((name, entry));
            }
        });
        Self {
            actions,
            sink,
            disabled,
        }
    }

    fn find(&self, name: &str) -> Option<MenuEntry> {
        self.actions
            .iter()
            .find(|(candidate, _)| candidate == name)
            .map(|(_, entry)| *entry)
    }

    fn description(&self, entry: MenuEntry) -> ActionDescription {
        let enabled = is_enabled(&self.disabled.borrow(), Some(entry));
        (enabled, zbus::Signature::Unit, Vec::new())
    }
}

#[zbus::interface(name = "org.gtk.Actions")]
impl GtkActions {
    /// 列出所有動作名稱。
    #[zbus(name = "List")]
    fn list(&self) -> Vec<String> {
        self.actions.iter().map(|(name, _)| name.clone()).collect()
    }

    /// 描述單一動作。
    #[zbus(name = "Describe")]
    fn describe(&self, name: String) -> zbus::fdo::Result<ActionDescription> {
        self.find(&name)
            .map(|entry| self.description(entry))
            .ok_or_else(|| zbus::fdo::Error::InvalidArgs(format!("未知的動作：{name}")))
    }

    /// 描述全部動作。
    #[zbus(name = "DescribeAll")]
    fn describe_all(&self) -> HashMap<String, ActionDescription> {
        self.actions
            .iter()
            .map(|(name, entry)| (name.clone(), self.description(*entry)))
            .collect()
    }

    /// 觸發動作；這些動作都沒有參數與狀態。
    #[zbus(name = "Activate")]
    fn activate(
        &self,
        name: String,
        _parameter: Vec<OwnedVariant>,
        _platform_data: PropMap,
    ) -> zbus::fdo::Result<()> {
        match self.find(&name) {
            Some(entry) => {
                self.sink.send(entry);
                Ok(())
            }
            None => Err(zbus::fdo::Error::InvalidArgs(format!("未知的動作：{name}"))),
        }
    }

    /// 設定狀態：本選單沒有有狀態的動作，忽略。
    #[zbus(name = "SetState")]
    fn set_state(&self, _name: String, _value: OwnedVariant, _platform_data: PropMap) {}

    /// 通知動作已變更：(移除, 啟用狀態, 狀態值, 新增)。
    #[zbus(signal)]
    async fn changed(
        emitter: &SignalEmitter<'_>,
        removed: Vec<String>,
        enabled: HashMap<String, bool>,
        states: PropMap,
        added: HashMap<String, ActionDescription>,
    ) -> zbus::Result<()>;
}

/// 可用指令變更時通知桌面環境；UI 結束（發送端關閉）後返回。
async fn notify_enabled_changes(
    connection: zbus::Connection,
    mut disabled: Disabled,
) -> zbus::Result<()> {
    let menu = connection
        .object_server()
        .interface::<_, DbusMenu>(MENU_PATH)
        .await?;
    let actions = connection
        .object_server()
        .interface::<_, GtkActions>(APP_PATH)
        .await?;
    let items = build_items();
    let mut previous = HashSet::new();
    while disabled.changed().await.is_ok() {
        let current = disabled.borrow_and_update().clone();
        let mut updated = Vec::new();
        let mut enabled = HashMap::new();
        for cmd in current.symmetric_difference(&previous) {
            let entry = MenuEntry::Command(*cmd);
            let flag = !current.contains(cmd);
            if let Some(item) = items.iter().find(|item| item.entry == Some(entry)) {
                updated.push((item.id, props(vec![("enabled", bool_value(flag))])));
            }
            if let Some(name) = action_name(entry) {
                enabled.insert(name, flag);
            }
        }
        DbusMenu::items_properties_updated(menu.signal_emitter(), updated, Vec::new()).await?;
        GtkActions::changed(
            actions.signal_emitter(),
            Vec::new(),
            enabled,
            PropMap::new(),
            HashMap::new(),
        )
        .await?;
        previous = current;
    }
    Ok(())
}

/// 已啟動的 D-Bus 選單服務。
pub struct DbusMenuHandle {
    register_tx: Option<Sender<u32>>,
    /// 選單服務連線的唯一名稱；連上 session bus 後由服務執行緒填入。
    bus_name: Arc<OnceLock<String>>,
    disabled: watch::Sender<HashSet<Command>>,
    _thread: std::thread::JoinHandle<Result<(), String>>,
}

impl DbusMenuHandle {
    /// 還在等待視窗 ID 來註冊。
    pub fn pending(&self) -> bool {
        self.register_tx.is_some()
    }

    /// 告知 X11 視窗 ID；服務會在選單所在的連線上向桌面環境註冊，只會送出一次。
    pub fn register_window(&mut self, window: u32) {
        if let Some(tx) = self.register_tx.take() {
            let _ = tx.send(window);
        }
    }

    /// 更新目前不能執行的指令；內容相同時不通知桌面環境。
    pub fn set_disabled(&self, disabled: HashSet<Command>) {
        self.disabled.send_if_modified(|current| {
            let changed = *current != disabled;
            *current = disabled;
            changed
        });
    }

    /// 服務連線的唯一名稱；尚未連上 session bus 時回傳 `None`。
    pub fn bus_name(&self) -> Option<&str> {
        self.bus_name.get().map(String::as_str)
    }

    /// 放棄註冊，或註冊已由呼叫端自行完成（Wayland）。
    pub fn give_up(&mut self) {
        self.register_tx = None;
    }
}

/// 向全域選單註冊服務登記視窗。
///
/// 必須由服務選單的同一條連線送出：註冊服務是以訊息的發送者作為選單所在的 bus 名稱。
/// 沒有註冊服務（多數桌面）時會失敗，這是正常情況。
async fn register_window(connection: &zbus::Connection, window: u32) -> zbus::Result<()> {
    let path = zbus::ObjectPath::try_from(MENU_PATH)?;
    connection
        .call_method(
            Some(REGISTRAR_NAME),
            REGISTRAR_PATH,
            Some(REGISTRAR_NAME),
            "RegisterWindow",
            &(window, path),
        )
        .await?;
    Ok(())
}

/// 啟動 D-Bus 匯出服務（在背景執行緒的 tokio runtime 中執行）。
///
/// 回傳的控制代碼可用來在取得 X11 視窗 ID 後註冊全域選單；
/// 服務執行緒結束時代表服務已停止，錯誤以 `Result` 回報。
pub fn start(sink: EventSink) -> DbusMenuHandle {
    let (register_tx, register_rx) = std::sync::mpsc::channel::<u32>();
    let bus_name = Arc::new(OnceLock::new());
    let thread_bus_name = bus_name.clone();
    let (disabled_tx, disabled_rx) = watch::channel(HashSet::new());
    let thread = std::thread::Builder::new()
        .name("rscommander-dbus-menu".to_string())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|err| err.to_string())?;
            runtime.block_on(async move {
                let connection = zbus::connection::Builder::session()
                    .name(BUS_NAME)
                    .serve_at(
                        MENU_PATH,
                        DbusMenu {
                            items: build_items(),
                            sink: sink.clone(),
                            disabled: disabled_rx.clone(),
                        },
                    )
                    .serve_at(GMENU_PATH, GtkMenu::new())
                    .serve_at(APP_PATH, GtkActions::new(sink.clone(), disabled_rx.clone()))
                    .build()
                    .await
                    .map_err(|err| err.to_string())?;
                let unique = connection
                    .unique_name()
                    .map(|name| name.to_string())
                    .unwrap_or_default();
                tokio::spawn(notify_enabled_changes(connection.clone(), disabled_rx));
                // Wayland 的註冊在 UI 執行緒進行，要把服務名稱交回去並喚醒畫面。
                let _ = thread_bus_name.set(unique.clone());
                sink.wake();
                // 等待主視窗回報 X11 視窗 ID，然後註冊；之後保持連線直到程序結束。
                loop {
                    match register_rx.try_recv() {
                        Ok(window) => {
                            let _ = crate::menu_x11::set_properties(
                                window,
                                &crate::menu_x11::window_properties(&unique),
                            );
                            let _ = register_window(&connection, window).await;
                        }
                        Err(std::sync::mpsc::TryRecvError::Empty) => {
                            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                        }
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => break,
                    }
                }
                let _ = connection.closed().await;
                Ok(())
            })
        })
        .expect("failed to spawn D-Bus menu thread");
    DbusMenuHandle {
        register_tx: Some(register_tx),
        bus_name,
        disabled: disabled_tx,
        _thread: thread,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::Type;

    fn menu() -> DbusMenu {
        DbusMenu {
            items: build_items(),
            sink: EventSink::new(std::sync::mpsc::channel().0, None),
            disabled: watch::channel(HashSet::new()).1,
        }
    }

    fn gtk_actions(sink: EventSink) -> GtkActions {
        GtkActions::new(sink, watch::channel(HashSet::new()).1)
    }

    #[test]
    fn disabled_commands_are_reported_by_both_menu_interfaces() {
        let (tx, rx) = watch::channel(HashSet::new());
        let sink = EventSink::new(std::sync::mpsc::channel().0, None);
        let menu = DbusMenu {
            items: build_items(),
            sink: sink.clone(),
            disabled: rx.clone(),
        };
        let actions = GtkActions::new(sink, rx);
        tx.send(HashSet::from([Command::Delete])).unwrap();
        for (cmd, expected) in [(Command::Delete, false), (Command::Refresh, true)] {
            let entry = MenuEntry::Command(cmd);
            let item = menu.items.iter().find(|i| i.entry == Some(entry)).unwrap();
            let value = menu.get_property(item.id, "enabled".into()).unwrap();
            assert_eq!(bool::try_from(value).unwrap(), expected, "{cmd:?}");
            let name = action_name(entry).unwrap();
            assert_eq!(actions.describe(name).unwrap().0, expected, "{cmd:?}");
        }
    }

    #[test]
    fn signals_match_protocol_signatures() {
        // ItemsPropertiesUpdated(a(ia{sv}), a(ias))
        assert_eq!(
            <Vec<(i32, PropMap)> as Type>::SIGNATURE.to_string(),
            "a(ia{sv})"
        );
        assert_eq!(
            <Vec<(i32, Vec<String>)> as Type>::SIGNATURE.to_string(),
            "a(ias)"
        );
        // Changed(as, a{sb}, a{sv}, a{s(bgav)})
        assert_eq!(
            <HashMap<String, bool> as Type>::SIGNATURE.to_string(),
            "a{sb}"
        );
        assert_eq!(
            <HashMap<String, ActionDescription> as Type>::SIGNATURE.to_string(),
            "a{s(bgav)}"
        );
    }

    #[test]
    fn get_layout_reply_matches_dbusmenu_signature() {
        // com.canonical.dbusmenu 規定：GetLayout 回傳 (u, (ia{sv}av))。
        assert_eq!(
            <LayoutReply as Type>::SIGNATURE.to_string(),
            "(u(ia{sv}av))"
        );
    }

    #[test]
    fn root_layout_lists_all_top_menus_as_children() {
        let (_, (id, _, children)) = menu().layout_reply(0, -1);
        assert_eq!(id, 0);
        assert_eq!(children.len(), TOP_MENUS.len());
    }

    #[test]
    fn depth_limits_how_deep_children_are_returned() {
        let (_, (_, _, children)) = menu().layout_reply(0, 0);
        assert!(children.is_empty());
    }

    #[test]
    fn ids_are_unique_and_parents_exist() {
        let items = build_items();
        let mut seen = std::collections::HashSet::new();
        for item in &items {
            assert!(seen.insert(item.id), "重複的選單編號 {}", item.id);
            assert!(item.parent == 0 || items.iter().any(|p| p.id == item.parent));
        }
    }

    #[test]
    fn clicking_leaf_sends_its_entry_and_submenu_sends_nothing() {
        let (tx, rx) = std::sync::mpsc::channel();
        let menu = DbusMenu {
            items: build_items(),
            sink: EventSink::new(tx, None),
            disabled: watch::channel(HashSet::new()).1,
        };
        let leaf = menu
            .items
            .iter()
            .find(|i| i.kind == ItemKind::Leaf)
            .unwrap()
            .clone();
        let submenu = menu
            .items
            .iter()
            .find(|i| i.kind == ItemKind::Submenu)
            .unwrap()
            .id;
        let data = bool_value(false);
        menu.event(submenu, "clicked".into(), data.try_clone().unwrap(), 0)
            .unwrap();
        menu.event(leaf.id, "hovered".into(), data.try_clone().unwrap(), 0)
            .unwrap();
        assert!(rx.try_recv().is_err());
        menu.event(leaf.id, "clicked".into(), data, 0).unwrap();
        assert_eq!(rx.try_recv().unwrap(), leaf.entry.unwrap());
    }

    #[test]
    fn group_properties_take_integer_ids() {
        // 規格為 GetGroupProperties(ai, as)。
        let reply = menu()
            .get_group_properties(vec![1, 2, 9999], vec![])
            .unwrap();
        assert_eq!(reply.len(), 2, "不存在的編號應被略過");
    }

    // ---- org.gtk.Menus / org.gtk.Actions ----

    #[test]
    fn gmenu_root_links_to_every_top_menu() {
        let menus = build_gmenu();
        let root = &menus[0];
        assert_eq!(root.len(), TOP_MENUS.len());
        for (i, item) in root.iter().enumerate() {
            match item {
                GItem::Submenu { menu, .. } => assert_eq!(*menu as usize, i + 1),
                other => panic!("根選單只能有子選單：{other:?}"),
            }
        }
    }

    #[test]
    fn gmenu_links_point_to_existing_menus_exactly_once() {
        let menus = build_gmenu();
        let mut referenced = vec![0usize; menus.len()];
        for items in &menus {
            for item in items {
                if let GItem::Submenu { menu, .. } | GItem::Section { menu } = item {
                    assert!(
                        (*menu as usize) < menus.len(),
                        "連結指向不存在的選單 {menu}"
                    );
                    referenced[*menu as usize] += 1;
                }
            }
        }
        assert_eq!(referenced[0], 0, "根選單不應被連結");
        assert!(
            referenced[1..].iter().all(|n| *n == 1),
            "每個選單必須剛好被連結一次"
        );
    }

    #[test]
    fn gmenu_leaves_match_menu_tree_and_have_matching_actions() {
        let menus = build_gmenu();
        let leaves: Vec<&String> = menus
            .iter()
            .flatten()
            .filter_map(|item| match item {
                GItem::Leaf { action, .. } => Some(action),
                _ => None,
            })
            .collect();
        let mut expected = 0;
        visit_entries(|entry| {
            if !entry.is_separator() {
                expected += 1;
            }
        });
        assert_eq!(leaves.len(), expected);

        let actions = gtk_actions(EventSink::new(std::sync::mpsc::channel().0, None)).list();
        for action in leaves {
            let bare = action.strip_prefix("app.").expect("動作需以 app. 開頭");
            assert!(
                actions.iter().any(|name| name == bare),
                "{action} 沒有對應動作"
            );
        }
    }

    #[test]
    fn action_names_are_unique() {
        let mut names = gtk_actions(EventSink::new(std::sync::mpsc::channel().0, None)).list();
        let total = names.len();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), total);
    }

    #[test]
    fn separators_become_sections() {
        let menus = build_gmenu();
        // 檔案選單有 5 組（以 4 條分隔線隔開）。
        let sections = menus[1]
            .iter()
            .filter(|i| matches!(i, GItem::Section { .. }))
            .count();
        let separators = TOP_MENUS[0]
            .entries
            .iter()
            .filter(|e| e.is_separator())
            .count();
        assert_eq!(sections, separators + 1);
    }

    #[test]
    fn menu_links_use_uu_signature() {
        assert_eq!(link_value(3).value_signature().to_string(), "(uu)");
    }

    #[test]
    fn start_returns_every_menu_for_group_zero_only() {
        let gtk = GtkMenu::new();
        assert_eq!(gtk.groups(&[0]).len(), gtk.menus.len());
        assert!(gtk.groups(&[1]).is_empty());
        assert!(gtk.groups(&[]).is_empty());
    }

    #[test]
    fn start_reply_matches_gtk_menus_signature() {
        // org.gtk.Menus.Start 回傳 a(uuaa{sv})。
        assert_eq!(
            <Vec<GtkMenuGroup> as Type>::SIGNATURE.to_string(),
            "a(uuaa{sv})"
        );
    }

    #[test]
    fn activating_an_action_sends_its_entry() {
        let (tx, rx) = std::sync::mpsc::channel();
        let actions = gtk_actions(EventSink::new(tx, None));
        let name = action_name(MenuEntry::Command(crate::keymap::Command::Refresh)).unwrap();
        actions.activate(name, vec![], PropMap::new()).unwrap();
        assert_eq!(
            rx.try_recv().unwrap(),
            MenuEntry::Command(crate::keymap::Command::Refresh)
        );
        assert!(
            actions
                .activate("nope".into(), vec![], PropMap::new())
                .is_err()
        );
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn describe_reports_enabled_parameterless_actions() {
        let actions = gtk_actions(EventSink::new(std::sync::mpsc::channel().0, None));
        let name = actions.list().remove(0);
        let (enabled, signature, state) = actions.describe(name).unwrap();
        assert!(enabled);
        assert_eq!(signature.to_string(), "");
        assert!(state.is_empty());
        assert!(actions.describe("nope".into()).is_err());
        assert_eq!(actions.describe_all().len(), actions.list().len());
    }

    #[test]
    fn sending_an_event_wakes_the_ui() {
        let woken = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = woken.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let sink = EventSink::new(
            tx,
            Some(std::sync::Arc::new(move || {
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            })),
        );
        let actions = gtk_actions(sink);
        let name = actions.list().remove(0);
        actions.activate(name, vec![], PropMap::new()).unwrap();
        assert!(rx.try_recv().is_ok());
        assert_eq!(woken.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    fn handle() -> (DbusMenuHandle, std::sync::mpsc::Receiver<u32>) {
        let (tx, rx) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(|| Ok(()));
        (
            DbusMenuHandle {
                register_tx: Some(tx),
                bus_name: Arc::default(),
                disabled: watch::channel(HashSet::new()).0,
                _thread: thread,
            },
            rx,
        )
    }

    #[test]
    fn handle_registers_window_only_once() {
        let (mut handle, rx) = handle();
        assert!(handle.pending());
        handle.register_window(10);
        handle.register_window(11);
        assert!(!handle.pending());
        assert_eq!(rx.try_recv(), Ok(10));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn bus_name_is_available_only_after_the_service_connects() {
        let (handle, _rx) = handle();
        assert_eq!(handle.bus_name(), None);
        handle.bus_name.set(":1.7".to_string()).unwrap();
        assert_eq!(handle.bus_name(), Some(":1.7"));
    }

    #[test]
    fn giving_up_drops_the_registration() {
        let (mut handle, rx) = handle();
        handle.give_up();
        assert!(!handle.pending());
        handle.register_window(10);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn registrar_call_uses_a_valid_menu_object_path() {
        assert!(zbus::ObjectPath::try_from(MENU_PATH).is_ok());
        assert!(zbus::names::BusName::try_from(REGISTRAR_NAME).is_ok());
        assert!(zbus::ObjectPath::try_from(REGISTRAR_PATH).is_ok());
    }
}
