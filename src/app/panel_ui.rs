//! 單一檔案面板的繪製：分頁列、路徑列、檔案清單（表格或縮圖）與狀態列。
//!
//! 繪製時只收集互動結果，全部畫完後才由 `App::panel_ui` 依序套用。

use std::path::{Component, Path, PathBuf};

use eframe::egui::{self, Align, Color32, Key, Layout, RichText, Stroke, TextStyle, Vec2};
use egui_extras::{Column, TableBuilder, TableRow};

use super::{
    Action, App, FileDragPayload, InlineRenameEvent, InlineRenameState, LEFT, TabDragPayload,
    ThumbnailCache, accent_blue, error_red, inline_rename_select_len, text_gray,
};
use crate::context_menu::{
    BackgroundMenuContext, ContextMenuAction, EntryMenuContext, PathMenuContext, TabMenuContext,
    render_background_menu, render_entry_menu, render_path_menu, render_tab_menu,
};
use crate::core::archive::is_archive_file;
use crate::core::checksum::is_checksum_file;
use crate::core::config::{ColumnKind, MAX_COL_WIDTH, MIN_COL_WIDTH, ViewMode};
use crate::core::entry::{EntryKind, FileEntry};
use crate::core::format::{
    format_attributes, format_datetime_with, format_size, format_size_short, format_size_with,
};
use crate::core::listing::{SortColumn, SortOrder};
use crate::core::platform::{DriveInfo, path_key, strip_extended_prefix};
use crate::core::split::is_combinable_file;
use crate::icons::{Icon, IconSet, icon_for_extension};
use crate::keymap::{Command, Keymap};
use crate::lister::is_image_extension;
use crate::panel::{Panel, Tab};
use crate::settings_ui::AppPrefs;
use crate::skin::{self, Tone};

/// 檔案列表的圖示大小（列高改由 `RowDensity::row_height` 控制）。
const ROW_ICON_SIZE: f32 = 20.0;

/// Name 欄的最小寬度。
const MIN_NAME_WIDTH: f32 = 120.0;

fn sort_header_label(
    label: &str,
    column: SortColumn,
    current: SortColumn,
    order: SortOrder,
) -> String {
    if column == current {
        match order {
            SortOrder::Ascending => format!("{label} ^"),
            SortOrder::Descending => format!("{label} v"),
        }
    } else {
        label.to_string()
    }
}

/// 麵包屑區段的點擊導覽目標。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum BreadcrumbTarget {
    Fs(PathBuf),
    Archive {
        zip_path: PathBuf,
        inner_dir: String,
    },
    Remote(String),
}

/// 路徑列中的單一麵包屑區段。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BreadcrumbSegment {
    pub(crate) label: String,
    pub(crate) target: BreadcrumbTarget,
}

/// 將本機路徑拆解為層級麵包屑區段（跨平台處理 Windows 磁碟機／UNC 與 Unix `/`）。
fn fs_breadcrumb_segments(path: &Path) -> Vec<BreadcrumbSegment> {
    let cleaned = PathBuf::from(strip_extended_prefix(&path.to_string_lossy()));
    let mut out: Vec<BreadcrumbSegment> = Vec::new();
    let mut acc = PathBuf::new();
    let mut pending_prefix: Option<String> = None;

    for comp in cleaned.components() {
        match comp {
            Component::Prefix(prefix) => {
                acc.push(prefix.as_os_str());
                pending_prefix = Some(prefix.as_os_str().to_string_lossy().into_owned());
            }
            Component::RootDir => {
                acc.push(comp.as_os_str());
                let label = if let Some(prefix) = pending_prefix.take() {
                    format!("{prefix}\\")
                } else {
                    "/".to_string()
                };
                out.push(BreadcrumbSegment {
                    label,
                    target: BreadcrumbTarget::Fs(acc.clone()),
                });
            }
            Component::Normal(part) => {
                if let Some(prefix) = pending_prefix.take() {
                    out.push(BreadcrumbSegment {
                        label: prefix,
                        target: BreadcrumbTarget::Fs(acc.clone()),
                    });
                }
                acc.push(part);
                out.push(BreadcrumbSegment {
                    label: part.to_string_lossy().into_owned(),
                    target: BreadcrumbTarget::Fs(acc.clone()),
                });
            }
            Component::CurDir | Component::ParentDir => {}
        }
    }
    if let Some(prefix) = pending_prefix.take() {
        out.push(BreadcrumbSegment {
            label: prefix,
            target: BreadcrumbTarget::Fs(acc),
        });
    }
    out
}

/// 依分頁目前位置（本機、封存檔、遠端或搜尋結果）產生麵包屑區段清單。
pub(crate) fn breadcrumb_segments(tab: &Tab) -> Vec<BreadcrumbSegment> {
    if let Some(feed) = &tab.search_feed {
        return fs_breadcrumb_segments(&feed.root);
    }
    if let Some(rem) = &tab.remote {
        let mut out = vec![BreadcrumbSegment {
            label: rem.endpoint.clone(),
            target: BreadcrumbTarget::Remote("/".to_string()),
        }];
        let mut acc = String::new();
        for part in rem.remote_dir.split('/').filter(|s| !s.is_empty()) {
            acc.push('/');
            acc.push_str(part);
            out.push(BreadcrumbSegment {
                label: part.to_string(),
                target: BreadcrumbTarget::Remote(acc.clone()),
            });
        }
        return out;
    }
    if let Some(arch) = &tab.archive {
        let mut out = arch
            .zip_path
            .parent()
            .map(fs_breadcrumb_segments)
            .unwrap_or_default();
        let zip_name = arch
            .zip_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "archive".to_string());
        out.push(BreadcrumbSegment {
            label: zip_name,
            target: BreadcrumbTarget::Archive {
                zip_path: arch.zip_path.clone(),
                inner_dir: String::new(),
            },
        });
        let mut acc = String::new();
        for part in arch.inner_dir.split('/').filter(|s| !s.is_empty()) {
            acc.push_str(part);
            acc.push('/');
            out.push(BreadcrumbSegment {
                label: part.to_string(),
                target: BreadcrumbTarget::Archive {
                    zip_path: arch.zip_path.clone(),
                    inner_dir: acc.clone(),
                },
            });
        }
        return out;
    }
    fs_breadcrumb_segments(&tab.path)
}

/// 繪製單一面板時各區塊共用的唯讀資訊。
#[derive(Clone, Copy)]
struct PanelView<'a> {
    panel_idx: usize,
    active_index: usize,
    view_mode: ViewMode,
    icons: &'a IconSet,
    keymap: &'a Keymap,
    prefs: &'a AppPrefs,
}

/// 繪製面板時收集的互動結果，全部畫完後再由 `panel_ui` 依序套用。
#[derive(Default)]
struct PanelOutput {
    actions: Vec<Action>,
    menu_actions: Vec<ContextMenuAction>,
    inline_event: Option<InlineRenameEvent>,
    inline_drawn: bool,
    /// 本幀拖曳或雙擊分隔線得到的新欄寬。
    col_resizes: Vec<(ColumnKind, f32)>,
    /// 欄寬調整已結束，應寫入設定檔。
    col_resize_done: bool,
}

