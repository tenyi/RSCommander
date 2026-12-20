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

use std::collections::HashMap;
use std::sync::mpsc::Sender;

use zbus::zvariant::{OwnedValue, Value};

use crate::menu::{MenuEntry, TOP_MENUS};

/// dbusmenu 的屬性表。
type PropMap = HashMap<String, OwnedValue>;
/// dbusmenu 的版面節點：(id, 屬性, 子節點)；子節點是以 variant 包裝的同型別節點。
type LayoutNode = (i32, PropMap, Vec<OwnedValue>);
/// dbusmenu `GetLayout` 的回傳：(revision, 版面節點)，簽章 `(u(ia{sv}av))`。
type LayoutReply = (u32, LayoutNode);
/// org.gtk.Menus `Start` 的回傳：(group, menu id, 項目屬性列表)。
type GtkMenuGroup = (u32, u32, Vec<PropMap>);

/// dbusmenu 選單的物件路徑（與 libdbusmenu 慣例相同）。
pub const MENU_PATH: &str = "/MenuBar";
/// GTK 風格 GMenuModel 的物件路徑。
pub const GMENU_PATH: &str = "/org/rscommander/MenuBar";
/// 應用程式在 session bus 上的名稱。
pub const BUS_NAME: &str = "org.rscommander.RSCommander";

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
fn props(entries: Vec<(&str, OwnedValue)>) -> HashMap<String, OwnedValue> {
    entries
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect()
}

/// 產生字串屬性值。
fn str_value(text: &str) -> OwnedValue {
    Value::new(text.to_string())
        .try_to_owned()
        .unwrap_or_else(|_| Value::new("").try_to_owned().unwrap())
}

/// 產生布林屬性值。
fn bool_value(flag: bool) -> OwnedValue {
    Value::new(flag)
        .try_to_owned()
        .unwrap_or_else(|_| Value::new(false).try_to_owned().unwrap())
}

/// 產生整數陣列屬性值（子項編號）。
fn ids_value(ids: &[i32]) -> OwnedValue {
    Value::new(ids.to_vec())
        .try_to_owned()
        .unwrap_or_else(|_| Value::new(Vec::<i32>::new()).try_to_owned().unwrap())
}

/// `com.canonical.dbusmenu` 介面實作。
pub struct DbusMenu {
    items: Vec<Item>,
    tx: Sender<MenuEntry>,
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
                if let Ok(value) = Value::new(self.node(child, depth - 1).clone()).try_to_owned() {
                    children.push(value);
                }
            }
        }
        (id, attributes, children)
    }

    /// 單一節點本身的屬性（不含子節點）。
    fn layout(&self, id: i32, _depth: i32) -> (i32, HashMap<String, OwnedValue>) {
        let Some(item) = self.find(id) else {
            return (0, props(vec![("children-display", str_value("submenu"))]));
        };
        let mut entries: Vec<(&str, OwnedValue)> = vec![
            ("label", str_value(item.label)),
            ("visible", bool_value(true)),
            ("enabled", bool_value(true)),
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
    fn get_property(&self, id: i32, name: String) -> zbus::fdo::Result<OwnedValue> {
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
        _data: OwnedValue,
        _timestamp: u32,
    ) -> zbus::fdo::Result<()> {
        if event_id != "clicked" {
            return Ok(());
        }
        if let Some(item) = self.find(id)
            && let Some(entry) = item.entry
        {
            let _ = self.tx.send(entry);
        }
        Ok(())
    }

    /// 選單即將顯示；本選單內容固定，回傳 false 表示不需重新取得。
    #[zbus(name = "AboutToShow")]
    fn about_to_show(&self, _id: i32) -> zbus::fdo::Result<bool> {
        Ok(false)
    }
}

/// `org.gtk.Menus` 介面實作（GMenuModel over D-Bus）。
pub struct GtkMenu {
    items: Vec<Item>,
}

impl GtkMenu {
    /// 產生 GTK 風格的項目字典：一般屬性 + 以 `:` 開頭的連結（`:submenu`）。
    fn gmenu_item(&self, item: &Item, group: u32, menu_id: u32) -> HashMap<String, OwnedValue> {
        let mut entries: Vec<(&str, OwnedValue)> = vec![("label", str_value(item.label))];
        match item.kind {
            ItemKind::Separator => {
                entries.push(("type", str_value("separator")));
            }
            ItemKind::Submenu => {
                entries.push((":submenu", ids_value(&[group as i32, menu_id as i32])));
            }
            ItemKind::Leaf => {
                entries.push(("action", str_value("rscommander.menu")));
                entries.push(("target", ids_value(&[item.id])));
            }
        }
        props(entries)
    }
}

#[zbus::interface(name = "org.gtk.Menus")]
impl GtkMenu {
    /// 訂閱選單群組並回傳選單內容。
    #[zbus(name = "Start")]
    fn start(
        &self,
        groups: Vec<u32>,
    ) -> zbus::fdo::Result<Vec<GtkMenuGroup>> {
        let group = groups.first().copied().unwrap_or(0);
        let mut out = Vec::new();
        for (index, _menu) in TOP_MENUS.iter().enumerate() {
            let menu_id = index as u32 + 1;
            let mut children = Vec::new();
            for item in self
                .items
                .iter()
                .filter(|i| i.parent == menu_id as i32 && i.kind != ItemKind::Separator)
            {
                children.push(self.gmenu_item(item, group, menu_id));
            }
            out.push((group, menu_id, children));
        }
        Ok(out)
    }

    /// 取消訂閱選單群組。
    #[zbus(name = "End")]
    fn end(&self, _groups: Vec<u32>) -> zbus::fdo::Result<()> {
        Ok(())
    }
}

/// 啟動 D-Bus 匯出服務（在背景執行緒的 tokio runtime 中執行）。
///
/// 回傳的 `JoinHandle` 結束時表示服務已停止；錯誤以 `Result` 回報。
pub fn start(tx: Sender<MenuEntry>) -> std::thread::JoinHandle<Result<(), String>> {
    std::thread::Builder::new()
        .name("rscommander-dbus-menu".to_string())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|err| err.to_string())?;
            runtime.block_on(async move {
                let connection = zbus::connection::Builder::session()
                    .map_err(|err| err.to_string())?
                    .name(BUS_NAME)
                    .map_err(|err| err.to_string())?
                    .serve_at(
                        MENU_PATH,
                        DbusMenu {
                            items: build_items(),
                            tx: tx.clone(),
                        },
                    )
                    .map_err(|err| err.to_string())?
                    .serve_at(
                        GMENU_PATH,
                        GtkMenu {
                            items: build_items(),
                        },
                    )
                    .map_err(|err| err.to_string())?
                    .build()
                    .await
                    .map_err(|err| err.to_string())?;
                // 保持連線直到程序結束。
                let _ = connection.closed().await;
                Ok(())
            })
        })
        .expect("failed to spawn D-Bus menu thread")
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::zvariant::Type;

    fn menu() -> DbusMenu {
        DbusMenu {
            items: build_items(),
            tx: std::sync::mpsc::channel().0,
        }
    }

    #[test]
    fn get_layout_reply_matches_dbusmenu_signature() {
        // com.canonical.dbusmenu 規定：GetLayout 回傳 (u, (ia{sv}av))。
        assert_eq!(<LayoutReply as Type>::SIGNATURE.to_string(), "(u(ia{sv}av))");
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
            tx,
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
        let reply = menu().get_group_properties(vec![1, 2, 9999], vec![]).unwrap();
        assert_eq!(reply.len(), 2, "不存在的編號應被略過");
    }
}