/// 分頁列：切換、關閉、新增與拖放分頁。
fn render_tab_bar(ui: &mut egui::Ui, view: PanelView<'_>, panel: &Panel, out: &mut PanelOutput) {
    let PanelView {
        panel_idx,
        active_index,
        icons,
        keymap,
        prefs,
        ..
    } = view;
    let PanelOutput {
        actions,
        menu_actions,
        ..
    } = out;
    let close_tab_hint = keymap.hint(Command::CloseTab);
    let new_tab_hint = keymap.hint(Command::NewTab);
    let bar = ui.horizontal_wrapped(|ui| {
        let tab_count = panel.tabs.len();
        let can_reopen_closed = panel.can_reopen_closed_tab();
        for (idx, tab) in panel.tabs.iter().enumerate() {
            let mut title = tab.tab_title();
            if tab.locked {
                title.insert(0, '*');
            }
            if !tab.filter.is_empty() {
                title.push_str(" [*]");
            }
            let tone = if idx == active_index {
                Tone::Blue
            } else {
                Tone::Silver
            };
            let tab_icon = if tab.is_remote() {
                Icon::Remote
            } else {
                Icon::Folder
            };
            let (tab_resp, close) = skin::tab_button(
                ui,
                icons,
                tab_icon,
                &title,
                tone,
                prefs.show_tab_close && tab_count > 1 && !tab.locked,
                &close_tab_hint,
            );
            let tab_resp = tab_resp.interact(egui::Sense::drag());
            if tab_resp.drag_started_by(egui::PointerButton::Primary) {
                tab_resp.dnd_set_drag_payload(TabDragPayload {
                    panel: panel_idx,
                    idx,
                });
            }
            if tab_resp.dnd_hover_payload::<TabDragPayload>().is_some() {
                // 游標在分頁右半邊時插入到右側，並畫出插入線。
                let rect = tab_resp.rect;
                let after = ui
                    .ctx()
                    .pointer_latest_pos()
                    .is_some_and(|p| p.x > rect.center().x);
                let gap = ui.spacing().item_spacing.x * 0.5;
                let x = if after {
                    rect.right() + gap
                } else {
                    rect.left() - gap
                };
                ui.painter().vline(
                    x,
                    rect.y_range(),
                    egui::Stroke::new(2.0, ui.visuals().selection.stroke.color),
                );
                if let Some(from) = tab_resp.dnd_release_payload::<TabDragPayload>() {
                    actions.push(Action::MoveTab {
                        from: *from,
                        to_panel: panel_idx,
                        to_idx: idx + usize::from(after),
                    });
                }
            }
            if tab_resp.dnd_hover_payload::<FileDragPayload>().is_some()
                && !tab.is_archive()
                && !tab.is_remote()
            {
                ui.painter().rect_stroke(
                    tab_resp.rect,
                    3.0,
                    egui::Stroke::new(2.0, accent_blue()),
                    egui::StrokeKind::Inside,
                );
                if let Some(payload) = tab_resp.dnd_release_payload::<FileDragPayload>() {
                    let is_move = ui.input(|i| i.modifiers.shift);
                    actions.push(Action::DropFiles {
                        target_panel: panel_idx,
                        sources: payload.paths.clone(),
                        dest_dir: tab.path.clone(),
                        is_move,
                    });
                }
            }
            if close || (tab_resp.middle_clicked() && !tab_resp.dragged()) {
                actions.push(Action::CloseTab {
                    panel: panel_idx,
                    idx,
                });
            } else if tab_resp.clicked() {
                actions.push(Action::ActivateTab {
                    panel: panel_idx,
                    idx,
                });
            }
            if tab_resp.secondary_clicked() {
                actions.push(Action::ActivatePanel(panel_idx));
            }
            tab_resp.context_menu(|ui| {
                if let Some(act) = render_tab_menu(
                    ui,
                    icons,
                    keymap,
                    TabMenuContext {
                        panel: panel_idx,
                        idx,
                        tab_count,
                        is_locked: tab.locked,
                        can_reopen_closed,
                    },
                ) {
                    menu_actions.push(act);
                }
            });
        }
        if skin::small_button(ui, "+")
            .on_hover_text(&new_tab_hint)
            .clicked()
        {
            actions.push(Action::NewTab {
                panel: panel_idx,
                activate: true,
            });
        }
    });
    // 放在分頁列空白處：移到最後。response 的範圍只包到內容，需延伸到面板右緣。
    let mut bar_rect = bar.response.rect;
    bar_rect.set_right(ui.max_rect().right());
    if ui.rect_contains_pointer(bar_rect)
        && ui.input(|i| i.pointer.any_released())
        && let Some(from) = egui::DragAndDrop::take_payload::<TabDragPayload>(ui.ctx())
    {
        actions.push(Action::MoveTab {
            from: *from,
            to_panel: panel_idx,
            to_idx: panel.tabs.len(),
        });
    }
}

/// 磁碟機按鈕的圖示與短名稱。
fn drive_label(drive: &DriveInfo) -> (Icon, String) {
    if std::env::home_dir().as_deref() == Some(Path::new(&drive.root)) {
        return (Icon::Folder, tr!("Home").to_string());
    }
    let trimmed = drive.root.trim_end_matches(['\\', '/']);
    let fallback = if trimmed.is_empty() { "/" } else { trimmed };
    // 掛載點只顯示最後一段名稱（例如 /Volumes/USB -> USB）；
    // Linux GVFS SMB 掛載則精簡為 `server/share`。
    let last = fallback
        .rsplit(['/', '\\'])
        .find(|s| !s.is_empty())
        .unwrap_or(fallback);
    let label = crate::core::smb_native::parse_gvfs_smb_dirname(last)
        .map_or_else(|| last.to_string(), |g| format!("{}/{}", g.server, g.share));
    (Icon::Drive, label)
}

/// `path` 所在的磁碟機；掛載點可能巢狀，取最長的根目錄。
pub(super) fn current_drive<'a>(drives: &'a [DriveInfo], path: &Path) -> Option<&'a DriveInfo> {
    let key = path_key(path);
    drives
        .iter()
        .filter(|d| Path::new(&key).starts_with(path_key(Path::new(&d.root))))
        .max_by_key(|d| d.root.len())
}

/// 顯示目前磁碟機的下拉按鈕；回傳選取的根目錄。
fn render_drive_menu(
    ui: &mut egui::Ui,
    view: PanelView<'_>,
    tab: &Tab,
    drives: &[DriveInfo],
) -> Option<PathBuf> {
    let current = if tab.is_remote() {
        None
    } else {
        current_drive(drives, &tab.path)
    };
    let (icon, label) =
        current.map_or_else(|| (Icon::Drive, tr!("Drives").to_string()), drive_label);
    let hint = view.keymap.hint(if view.panel_idx == LEFT {
        Command::DrivesLeft
    } else {
        Command::DrivesRight
    });
    // 結尾空白留給下拉箭頭。
    let text = format!("{label}    ");
    let button = skin::bar_button(ui, view.icons, Some(icon), &text, Tone::Silver, &hint)
        .on_hover_text(&hint);
    let center = button.rect.right_center() - Vec2::new(13.0, 0.0);
    ui.painter().add(egui::Shape::convex_polygon(
        vec![
            center + Vec2::new(-4.0, -2.0),
            center + Vec2::new(4.0, -2.0),
            center + Vec2::new(0.0, 3.0),
        ],
        ui.visuals().text_color(),
        Stroke::NONE,
    ));
    let mut picked = None;
    egui::Popup::menu(&button).show(|ui| {
        if drives.is_empty() {
            ui.label(tr!("No drives were found."));
        }
        for drive in drives {
            let (icon, _) = drive_label(drive);
            let text = format!("{} ({})", drive.root, drive.kind);
            let item = egui::Button::image_and_text(view.icons.image(icon, 16.0), text)
                .selected(current.is_some_and(|c| c.root == drive.root));
            if ui.add(item).clicked() {
                picked = Some(PathBuf::from(&drive.root));
                ui.close();
            }
        }
    });
    picked
}

/// 路徑列：上一層、磁碟機按鈕或下拉選單、麵包屑／路徑輸入框與檢視模式。
#[allow(clippy::too_many_arguments)]
fn render_path_bar(
    ui: &mut egui::Ui,
    view: PanelView<'_>,
    tab: &mut Tab,
    drives: &[DriveInfo],
    editing_this_path: bool,
    focus_this_path: bool,
    out: &mut PanelOutput,
) {
    let PanelView {
        panel_idx,
        view_mode,
        icons,
        keymap,
        prefs,
        ..
    } = view;
    let PanelOutput {
        actions,
        menu_actions,
        ..
    } = out;
    let hotlist_hint = keymap.hint(Command::DirectoryHotlist);
    let view_mode_tip = match view_mode {
        ViewMode::Full => tr!("View mode: Full (click to switch)"),
        ViewMode::Brief => tr!("View mode: Brief (click to switch)"),
        ViewMode::Thumbnails => tr!("View mode: Thumbnails (click to switch)"),
    };
    ui.horizontal_wrapped(|ui| {
        if skin::bar_button(
            ui,
            icons,
            Some(Icon::Parent),
            tr!("Up"),
            Tone::Silver,
            tr!("Up"),
        )
        .on_hover_text(tr!("Up (Backspace)"))
        .clicked()
        {
            actions.push(Action::GoUp { panel: panel_idx });
        }
        if prefs.show_drive_bar {
            for drive in drives {
                let (icon, label) = drive_label(drive);
                if skin::bar_button(ui, icons, Some(icon), &label, Tone::Silver, &label)
                    .on_hover_text(format!("{} ({})", drive.root, drive.kind))
                    .clicked()
                {
                    actions.push(Action::SwitchDrive {
                        panel: panel_idx,
                        root: PathBuf::from(&drive.root),
                    });
                }
            }
        } else if let Some(root) = render_drive_menu(ui, view, tab, drives) {
            actions.push(Action::SwitchDrive {
                panel: panel_idx,
                root,
            });
        }
        if tab.in_comparison() {
            ui.label(
                RichText::new(tr!("Comparison:"))
                    .strong()
                    .color(error_red()),
            )
            .on_hover_text(tr!("Identical files are hidden. Press F2 to restore."));
        }
        let is_remote_tab = tab.is_remote();
        let reserve = if is_remote_tab { 152.0 } else { 66.0 };
        // 換行 layout 的 `available_width` 是整列寬度，不是這一列剩下的寬度。
        if ui.available_size_before_wrap().x - reserve < 120.0 {
            ui.end_row();
        }
        let avail = (ui.available_size_before_wrap().x - reserve).max(90.0);
        let in_archive_path = tab.is_archive();
        if editing_this_path {
            let path_edit_id = ui.make_persistent_id(("path_bar_edit", panel_idx));
            let resp = skin::field_sized(
                ui,
                [avail, 21.0],
                egui::TextEdit::singleline(&mut tab.path_input)
                    .id(path_edit_id)
                    .font(TextStyle::Monospace)
                    .hint_text(tr!("Path - press Enter to go")),
            );
            if focus_this_path {
                resp.request_focus();
                if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), path_edit_id) {
                    let len = tab.path_input.chars().count();
                    state
                        .cursor
                        .set_char_range(Some(egui::text::CCursorRange::two(
                            egui::text::CCursor::new(0),
                            egui::text::CCursor::new(len),
                        )));
                    state.store(ui.ctx(), path_edit_id);
                }
            }
            if resp.clicked() || resp.has_focus() || resp.secondary_clicked() {
                actions.push(Action::ActivatePanel(panel_idx));
            }
            resp.context_menu(|ui| {
                if let Some(act) = render_path_menu(
                    ui,
                    icons,
                    PathMenuContext {
                        panel: panel_idx,
                        in_archive: in_archive_path,
                    },
                ) {
                    menu_actions.push(act);
                }
            });
            if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                actions.push(Action::NavigateText {
                    panel: panel_idx,
                    text: tab.path_input.clone(),
                });
                actions.push(Action::EndPathEdit(panel_idx));
            } else if resp.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
                tab.path_input = tab.display_path();
                resp.surrender_focus();
                actions.push(Action::EndPathEdit(panel_idx));
            } else if !focus_this_path && resp.lost_focus() {
                tab.path_input = tab.display_path();
                actions.push(Action::EndPathEdit(panel_idx));
            }
        } else {
            render_breadcrumb_bar(ui, view, tab, avail, in_archive_path, actions, menu_actions);
        }
        if is_remote_tab {
            let disconnect_tip = keymap.hint(Command::RemoteDisconnect);
            if skin::bar_button(
                ui,
                icons,
                None,
                tr!("Disconnect"),
                Tone::Red,
                tr!("Disconnect"),
            )
            .on_hover_text(disconnect_tip)
            .clicked()
            {
                actions.push(Action::DisconnectRemote(panel_idx));
            }
        }
        let view_mode_a11y = format!(
            "{} ({})",
            tr!("View mode"),
            if panel_idx == LEFT { "L" } else { "R" }
        );
        if skin::bar_button(
            ui,
            icons,
            None,
            view_mode.short_badge(),
            Tone::Silver,
            &view_mode_a11y,
        )
        .on_hover_text(view_mode_tip)
        .clicked()
        {
            actions.push(Action::CycleViewMode(panel_idx));
        }
        let hotlist_a11y = format!(
            "{} ({})",
            tr!("Directory Hotlist"),
            if panel_idx == LEFT { "L" } else { "R" }
        );
        if skin::bar_button(ui, icons, None, "*", Tone::Silver, &hotlist_a11y)
            .on_hover_text(&hotlist_hint)
            .clicked()
        {
            actions.push(Action::OpenHotlist(panel_idx));
        }
    });
}

/// 麵包屑路徑列：可點擊每一層路徑直接切換目錄；點擊空白區切換成文字輸入模式。
fn render_breadcrumb_bar(
    ui: &mut egui::Ui,
    view: PanelView<'_>,
    tab: &Tab,
    avail: f32,
    in_archive_path: bool,
    actions: &mut Vec<Action>,
    menu_actions: &mut Vec<ContextMenuAction>,
) {
    let PanelView {
        panel_idx, icons, ..
    } = view;
    let display = tab.display_path();
    let (bar_rect, bar_resp) = ui.allocate_exact_size(Vec2::new(avail, 21.0), egui::Sense::click());
    bar_resp.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::GenericContainer, ui.is_enabled(), &display)
    });
    let visuals = ui.visuals();
    let bg = visuals.extreme_bg_color;
    let border = visuals.widgets.noninteractive.bg_stroke;
    let text_color = visuals.text_color();
    let hover_fill = visuals.widgets.hovered.weak_bg_fill;
    ui.painter()
        .rect(bar_rect, 3.0, bg, border, egui::StrokeKind::Inside);

    let segments = breadcrumb_segments(tab);
    let inner_rect = bar_rect.shrink2(Vec2::new(4.0, 1.0));
    let font_id = TextStyle::Monospace.resolve(ui.style());
    let sep_color = text_gray();

    // 量測各區段寬度；若放不下則省略前段中間部分（保留首段 + "..." + 尾段）。
    let seg_widths: Vec<f32> = segments
        .iter()
        .map(|seg| {
            let w = ui.fonts_mut(|f| {
                f.layout_no_wrap(seg.label.clone(), font_id.clone(), text_color)
                    .size()
                    .x
            });
            w + 8.0
        })
        .collect();
    let sep_w = 12.0_f32;
    let total_w: f32 =
        seg_widths.iter().sum::<f32>() + sep_w * seg_widths.len().saturating_sub(1) as f32;
    let mut visible_indices: Vec<Option<usize>> = Vec::new();
    if total_w <= inner_rect.width() || segments.len() <= 2 {
        for i in 0..segments.len() {
            visible_indices.push(Some(i));
        }
    } else {
        // 保留第一段、省略號與盡可能多的尾端區段。
        let ellipsis_w = 24.0 + sep_w;
        let mut used = seg_widths[0] + sep_w + ellipsis_w;
        let mut tail: Vec<usize> = Vec::new();
        for i in (1..segments.len()).rev() {
            let need = seg_widths[i] + if tail.is_empty() { 0.0 } else { sep_w };
            if used + need <= inner_rect.width() || tail.is_empty() {
                used += need;
                tail.push(i);
            } else {
                break;
            }
        }
        tail.reverse();
        visible_indices.push(Some(0));
        if tail.first().copied().unwrap_or(1) > 1 {
            visible_indices.push(None); // 省略號
        }
        for i in tail {
            visible_indices.push(Some(i));
        }
    }

    let mut segment_clicked = false;
    let mut segment_right_clicked = false;
    let mut x = inner_rect.left();
    let y_range = inner_rect.top()..=inner_rect.bottom();
    let mut child_ui = ui.new_child(egui::UiBuilder::new().max_rect(inner_rect));
    child_ui.shrink_clip_rect(inner_rect);
    for (pos, entry) in visible_indices.iter().enumerate() {
        if pos > 0 {
            let sep_rect = egui::Rect::from_x_y_ranges(x..=(x + sep_w), y_range.clone());
            child_ui.painter().text(
                sep_rect.center(),
                egui::Align2::CENTER_CENTER,
                ">",
                font_id.clone(),
                sep_color,
            );
            x += sep_w;
        }
        match *entry {
            None => {
                let ell_rect = egui::Rect::from_x_y_ranges(x..=(x + 22.0), y_range.clone());
                child_ui.painter().text(
                    ell_rect.center(),
                    egui::Align2::CENTER_CENTER,
                    "...",
                    font_id.clone(),
                    sep_color,
                );
                x += 22.0;
            }
            Some(seg_idx) => {
                let seg = &segments[seg_idx];
                let w = seg_widths[seg_idx].min((inner_rect.right() - x).max(16.0));
                let seg_rect = egui::Rect::from_x_y_ranges(x..=(x + w), y_range.clone());
                let seg_id = child_ui.make_persistent_id(("breadcrumb_seg", panel_idx, seg_idx));
                let seg_resp = child_ui.interact(seg_rect, seg_id, egui::Sense::click());
                seg_resp.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::Role::Button, child_ui.is_enabled(), &seg.label)
                });
                if seg_resp.hovered() {
                    child_ui.painter().rect_filled(seg_rect, 2.5, hover_fill);
                    child_ui
                        .ctx()
                        .set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                let galley = child_ui.fonts_mut(|f| {
                    f.layout_no_wrap(seg.label.clone(), font_id.clone(), text_color)
                });
                let text_pos = egui::pos2(
                    seg_rect.left() + 4.0,
                    seg_rect.center().y - galley.size().y * 0.5,
                );
                child_ui
                    .painter()
                    .with_clip_rect(seg_rect)
                    .galley(text_pos, galley, text_color);
                if seg_resp.clicked() {
                    segment_clicked = true;
                    actions.push(Action::NavigateBreadcrumb {
                        panel: panel_idx,
                        target: seg.target.clone(),
                    });
                }
                if seg_resp.secondary_clicked() {
                    segment_right_clicked = true;
                    actions.push(Action::ActivatePanel(panel_idx));
                }
                seg_resp.context_menu(|ui| {
                    if let Some(act) = render_path_menu(
                        ui,
                        icons,
                        PathMenuContext {
                            panel: panel_idx,
                            in_archive: in_archive_path,
                        },
                    ) {
                        menu_actions.push(act);
                    }
                });
                x += w;
            }
        }
    }

    if !segment_clicked && bar_resp.clicked() {
        actions.push(Action::BeginPathEdit(panel_idx));
    }
    if !segment_right_clicked && bar_resp.secondary_clicked() {
        actions.push(Action::ActivatePanel(panel_idx));
    }
    let bar_resp = bar_resp.on_hover_text(tr!("Click empty space to edit path"));
    bar_resp.context_menu(|ui| {
        if let Some(act) = render_path_menu(
            ui,
            icons,
            PathMenuContext {
                panel: panel_idx,
                in_archive: in_archive_path,
            },
        ) {
            menu_actions.push(act);
        }
    });
}

/// 縮圖卡片尺寸。
const THUMB_CELL_W: f32 = 108.0;
const THUMB_CELL_H: f32 = 104.0;

/// 繪製檔案清單（表格或縮圖）所需的唯讀資訊。
#[derive(Clone, Copy)]
struct FileListView<'a> {
    view: PanelView<'a>,
    tab: &'a Tab,
    bg_ctx: BackgroundMenuContext,
    table_id: &'static str,
    table_height: f32,
    pending_scroll: Option<f32>,
    marked_color: Color32,
    normal_color: Color32,
}

/// 縮圖網格檢視；回傳 `(本幀垂直捲動位置, 每頁翻頁項目數, 每列網格欄數)`。
fn render_thumbnail_grid(
    ui: &mut egui::Ui,
    list: &FileListView<'_>,
    thumbnails: &mut ThumbnailCache,
    out: &mut PanelOutput,
) -> (f32, usize, usize) {
    let FileListView {
        view,
        tab,
        bg_ctx,
        table_id,
        table_height,
        pending_scroll,
        ..
    } = *list;
    let PanelView {
        panel_idx,
        icons,
        keymap,
        ..
    } = view;
    let entries = &tab.entries;
    let cursor = tab.cursor;
    let need_scroll = tab.scroll_to_cursor;
    // 縮圖網格檢視模式（虛擬化列繪製，圖片背景非同步解碼縮圖）。
    let gap = 6.0_f32;
    let cols = ((ui.available_width() - 12.0) / (THUMB_CELL_W + gap))
        .floor()
        .max(1.0) as usize;
    let num_rows = entries.len().div_ceil(cols);
    let mut scroll = egui::ScrollArea::vertical()
        .id_salt((table_id, "thumbnails"))
        .auto_shrink([false, false]);
    if need_scroll && !entries.is_empty() {
        let cursor_row = cursor / cols;
        let pitch = THUMB_CELL_H + ui.spacing().item_spacing.y;
        let row_top = cursor_row as f32 * pitch;
        // 游標列已可見時不捲動，超出範圍才捲到剛好可見。
        let lowest = (row_top + THUMB_CELL_H - table_height).clamp(0.0, row_top);
        let offset_y = pending_scroll.unwrap_or(tab.scroll_offset_y);
        scroll = scroll.vertical_scroll_offset(offset_y.clamp(lowest, row_top));
    } else if let Some(offset_y) = pending_scroll {
        scroll = scroll.vertical_scroll_offset(offset_y);
    }
    let scroll_out = scroll.show_rows(ui, THUMB_CELL_H, num_rows, |ui, row_range| {
        for grid_row in row_range {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                let start = grid_row * cols;
                let end = (start + cols).min(entries.len());
                for (idx, entry) in entries.iter().enumerate().take(end).skip(start) {
                    render_thumbnail_card(ui, list, idx, entry, thumbnails, out);
                }
            });
        }
    });
    let latest_scroll_y = scroll_out.state.clamped_offset().y;
    // 縮圖列下方的空白區域同樣支援右鍵背景選單（方便切回列表、排序或新建資料夾）。
    let grid_rect = ui.max_rect();
    let spacing = ui.spacing().item_spacing.y;
    let content_bottom =
        grid_rect.min.y + (num_rows as f32 * (THUMB_CELL_H + spacing)) - latest_scroll_y;
    if content_bottom < grid_rect.max.y - 2.0 {
        let bg_rect = egui::Rect::from_min_max(
            egui::Pos2::new(grid_rect.min.x, content_bottom.max(grid_rect.min.y)),
            grid_rect.max,
        );
        let bg_resp = ui.interact(
            bg_rect,
            ui.make_persistent_id((table_id, "thumbs_empty_bg")),
            egui::Sense::click(),
        );
        if bg_resp.secondary_clicked() {
            out.actions.push(Action::ActivatePanel(panel_idx));
        }
        bg_resp.context_menu(|ui| {
            if let Some(act) = render_background_menu(ui, icons, keymap, bg_ctx) {
                out.menu_actions.push(act);
            }
        });
    }
    let pitch = THUMB_CELL_H + spacing;
    let visible_grid_rows = (table_height / pitch).floor().max(1.0) as usize;
    let page_step = (visible_grid_rows * cols).max(1);
    (latest_scroll_y, page_step, cols)
}

/// 縮圖網格中的單張卡片。
fn render_thumbnail_card(
    ui: &mut egui::Ui,
    list: &FileListView<'_>,
    idx: usize,
    entry: &FileEntry,
    thumbnails: &mut ThumbnailCache,
    out: &mut PanelOutput,
) {
    let FileListView {
        view,
        tab,
        bg_ctx,
        marked_color,
        normal_color,
        ..
    } = *list;
    let PanelView {
        panel_idx,
        icons,
        keymap,
        prefs,
        ..
    } = view;
    let cursor = tab.cursor;
    let selected = &tab.selected;
    let in_archive = bg_ctx.in_archive;
    let in_search_feed = bg_ctx.in_search_feed;
    let is_cursor = idx == cursor;
    let is_selected = selected.contains(&entry.path);
    let (card_rect, resp) = ui.allocate_exact_size(
        Vec2::new(THUMB_CELL_W, THUMB_CELL_H),
        egui::Sense::click_and_drag(),
    );
    // 檔案拖曳來源（本機一般項目）。
    if !entry.is_parent()
        && !in_archive
        && !tab.is_remote()
        && resp.drag_started_by(egui::PointerButton::Primary)
    {
        let paths = if selected.contains(&entry.path) {
            tab.target_paths()
        } else {
            vec![entry.path.clone()]
        };
        if !paths.is_empty() {
            resp.dnd_set_drag_payload(FileDragPayload {
                source_panel: panel_idx,
                paths,
            });
        }
    }
    let painter = ui.painter();
    if is_cursor {
        painter.add(skin::selection_shape(card_rect));
    } else if is_selected {
        painter.rect_filled(card_rect, 4.0, marked_color.linear_multiply(0.18));
        painter.rect_stroke(
            card_rect,
            4.0,
            Stroke::new(1.0, marked_color),
            egui::StrokeKind::Inside,
        );
    } else if resp.hovered() {
        painter.rect_filled(
            card_rect,
            4.0,
            Color32::from_rgba_unmultiplied(128, 128, 128, 32),
        );
    }
    // 資料夾卡片作為檔案拖放目標。
    if entry.is_dir_like()
        && !entry.is_parent()
        && !in_archive
        && !tab.is_remote()
        && resp.dnd_hover_payload::<FileDragPayload>().is_some()
    {
        painter.rect_stroke(
            card_rect,
            4.0,
            Stroke::new(2.0, accent_blue()),
            egui::StrokeKind::Inside,
        );
        if let Some(payload) = resp.dnd_release_payload::<FileDragPayload>() {
            let is_move = ui.input(|i| i.modifiers.shift);
            out.actions.push(Action::DropFiles {
                target_panel: panel_idx,
                sources: payload.paths.clone(),
                dest_dir: entry.path.clone(),
                is_move,
            });
        }
    }
    // 縮圖或大圖示區域
    let preview_area = egui::Rect::from_min_size(
        card_rect.min + Vec2::new(10.0, 6.0),
        Vec2::new(THUMB_CELL_W - 20.0, 66.0),
    );
    let thumb_tex = if !in_archive && !entry.is_dir_like() && is_image_extension(&entry.name) {
        thumbnails.get_or_request(ui.ctx(), entry)
    } else {
        None
    };
    if let Some(tex) = thumb_tex {
        let sz = tex.resolution_vec2();
        let scale = (preview_area.width() / sz.x.max(1.0))
            .min(preview_area.height() / sz.y.max(1.0))
            .min(1.0);
        let draw_size = sz * scale;
        let img_rect = egui::Rect::from_center_size(preview_area.center(), draw_size);
        painter.image(
            tex.id(),
            img_rect,
            egui::Rect::from_min_max(egui::Pos2::ZERO, egui::Pos2::new(1.0, 1.0)),
            Color32::WHITE,
        );
    } else {
        let icon_rect = egui::Rect::from_center_size(preview_area.center(), Vec2::splat(52.0));
        let icon = if entry.is_parent() {
            Icon::Parent
        } else if entry.is_dir_like() {
            Icon::Folder
        } else {
            icon_for_extension(&entry.extension)
        };
        icons.paint(
            painter,
            icon_rect,
            icon,
            entry.is_hidden(),
            entry.kind == EntryKind::Symlink,
        );
    }
    // 卡片底部檔名文字
    let text_color = match (is_cursor, is_selected) {
        (true, true) => Color32::from_rgb(255, 196, 196),
        (true, false) => Color32::WHITE,
        (false, true) => marked_color,
        (false, false) => prefs.name_color(entry).unwrap_or(normal_color),
    };
    let label_rect = egui::Rect::from_min_max(
        egui::Pos2::new(card_rect.min.x + 4.0, card_rect.max.y - 24.0),
        egui::Pos2::new(card_rect.max.x - 4.0, card_rect.max.y - 2.0),
    );
    let mut child_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(label_rect)
            .layout(Layout::centered_and_justified(egui::Direction::LeftToRight)),
    );
    child_ui.add(egui::Label::new(RichText::new(&entry.name).small().color(text_color)).truncate());
    let (toggle_click, shift_click) = resp
        .ctx
        .input(|i| (i.modifiers.command || i.modifiers.ctrl, i.modifiers.shift));
    if resp.clicked() {
        if shift_click {
            out.actions.push(Action::RowRangeSelected {
                panel: panel_idx,
                idx,
                additive: toggle_click,
            });
        } else if toggle_click {
            out.actions.push(Action::RowToggled {
                panel: panel_idx,
                idx,
            });
        } else {
            // 縮圖卡片不渲染行內文字編輯框，停用慢點就地改名避免隱形編輯。
            out.actions.push(Action::RowClicked {
                panel: panel_idx,
                idx,
                on_name_col: false,
            });
        }
    }
    if resp.middle_clicked() {
        out.actions.push(Action::MiddleClickRow {
            panel: panel_idx,
            idx,
        });
    }
    if resp.secondary_clicked() {
        if entry.is_parent() {
            out.actions.push(Action::ActivatePanel(panel_idx));
        } else {
            out.actions.push(Action::RowContextClicked {
                panel: panel_idx,
                idx,
            });
        }
    }
    if resp.double_clicked() && !prefs.single_click_open && !toggle_click && !shift_click {
        out.actions.push(Action::RowActivated {
            panel: panel_idx,
            idx,
        });
    }
    if !prefs.right_click_select || entry.is_parent() {
        resp.context_menu(|ui| {
            if entry.is_parent() {
                if let Some(act) = render_background_menu(ui, icons, keymap, bg_ctx) {
                    out.menu_actions.push(act);
                }
            } else {
                let target_count = if selected.contains(&entry.path) {
                    selected.len().max(1)
                } else {
                    1
                };
                let entry_ctx = EntryMenuContext {
                    panel: panel_idx,
                    is_dir: entry.is_dir_like(),
                    is_zip: !in_archive && !entry.is_dir_like() && is_archive_file(&entry.path),
                    is_checksum: !in_archive
                        && !entry.is_dir_like()
                        && is_checksum_file(&entry.path),
                    is_combinable: !in_archive
                        && !entry.is_dir_like()
                        && is_combinable_file(&entry.path),
                    in_archive,
                    in_search_feed,
                    target_count,
                    has_extension: !entry.is_dir_like() && !entry.extension.is_empty(),
                };
                if let Some(act) = render_entry_menu(ui, icons, keymap, entry_ctx) {
                    out.menu_actions.push(act);
                }
            }
        });
    }
}

/// 完整或精簡表格檢視；回傳 `(本幀垂直捲動位置, 每頁可視列數)`。
fn render_file_table(
    ui: &mut egui::Ui,
    list: &FileListView<'_>,
    inline_rename: &mut Option<InlineRenameState>,
    out: &mut PanelOutput,
) -> (f32, usize) {
    let FileListView {
        view,
        tab,
        bg_ctx,
        table_id,
        pending_scroll,
        ..
    } = *list;
    let PanelView {
        panel_idx,
        icons,
        keymap,
        prefs,
        view_mode,
        ..
    } = view;
    let entries = &tab.entries;
    let cursor = tab.cursor;
    let need_scroll = tab.scroll_to_cursor;
    let sort_col = tab.sort_column;
    let sort_order = tab.sort_order;
    let row_height = prefs.row_density.row_height();
    // 完整（Full）或精簡（Brief）表格模式：Full 依自訂順序與欄寬建欄，Brief 僅顯示 Name。
    let active_cols: Vec<ColumnKind> = if view_mode == ViewMode::Brief {
        Vec::new()
    } else {
        prefs.visible_columns()
    };
    // 表格畫在不向父層回報尺寸的子 Ui：欄寬加總超過面板時裁切，
    // 避免可調整寬度的左面板被內容撐寬、把右面板擠掉。
    let table_area = ui.available_rect_before_wrap();
    let mut table_ui = ui.new_child(egui::UiBuilder::new().max_rect(table_area));
    table_ui.shrink_clip_rect(table_area);
    let mut builder = TableBuilder::new(&mut table_ui)
        .id_salt((table_id, view_mode, active_cols.as_slice()))
        .striped(prefs.striped_rows)
        .sense(egui::Sense::click_and_drag())
        .cell_layout(Layout::left_to_right(Align::Center))
        .auto_shrink(egui::Vec2b::new(false, false))
        // Name 欄填滿剩餘寬度：面板變窄時由 Name 欄吸收，其他欄不會被擠出面板。
        // egui_extras 的分隔線只調整左欄，與會自動填滿的 Name 欄並用時，分隔線不會
        // 跟著指標移動而使欄寬逐幀暴增，因此改由 `column_separators` 處理拖曳。
        .column(Column::remainder().at_least(MIN_NAME_WIDTH).clip(true));
    // 雙擊分隔線後第一幀由 egui_extras 量測內容，第二幀從表頭讀回寬度。
    let auto_fit_id = ui.make_persistent_id((table_id, "auto_fit_column"));
    let auto_fit: Option<(ColumnKind, bool)> = ui.data(|d| d.get_temp(auto_fit_id));
    for &col in &active_cols {
        let mut column = Column::initial(prefs.col_width(col)).clip(true);
        if let Some((_, measured)) = auto_fit.filter(|&(c, _)| c == col) {
            column = column.resizable(true).auto_size_this_frame(!measured);
        }
        builder = builder.column(column);
    }
    if let Some(offset_y) = pending_scroll {
        // 清單已換成另一個位置，直接定位而不從舊位置播放捲動動畫。
        builder = builder
            .vertical_scroll_offset(offset_y)
            .animate_scrolling(false);
    }
    if need_scroll {
        // 不指定對齊：游標列已可見時不捲動，超出範圍才捲到剛好可見。
        builder = builder.scroll_to_row(cursor, None);
    }
    let header_outer_rect = |ui: &egui::Ui, inner: egui::Rect| {
        let margin = ui.visuals().table.cell_margin;
        egui::Rect::from_min_max(
            egui::pos2(
                inner.min.x - f32::from(margin.left),
                inner.min.y - f32::from(margin.top),
            ),
            egui::pos2(
                inner.max.x + f32::from(margin.right),
                inner.max.y + f32::from(margin.bottom),
            ),
        )
    };
    // 各欄表頭內容區（不含儲存格邊距），第一個是 Name。
    let mut header_rects: Vec<egui::Rect> = Vec::with_capacity(active_cols.len() + 1);
    let scroll_out = builder
        .header(20.0, |mut header| {
            let mut sort_header_col = |header: &mut TableRow<'_, '_>,
                                       label: &str,
                                       col: SortColumn|
             -> egui::Rect {
                let text = sort_header_label(label, col, sort_col, sort_order);
                let is_active = col == sort_col;
                let mut inner_clicked = false;
                let mut header_rect = egui::Rect::NOTHING;
                let (_, cell_resp) = header.col(|ui| {
                    let rect = ui.max_rect();
                    let paint_rect = header_outer_rect(ui, rect);
                    header_rect = rect;
                    // 先只依文字寬度配置無互動佔位，讓表格雙擊分隔線自動調寬時不會被整格寬度撐住。
                    // 換行模式沿用 ui：平時截斷，自動調寬量測時展開，才量得到完整標題。
                    let galley = egui::WidgetText::from(RichText::new(&text).strong()).into_galley(
                        ui,
                        Some(ui.wrap_mode()),
                        rect.width().max(1.0),
                        TextStyle::Button,
                    );
                    let text_size = galley.size();
                    let (text_rect, _) = ui.allocate_exact_size(text_size, egui::Sense::empty());
                    // 整格表頭都能接收點擊與懸停（不再受限於文字寬度），並裁切到可見區域，
                    // 避免窄視窗或拖寬欄位時表頭的互動區越界超出面板。
                    let hit_rect = rect.intersect(ui.clip_rect());
                    let id = ui.make_persistent_id(("sort_header", col as u8));
                    let resp = ui.interact(hit_rect, id, egui::Sense::click());
                    resp.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::Role::Button,
                            ui.is_enabled(),
                            text.as_str(),
                        )
                    });
                    let cell_hovered = ui.response().hovered();
                    let hovered = resp.hovered() || cell_hovered;
                    let pressed = resp.is_pointer_button_down_on()
                        || ui.response().is_pointer_button_down_on();
                    ui.painter().add(skin::header_cell_shape(
                        paint_rect, hovered, pressed, is_active,
                    ));
                    let text_pos =
                        egui::pos2(text_rect.left(), rect.center().y - text_size.y * 0.5);
                    ui.painter().with_clip_rect(rect).galley(
                        text_pos,
                        galley,
                        ui.visuals().strong_text_color(),
                    );
                    let resp = resp.on_hover_text(tr!("Click to sort"));
                    if hovered {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    if resp.clicked() {
                        inner_clicked = true;
                    }
                });
                if inner_clicked || cell_resp.clicked() {
                    out.actions.push(Action::Sort {
                        panel: panel_idx,
                        column: col,
                    });
                }
                header_rect
            };
            header_rects.push(sort_header_col(&mut header, tr!("Name"), SortColumn::Name));
            for &col in &active_cols {
                match col {
                    ColumnKind::Ext => {
                        header_rects.push(sort_header_col(
                            &mut header,
                            tr!("Ext"),
                            SortColumn::Ext,
                        ));
                    }
                    ColumnKind::Size => {
                        header_rects.push(sort_header_col(
                            &mut header,
                            tr!("Size"),
                            SortColumn::Size,
                        ));
                    }
                    ColumnKind::Date => {
                        header_rects.push(sort_header_col(
                            &mut header,
                            tr!("Date"),
                            SortColumn::Date,
                        ));
                    }
                    ColumnKind::Attr => {
                        header.col(|ui| {
                            let paint_rect = header_outer_rect(ui, ui.max_rect());
                            header_rects.push(ui.max_rect());
                            ui.painter().add(skin::header_shape(paint_rect));
                            ui.add(egui::Label::new(RichText::new(tr!("Attr")).strong()));
                        });
                    }
                }
            }
        })
        .body(|body| {
            body.rows(row_height, entries.len(), |row| {
                render_file_row(row, list, &active_cols, inline_rename, out);
            });
        });
    ui.advance_cursor_after_rect(table_area);
    match auto_fit {
        Some((col, false)) => {
            ui.data_mut(|d| d.insert_temp(auto_fit_id, (col, true)));
            ui.ctx().request_repaint();
        }
        Some((col, true)) => {
            ui.data_mut(|d| d.remove::<(ColumnKind, bool)>(auto_fit_id));
            if let Some(i) = active_cols.iter().position(|&c| c == col) {
                out.col_resizes
                    .push((col, header_rects[i + 1].width().ceil()));
                out.col_resize_done = true;
                ui.ctx().request_repaint();
            }
        }
        None => {
            let bottom = scroll_out.inner_rect.bottom();
            if let Some(col) = column_separators(
                &table_ui,
                table_id,
                &active_cols,
                &header_rects,
                bottom,
                out,
            ) {
                ui.data_mut(|d| d.insert_temp(auto_fit_id, (col, false)));
                ui.ctx().request_repaint();
            }
        }
    }
    let latest_scroll_y = scroll_out.state.clamped_offset().y;
    // 列表資料列下方的空白區域支援右鍵背景選單；以捲動區實際範圍計算，不遮擋表頭與檔案列。
    let body_rect = scroll_out.inner_rect;
    let content_bottom = body_rect.top() + scroll_out.content_size.y - latest_scroll_y;
    if content_bottom < body_rect.bottom() - 2.0 {
        let bg_rect = egui::Rect::from_min_max(
            egui::Pos2::new(body_rect.left(), content_bottom.max(body_rect.top())),
            body_rect.max,
        );
        let bg_resp = ui.interact(
            bg_rect,
            ui.make_persistent_id((table_id, "empty_bg")),
            egui::Sense::click(),
        );
        if bg_resp.secondary_clicked() {
            out.actions.push(Action::ActivatePanel(panel_idx));
        }
        bg_resp.context_menu(|ui| {
            if let Some(act) = render_background_menu(ui, icons, keymap, bg_ctx) {
                out.menu_actions.push(act);
            }
        });
    }
    let visible_rows = (body_rect.height() / row_height.max(1.0)).floor().max(1.0) as usize;
    (latest_scroll_y, visible_rows)
}

/// 處理表頭分隔線：拖曳時在左右兩欄之間調配寬度，其餘欄位不動；
/// 雙擊時回傳要依內容自動調寬的左欄（Name 欄固定填滿剩餘空間，不適用）。
fn column_separators(
    ui: &egui::Ui,
    table_id: &str,
    cols: &[ColumnKind],
    header_rects: &[egui::Rect],
    bottom: f32,
    out: &mut PanelOutput,
) -> Option<ColumnKind> {
    let mut auto_fit = None;
    let grab = ui.style().interaction.resize_grab_radius_side;
    let margin_right = f32::from(ui.visuals().table.cell_margin.right);
    for (i, rect) in header_rects.iter().enumerate() {
        let left_col = i.checked_sub(1).map(|k| cols[k]);
        let next = header_rects.get(i + 1).map(|r| (cols[i], *r));
        // 最後一欄右緣即表格邊界，只支援雙擊；只有 Name 欄時沒有可調整的對象。
        if next.is_none() && left_col.is_none() {
            break;
        }
        let x = next.map_or(rect.right() + margin_right, |(_, r)| {
            (rect.right() + r.left()) * 0.5
        });
        let line = egui::Rect::from_x_y_ranges(x..=x, rect.top()..=bottom);
        let sense = if next.is_some() {
            egui::Sense::click_and_drag()
        } else {
            egui::Sense::click()
        };
        let resp = ui.interact(
            line.expand2(egui::vec2(grab, 0.0)),
            ui.make_persistent_id((table_id, "column_separator", i)),
            sense,
        );
        if resp.double_clicked() {
            auto_fit = left_col;
        }
        let Some((right_col, right_rect)) = next else {
            continue;
        };
        if resp.dragged()
            && let Some(pointer) = resp.interact_pointer_pos()
        {
            let (left_min, left_max) = match left_col {
                Some(_) => (MIN_COL_WIDTH, MAX_COL_WIDTH),
                None => (MIN_NAME_WIDTH, f32::INFINITY),
            };
            let (left_w, right_w) = (rect.width(), right_rect.width());
            let min_dx = (left_min - left_w).max(right_w - MAX_COL_WIDTH).min(0.0);
            let max_dx = (left_max - left_w).min(right_w - MIN_COL_WIDTH).max(0.0);
            let dx = (pointer.x - x).clamp(min_dx, max_dx).round();
            if dx != 0.0 {
                if let Some(col) = left_col {
                    out.col_resizes.push((col, left_w + dx));
                }
                out.col_resizes.push((right_col, right_w - dx));
                ui.ctx().request_repaint();
            }
        }
        out.col_resize_done |= resp.drag_stopped();
        let active = resp.is_pointer_button_down_on();
        if resp.hovered() || active {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeColumn);
        }
        let stroke = ui.resize_line_stroke(
            resp.id,
            egui::HighlightState::new(resp.hovered(), active),
            ui.visuals().table_resize_stroke(),
        );
        ui.painter().vline(x, line.y_range(), stroke);
    }
    auto_fit
}

/// 表格中的單一檔案列：各欄內容、點擊與右鍵選單。
fn render_file_row(
    mut row: TableRow<'_, '_>,
    list: &FileListView<'_>,
    active_cols: &[ColumnKind],
    inline_rename: &mut Option<InlineRenameState>,
    out: &mut PanelOutput,
) {
    let FileListView {
        view,
        tab,
        bg_ctx,
        marked_color,
        normal_color,
        ..
    } = *list;
    let PanelView {
        panel_idx,
        icons,
        keymap,
        prefs,
        active_index,
        ..
    } = view;
    let entries = &tab.entries;
    let cursor = tab.cursor;
    let selected = &tab.selected;
    let in_archive = bg_ctx.in_archive;
    let in_search_feed = bg_ctx.in_search_feed;
    let idx = row.index();
    let entry = &entries[idx];
    let is_cursor = idx == cursor;
    let is_selected = selected.contains(&entry.path);
    row.set_selected(is_cursor);
    let color = match (is_cursor, is_selected) {
        (true, true) => Color32::from_rgb(255, 196, 196),
        (true, false) => Color32::WHITE,
        (false, true) => marked_color,
        (false, false) => prefs.name_color(entry).unwrap_or(normal_color),
    };

    let mut name_col_rect = egui::Rect::NOTHING;
    let is_editing_this_row = inline_rename.as_ref().is_some_and(|st| {
        st.panel == panel_idx && st.tab_idx == active_index && st.path == entry.path
    });

    row.col(|ui| {
        name_col_rect = ui.max_rect();
        let editing = inline_rename.as_mut().filter(|_| is_editing_this_row);
        // 副檔名另有專欄時，檔名欄只顯示主檔名。
        let name = if active_cols.contains(&ColumnKind::Ext) {
            entry.split_name().0
        } else {
            entry.name.as_str()
        };
        render_name_cell(ui, list, entry, name, is_cursor, color, editing, out);
    });
    for &col in active_cols {
        match col {
            ColumnKind::Ext => {
                row.col(|ui| {
                    if is_cursor {
                        ui.painter().add(skin::selection_shape(
                            ui.max_rect().expand2(Vec2::new(3.0, 0.0)),
                        ));
                    }
                    let ext = entry.split_name().1;
                    ui.add(egui::Label::new(RichText::new(ext).color(color)));
                });
            }
            ColumnKind::Size => {
                row.col(|ui| {
                    if is_cursor {
                        ui.painter().add(skin::selection_shape(
                            ui.max_rect().expand2(Vec2::new(3.0, 0.0)),
                        ));
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let text = if entry.is_dir() {
                            if !entry.is_parent()
                                && let Some(&bytes) = tab.dir_sizes.get(&entry.path)
                            {
                                format_size_with(bytes, prefs.size_format)
                            } else {
                                "<DIR>".to_string()
                            }
                        } else {
                            format_size_with(entry.size, prefs.size_format)
                        };
                        ui.add(egui::Label::new(
                            RichText::new(text).color(color).monospace(),
                        ));
                    });
                });
            }
            ColumnKind::Date => {
                row.col(|ui| {
                    if is_cursor {
                        ui.painter().add(skin::selection_shape(
                            ui.max_rect().expand2(Vec2::new(3.0, 0.0)),
                        ));
                    }
                    ui.add(egui::Label::new(
                        RichText::new(format_datetime_with(entry.modified, prefs.date_format))
                            .color(color)
                            .monospace(),
                    ));
                });
            }
            ColumnKind::Attr => {
                row.col(|ui| {
                    if is_cursor {
                        ui.painter().add(skin::selection_shape(
                            ui.max_rect().expand2(Vec2::new(3.0, 0.0)),
                        ));
                    }
                    ui.add(egui::Label::new(
                        RichText::new(format_attributes(entry)).color(color),
                    ));
                });
            }
        }
    }

    let response = row.response();
    if !is_editing_this_row {
        // 檔案拖曳起拖（僅限本機非 `..` 項目）。
        if !entry.is_parent()
            && !in_archive
            && !tab.is_remote()
            && response.drag_started_by(egui::PointerButton::Primary)
        {
            let paths = if selected.contains(&entry.path) {
                tab.target_paths()
            } else {
                vec![entry.path.clone()]
            };
            if !paths.is_empty() {
                response.dnd_set_drag_payload(FileDragPayload {
                    source_panel: panel_idx,
                    paths,
                });
            }
        }
        // 子資料夾列作為拖放目標（先於面板層級接收放下）。
        if entry.is_dir_like()
            && !entry.is_parent()
            && !in_archive
            && !tab.is_remote()
            && response.dnd_hover_payload::<FileDragPayload>().is_some()
        {
            response.ctx.debug_painter().rect_stroke(
                response.rect,
                2.0,
                Stroke::new(2.0, accent_blue()),
                egui::StrokeKind::Inside,
            );
            if let Some(payload) = response.dnd_release_payload::<FileDragPayload>() {
                let is_move = response.ctx.input(|i| i.modifiers.shift);
                out.actions.push(Action::DropFiles {
                    target_panel: panel_idx,
                    sources: payload.paths.clone(),
                    dest_dir: entry.path.clone(),
                    is_move,
                });
            }
        }
        // Shift 點擊：連續區間選取；Ctrl／Cmd 點擊：切換該列選取（非連續多選）。
        let (toggle_click, shift_click) = response
            .ctx
            .input(|i| (i.modifiers.command || i.modifiers.ctrl, i.modifiers.shift));
        if response.clicked() {
            if shift_click {
                out.actions.push(Action::RowRangeSelected {
                    panel: panel_idx,
                    idx,
                    additive: toggle_click,
                });
            } else if toggle_click {
                out.actions.push(Action::RowToggled {
                    panel: panel_idx,
                    idx,
                });
            } else {
                let on_name_col = response
                    .ctx
                    .pointer_interact_pos()
                    .is_some_and(|p| name_col_rect.contains(p));
                let no_modifiers = !response.ctx.input(|i| i.modifiers.any());
                out.actions.push(Action::RowClicked {
                    panel: panel_idx,
                    idx,
                    on_name_col: on_name_col && no_modifiers,
                });
            }
        }
        if response.middle_clicked() {
            out.actions.push(Action::MiddleClickRow {
                panel: panel_idx,
                idx,
            });
        }
        if response.secondary_clicked() {
            if entry.is_parent() {
                out.actions.push(Action::ActivatePanel(panel_idx));
            } else {
                out.actions.push(Action::RowContextClicked {
                    panel: panel_idx,
                    idx,
                });
            }
        }
        if response.double_clicked() && !prefs.single_click_open && !toggle_click && !shift_click {
            out.actions.push(Action::RowActivated {
                panel: panel_idx,
                idx,
            });
        }
    }
    // Total Commander 滑鼠模式：檔案列右鍵改為標記選取，不彈出右鍵選單。
    if !prefs.right_click_select || entry.is_parent() {
        response.context_menu(|ui| {
            if entry.is_parent() {
                if let Some(act) = render_background_menu(ui, icons, keymap, bg_ctx) {
                    out.menu_actions.push(act);
                }
            } else {
                let target_count = if selected.contains(&entry.path) {
                    selected.len().max(1)
                } else {
                    1
                };
                let entry_ctx = EntryMenuContext {
                    panel: panel_idx,
                    is_dir: entry.is_dir_like(),
                    is_zip: !in_archive && !entry.is_dir_like() && is_archive_file(&entry.path),
                    is_checksum: !in_archive
                        && !entry.is_dir_like()
                        && is_checksum_file(&entry.path),
                    is_combinable: !in_archive
                        && !entry.is_dir_like()
                        && is_combinable_file(&entry.path),
                    in_archive,
                    in_search_feed,
                    target_count,
                    has_extension: !entry.is_dir_like() && !entry.extension.is_empty(),
                };
                if let Some(act) = render_entry_menu(ui, icons, keymap, entry_ctx) {
                    out.menu_actions.push(act);
                }
            }
        });
    }
}

/// 檔名欄：圖示與檔名；`editing` 有值時改畫就地改名輸入框。
#[allow(clippy::too_many_arguments)]
fn render_name_cell(
    ui: &mut egui::Ui,
    list: &FileListView<'_>,
    entry: &FileEntry,
    name: &str,
    is_cursor: bool,
    color: Color32,
    editing: Option<&mut InlineRenameState>,
    out: &mut PanelOutput,
) {
    let PanelView {
        panel_idx,
        active_index,
        icons,
        prefs,
        ..
    } = list.view;
    if is_cursor {
        ui.painter().add(skin::selection_shape(
            ui.max_rect().expand2(Vec2::new(3.0, 0.0)),
        ));
    }
    if prefs.show_file_icons {
        let (icon_rect, _) =
            ui.allocate_exact_size(Vec2::splat(ROW_ICON_SIZE), egui::Sense::hover());
        let icon = if entry.is_parent() {
            Icon::Parent
        } else if entry.is_dir_like() {
            Icon::Folder
        } else {
            icon_for_extension(&entry.extension)
        };
        icons.paint(
            ui.painter(),
            icon_rect,
            icon,
            entry.is_hidden(),
            entry.kind == EntryKind::Symlink,
        );
    }
    if let Some(st) = editing {
        out.inline_drawn = true;
        let edit_id = ui.make_persistent_id(("inline_rename_edit", panel_idx, active_index));
        let avail_w = ui.available_width().max(80.0);
        let mut output = egui::TextEdit::singleline(&mut st.buffer)
            .id(edit_id)
            .desired_width(avail_w)
            .show(ui);
        let just_focused = st.needs_init_focus;
        if st.needs_init_focus {
            st.needs_init_focus = false;
            output.response.request_focus();
            let sel_len = inline_rename_select_len(&st.buffer, st.is_dir);
            output
                .state
                .cursor
                .set_char_range(Some(egui::text::CCursorRange::two(
                    egui::text::CCursor::new(0),
                    egui::text::CCursor::new(sel_len),
                )));
            output.state.store(ui.ctx(), output.response.id);
        }
        let enter_pressed = ui.input(|i| i.key_pressed(Key::Enter));
        let esc_pressed = ui.input(|i| i.key_pressed(Key::Escape));
        if esc_pressed {
            out.inline_event = Some(InlineRenameEvent::Cancel);
        } else if enter_pressed {
            out.inline_event = Some(InlineRenameEvent::Commit {
                keep_open_on_error: true,
            });
        } else if !just_focused && output.response.lost_focus() {
            out.inline_event = Some(InlineRenameEvent::Commit {
                keep_open_on_error: false,
            });
        }
    } else {
        ui.add(egui::Label::new(RichText::new(name).color(color)).truncate());
    }
}

/// 內嵌非阻斷式即時快速篩選列（`Ctrl+S`）：輸入即過濾，`Enter` 回到列表、`Esc` 清空並關閉。
fn render_quick_filter_bar(
    ui: &mut egui::Ui,
    panel_idx: usize,
    tab: &Tab,
    focus_filter: bool,
    out: &mut PanelOutput,
) {
    ui.separator();
    ui.horizontal(|ui| {
        ui.set_min_height(22.0);
        ui.add(egui::Label::new(
            RichText::new(tr!("Filter:"))
                .small()
                .strong()
                .color(accent_blue()),
        ));
        let mut buf = tab.filter.clone();
        let edit_id = ui.make_persistent_id(("quick_filter_input", panel_idx));
        let avail_w = (ui.available_width() - 62.0).max(80.0);
        let resp = skin::field_sized(
            ui,
            [avail_w, 20.0],
            egui::TextEdit::singleline(&mut buf)
                .id(edit_id)
                .font(TextStyle::Monospace)
                .hint_text(tr!("Type to filter (Esc clears)...")),
        );
        if focus_filter {
            resp.request_focus();
        }
        if resp.clicked() || resp.has_focus() {
            out.actions.push(Action::ActivatePanel(panel_idx));
        }
        if buf != tab.filter {
            out.actions.push(Action::SetQuickFilter {
                panel: panel_idx,
                mask: buf,
            });
        }
        if resp.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
            resp.surrender_focus();
            out.actions.push(Action::CloseQuickFilter {
                panel: panel_idx,
                clear: true,
            });
        } else if resp.has_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            resp.surrender_focus();
            if tab.filter.trim().is_empty() {
                out.actions.push(Action::CloseQuickFilter {
                    panel: panel_idx,
                    clear: false,
                });
            }
        }
        if !tab.filter.is_empty() && skin::small_button(ui, tr!("Clear")).clicked() {
            out.actions.push(Action::SetQuickFilter {
                panel: panel_idx,
                mask: String::new(),
            });
        }
        if skin::small_button(ui, "x")
            .on_hover_text(tr!("Close quick filter (Esc)"))
            .clicked()
        {
            out.actions.push(Action::CloseQuickFilter {
                panel: panel_idx,
                clear: true,
            });
        }
    });
}

/// 狀態列：錯誤或項目統計、快速搜尋字串與剩餘空間。
fn render_status_strip(ui: &mut egui::Ui, tab: &Tab, quick_search: &str) {
    let quick_search_active = !quick_search.is_empty();
    ui.separator();
    ui.horizontal(|ui| {
        ui.set_min_height(16.0);
        if let Some(err) = &tab.error {
            ui.colored_label(error_red(), RichText::new(tr!("Error: {}", err)).small());
        } else {
            let item_count = tab.entries.iter().filter(|e| e.is_selectable()).count();
            let selected_count = tab.selected.len();
            let mut text = tr!("{} item(s)", item_count);
            if selected_count > 0 {
                text.push_str(&tr!(
                    ", {} selected ({})",
                    selected_count,
                    format_size(tab.selected_bytes())
                ));
            }
            if !tab.filter.is_empty() {
                text.push_str(&tr!(", filter: {}", tab.filter));
            }
            ui.add(egui::Label::new(
                RichText::new(text).small().color(text_gray()),
            ));
        }
        if quick_search_active {
            ui.add(egui::Label::new(
                RichText::new(tr!("Quick search: {}", quick_search))
                    .small()
                    .color(accent_blue()),
            ));
        }
        if let Some(free) = tab.free_bytes {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add(egui::Label::new(
                    RichText::new(tr!("{} free", format_size_short(free)))
                        .small()
                        .color(text_gray()),
                ));
            });
        }
    });
}

impl App {
    pub(super) fn panel_ui(&mut self, ui: &mut egui::Ui, panel_idx: usize) {
        let drives = self.drives.clone();
        let quick_search = self.quick_search.clone();
        let mut out = PanelOutput::default();
        let dirs_first = self.dirs_first;
        let show_hidden = self.show_hidden;
        let prefs = self.effective_prefs().clone();
        let marked_color = self.effective_marked_color();
        let focus_this_path = self.focus_path_input == Some(panel_idx);
        if focus_this_path {
            self.focus_path_input = None;
            self.editing_path = Some(panel_idx);
        }
        let editing_this_path = self.editing_path == Some(panel_idx);
        let quick_filter_open = self.quick_filter_open[panel_idx];
        let focus_this_filter = self.focus_quick_filter == Some(panel_idx);
        if focus_this_filter {
            self.focus_quick_filter = None;
        }

        let view_mode = self.effective_view_mode(panel_idx);
        {
            let icons = &self.icons;
            let keymap = &self.keymap;
            let inline_rename = &mut self.inline_rename;
            let thumbnails = &mut self.thumbnails;
            let panel = &mut self.panels[panel_idx];
            let active_index = panel.active;
            let view = PanelView {
                panel_idx,
                active_index,
                view_mode,
                icons,
                keymap,
                prefs: &prefs,
            };

            // Folder tab bar（若設定僅單一分頁時隱藏則略過）
            if !prefs.hide_single_tab || panel.tabs.len() > 1 {
                render_tab_bar(ui, view, panel, &mut out);
            }

            // Drive buttons, history and path box
            // 面板太窄時換行，避免整列的最小寬度撐寬左面板或被右側視窗邊緣裁掉。
            let tab = panel.active_tab_mut();
            render_path_bar(
                ui,
                view,
                tab,
                &drives,
                editing_this_path,
                focus_this_path,
                &mut out,
            );

            ui.add_space(1.0);

            // File table. Reserve space for the quick filter bar (when open) and status strip first.
            let filter_height = if quick_filter_open { 28.0 } else { 0.0 };
            let status_height = 20.0 + filter_height;
            let table_height = (ui.available_height() - status_height).max(80.0);
            let need_scroll = tab.scroll_to_cursor;
            let pending_scroll = tab.pending_scroll_offset_y.take();
            let list = FileListView {
                view,
                tab,
                bg_ctx: BackgroundMenuContext {
                    panel: panel_idx,
                    in_archive: tab.is_archive(),
                    in_search_feed: tab.in_search_feed(),
                    sort_column: tab.sort_column,
                    sort_order: tab.sort_order,
                    view_mode,
                    dirs_first,
                    show_hidden,
                },
                table_id: if panel_idx == LEFT {
                    "file_table_left"
                } else {
                    "file_table_right"
                },
                table_height,
                pending_scroll,
                marked_color,
                // 一般文字色跟著設定畫面的配色走（未選取列不另外指定顏色）。
                normal_color: ui.visuals().text_color(),
            };
            let mut latest_scroll_y = tab.scroll_offset_y;
            let mut latest_page_step = 20usize;
            let mut latest_grid_cols = 1usize;

            let list_resp = ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width(), table_height),
                Layout::top_down(Align::Min),
                |ui| {
                    // 檔名等文字不可選取，點擊才會落到整列（選取檔案）而不是開始選文字。
                    ui.style_mut().interaction.selectable_labels = false;
                    // egui 這一幀仍以前一個清單的長度判斷是否捲過頭；新位置超出該長度時
                    // 會觸發回彈而一路往上捲，因此指定位置的這一幀關閉回彈。
                    if pending_scroll.is_some() {
                        ui.spacing_mut().scroll.kinetic.rubber_band = false;
                    }
                    if view_mode == ViewMode::Thumbnails {
                        let (scroll_y, page_step, cols) =
                            render_thumbnail_grid(ui, &list, thumbnails, &mut out);
                        latest_scroll_y = scroll_y;
                        latest_page_step = page_step;
                        latest_grid_cols = cols;
                    } else {
                        let (scroll_y, visible_rows) =
                            render_file_table(ui, &list, inline_rename, &mut out);
                        latest_scroll_y = scroll_y;
                        latest_page_step = visible_rows;
                        latest_grid_cols = 1;
                    }
                },
            );
            // 面板區域兜底接收檔案拖放（放開在空白區或非資料夾列時複製／移動至本面板目錄）。
            let list_rect = list_resp.response.rect;
            if !tab.is_archive()
                && !tab.is_remote()
                && ui.rect_contains_pointer(list_rect)
                && egui::DragAndDrop::has_payload_of_type::<FileDragPayload>(ui.ctx())
            {
                let same_source = egui::DragAndDrop::payload::<FileDragPayload>(ui.ctx())
                    .is_some_and(|p| p.source_panel == panel_idx);
                if !same_source {
                    ui.painter().rect_stroke(
                        list_rect,
                        3.0,
                        Stroke::new(2.0, accent_blue()),
                        egui::StrokeKind::Inside,
                    );
                    if ui.input(|i| i.pointer.any_released())
                        && let Some(payload) =
                            egui::DragAndDrop::take_payload::<FileDragPayload>(ui.ctx())
                    {
                        let is_move = ui.input(|i| i.modifiers.shift);
                        out.actions.push(Action::DropFiles {
                            target_panel: panel_idx,
                            sources: payload.paths.clone(),
                            dest_dir: tab.path.clone(),
                            is_move,
                        });
                    }
                }
            }
            tab.scroll_offset_y = latest_scroll_y;
            if need_scroll {
                tab.scroll_to_cursor = false;
            }

            if quick_filter_open {
                render_quick_filter_bar(ui, panel_idx, tab, focus_this_filter, &mut out);
            }

            // Status strip
            render_status_strip(ui, tab, &quick_search);
            self.panel_page_step[panel_idx] = latest_page_step.max(1);
            self.panel_grid_cols[panel_idx] = latest_grid_cols.max(1);
        }

        let PanelOutput {
            actions,
            menu_actions,
            mut inline_event,
            inline_drawn,
            col_resizes,
            col_resize_done,
        } = out;
        // 欄寬由兩個面板共用；拖曳中即時套用，放開後才寫入設定檔。
        for (col, width) in col_resizes {
            self.prefs.set_col_width(col, width);
        }
        if col_resize_done {
            let _ = self.save_config();
        }
        // 編輯列未被繪製（例如捲出可視範圍）時輸入框收不到 Enter／Esc／失焦，
        // 而鍵盤又被編輯狀態擋下；連續兩幀未繪製即視同失焦提交，避免卡死。
        // （容許一幀是因為剛觸發時列可能尚未完成版面配置。）
        if inline_event.is_none()
            && let Some(st) = self.inline_rename.as_mut()
            && st.panel == panel_idx
        {
            if inline_drawn {
                st.undrawn_frames = 0;
            } else {
                st.undrawn_frames += 1;
                if st.undrawn_frames >= 2 {
                    inline_event = Some(InlineRenameEvent::Commit {
                        keep_open_on_error: false,
                    });
                } else {
                    ui.ctx().request_repaint();
                }
            }
        }
        // 先套用本幀的列點擊（索引以改名前的列表計算），再提交改名並重新整理，
        // 避免重新排序後套用到錯誤的項目；右鍵選單動作則在改名後依最新狀態執行。
        for action in actions {
            self.apply_action(action);
        }
        // 點擊面板內任何位置（空白處、表頭、狀態列等）都切換為作用中面板。
        // 必須在列點擊之後直接設定：慢點改名要靠點擊前的作用中面板判斷，
        // 而 `ActivatePanel` 會取消剛排定的改名。
        if ui.input(|i| i.pointer.primary_clicked()) && ui.rect_contains_pointer(ui.clip_rect()) {
            self.active = panel_idx;
        }
        if let Some(event) = inline_event {
            self.handle_inline_rename_event(event);
        }
        for action in menu_actions {
            self.apply_context_menu_action(ui.ctx(), action);
        }
    }
}
