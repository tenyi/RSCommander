//! 單一檔案面板的繪製：分頁列、路徑列、檔案清單（表格或縮圖）與狀態列。
//!
//! 繪製時只收集互動結果，全部畫完後才由 `App::panel_ui` 依序套用。

use std::path::{Path, PathBuf};

use eframe::egui::{self, Align, Color32, Key, Layout, RichText, Stroke, TextStyle, Vec2};
use egui_extras::{Column, TableBuilder, TableRow};

use super::{
    Action, App, InlineRenameEvent, InlineRenameState, LEFT, TabDragPayload, ThumbnailCache,
    accent_blue, error_red, inline_rename_select_len, text_gray,
};
use crate::context_menu::{
    BackgroundMenuContext, ContextMenuAction, EntryMenuContext, PathMenuContext, TabMenuContext,
    render_background_menu, render_entry_menu, render_path_menu, render_tab_menu,
};
use crate::core::archive::is_archive_file;
use crate::core::checksum::is_checksum_file;
use crate::core::config::{ColumnKind, ViewMode};
use crate::core::entry::{EntryKind, FileEntry};
use crate::core::format::{
    format_attributes, format_datetime_with, format_size, format_size_short, format_size_with,
};
use crate::core::listing::{SortColumn, SortOrder};
use crate::core::platform::DriveInfo;
use crate::core::split::is_combinable_file;
use crate::icons::{Icon, IconSet, icon_for_extension};
use crate::keymap::{Command, Keymap};
use crate::lister::is_image_extension;
use crate::panel::{Panel, Tab};
use crate::settings_ui::AppPrefs;
use crate::skin::{self, Tone};

/// 檔案列表的圖示大小（列高改由 `RowDensity::row_height` 控制）。
const ROW_ICON_SIZE: f32 = 20.0;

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
}

/// 分頁列：切換、關閉、新增與拖放分頁。
fn render_tab_bar(ui: &mut egui::Ui, view: PanelView<'_>, panel: &Panel, out: &mut PanelOutput) {
    let PanelView {
        panel_idx,
        active_index,
        icons,
        keymap,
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
        for (idx, tab) in panel.tabs.iter().enumerate() {
            let mut title = tab.tab_title();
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
                tab_count > 1,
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
            if close {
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

/// 路徑列：上一層、歷程、磁碟機按鈕、路徑輸入框與檢視模式。
fn render_path_bar(
    ui: &mut egui::Ui,
    view: PanelView<'_>,
    tab: &mut Tab,
    drives: &[DriveInfo],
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
    let back_hint = keymap.hint(Command::Back);
    let forward_hint = keymap.hint(Command::Forward);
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
        let back = ui.add_enabled_ui(tab.can_go_back(), |ui| {
            skin::bar_button(ui, icons, None, "<", Tone::Silver, tr!("Back"))
                .on_hover_text(&back_hint)
        });
        if back.inner.clicked() {
            actions.push(Action::Back { panel: panel_idx });
        }
        let forward = ui.add_enabled_ui(tab.can_go_forward(), |ui| {
            skin::bar_button(ui, icons, None, ">", Tone::Silver, tr!("Forward"))
                .on_hover_text(&forward_hint)
        });
        if forward.inner.clicked() {
            actions.push(Action::Forward { panel: panel_idx });
        }
        if prefs.show_drive_bar {
            let home = std::env::home_dir();
            for drive in drives {
                let trimmed = drive.root.trim_end_matches(['\\', '/']);
                let fallback = if trimmed.is_empty() { "/" } else { trimmed };
                // 掛載點只顯示最後一段名稱（例如 /Volumes/USB -> USB）；
                // Linux GVFS SMB 掛載則精簡為 `server/share`。
                let last = fallback
                    .rsplit(['/', '\\'])
                    .find(|s| !s.is_empty())
                    .unwrap_or(fallback);
                let gvfs_label = crate::core::smb_native::parse_gvfs_smb_dirname(last)
                    .map(|g| format!("{}/{}", g.server, g.share));
                let (icon, label): (Icon, &str) = if home.as_deref() == Some(Path::new(&drive.root))
                {
                    (Icon::Folder, tr!("Home"))
                } else if let Some(short) = gvfs_label.as_deref() {
                    (Icon::Drive, short)
                } else {
                    (Icon::Drive, last)
                };
                if skin::bar_button(ui, icons, Some(icon), label, Tone::Silver, label)
                    .on_hover_text(format!("{} ({})", drive.root, drive.kind))
                    .clicked()
                {
                    actions.push(Action::NavigatePath {
                        panel: panel_idx,
                        path: PathBuf::from(&drive.root),
                    });
                }
            }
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
        if ui.available_width() - reserve < 120.0 {
            ui.end_row();
        }
        let avail = (ui.available_width() - reserve).max(90.0);
        let in_archive_path = tab.is_archive();
        let resp = skin::field_sized(
            ui,
            [avail, 21.0],
            egui::TextEdit::singleline(&mut tab.path_input)
                .font(TextStyle::Monospace)
                .hint_text(tr!("Path - press Enter to go")),
        );
        if focus_this_path {
            resp.request_focus();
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
        }
        if resp.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
            tab.path_input = tab.display_path();
            resp.surrender_focus();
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

/// 縮圖網格檢視；回傳本幀的垂直捲動位置。
fn render_thumbnail_grid(
    ui: &mut egui::Ui,
    list: &FileListView<'_>,
    thumbnails: &mut ThumbnailCache,
    out: &mut PanelOutput,
) -> f32 {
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
    if let Some(offset_y) = pending_scroll {
        scroll = scroll.vertical_scroll_offset(offset_y);
    } else if need_scroll && !entries.is_empty() {
        let cursor_row = cursor / cols;
        let pitch = THUMB_CELL_H + ui.spacing().item_spacing.y;
        let row_top = cursor_row as f32 * pitch;
        // 游標列已可見時不捲動，超出範圍才捲到剛好可見。
        let lowest = (row_top + THUMB_CELL_H - table_height).clamp(0.0, row_top);
        scroll = scroll.vertical_scroll_offset(tab.scroll_offset_y.clamp(lowest, row_top));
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
    latest_scroll_y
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
    let (card_rect, resp) =
        ui.allocate_exact_size(Vec2::new(THUMB_CELL_W, THUMB_CELL_H), egui::Sense::click());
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
        (false, false) => normal_color,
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
    let toggle_click = resp.ctx.input(|i| i.modifiers.command || i.modifiers.ctrl);
    if resp.clicked() {
        if toggle_click {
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
    if resp.double_clicked() && !prefs.single_click_open && !toggle_click {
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

/// 完整或精簡表格檢視；回傳本幀的垂直捲動位置。
fn render_file_table(
    ui: &mut egui::Ui,
    list: &FileListView<'_>,
    inline_rename: &mut Option<InlineRenameState>,
    out: &mut PanelOutput,
) -> f32 {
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
    let col_widths_key: Vec<(ColumnKind, u32)> = active_cols
        .iter()
        .map(|&c| (c, prefs.col_width(c).round() as u32))
        .collect();
    // 表格畫在不向父層回報尺寸的子 Ui：欄寬加總超過面板時裁切，
    // 避免可調整寬度的左面板被內容撐寬、把右面板擠掉。
    let table_area = ui.available_rect_before_wrap();
    let mut table_ui = ui.new_child(egui::UiBuilder::new().max_rect(table_area));
    table_ui.shrink_clip_rect(table_area);
    let mut builder = TableBuilder::new(&mut table_ui)
        .id_salt((table_id, view_mode, col_widths_key))
        .striped(prefs.striped_rows)
        .resizable(true)
        .sense(egui::Sense::click())
        .cell_layout(Layout::left_to_right(Align::Center))
        .auto_shrink(egui::Vec2b::new(false, false))
        // Name 欄不可拖曳：egui_extras 每幀會把非 resizable 的 remainder
        // 欄重算為剩餘寬度，面板變窄時由 Name 欄吸收，其他欄不會被擠出面板。
        .column(
            Column::remainder()
                .at_least(120.0)
                .clip(true)
                .resizable(false),
        );
    for &col in &active_cols {
        builder = builder.column(Column::initial(prefs.col_width(col)).clip(true));
    }
    if let Some(offset_y) = pending_scroll {
        builder = builder.vertical_scroll_offset(offset_y);
    } else if need_scroll {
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
    let scroll_out = builder
        .header(20.0, |mut header| {
            let mut sort_header_col = |header: &mut TableRow<'_, '_>,
                                       label: &str,
                                       col: SortColumn| {
                let text = sort_header_label(label, col, sort_col, sort_order);
                let is_active = col == sort_col;
                let mut inner_clicked = false;
                let (_, cell_resp) = header.col(|ui| {
                    let rect = ui.max_rect();
                    let paint_rect = header_outer_rect(ui, rect);
                    // 先只依文字寬度配置無互動佔位，讓表格雙擊分隔線自動調寬時不會被整格寬度撐住。
                    let galley = egui::WidgetText::from(RichText::new(&text).strong()).into_galley(
                        ui,
                        Some(egui::TextWrapMode::Truncate),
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
            };
            sort_header_col(&mut header, tr!("Name"), SortColumn::Name);
            for &col in &active_cols {
                match col {
                    ColumnKind::Ext => {
                        sort_header_col(&mut header, tr!("Ext"), SortColumn::Ext);
                    }
                    ColumnKind::Size => {
                        sort_header_col(&mut header, tr!("Size"), SortColumn::Size);
                    }
                    ColumnKind::Date => {
                        sort_header_col(&mut header, tr!("Date"), SortColumn::Date);
                    }
                    ColumnKind::Attr => {
                        header.col(|ui| {
                            let paint_rect = header_outer_rect(ui, ui.max_rect());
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
    latest_scroll_y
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
        (false, false) => normal_color,
    };

    let mut name_col_rect = egui::Rect::NOTHING;
    let is_editing_this_row = inline_rename.as_ref().is_some_and(|st| {
        st.panel == panel_idx && st.tab_idx == active_index && st.path == entry.path
    });

    row.col(|ui| {
        name_col_rect = ui.max_rect();
        let editing = inline_rename.as_mut().filter(|_| is_editing_this_row);
        render_name_cell(ui, list, entry, is_cursor, color, editing, out);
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
                    let ext = if entry.is_dir() {
                        ""
                    } else {
                        entry.extension.as_str()
                    };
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
                            "<DIR>".to_string()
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
        // Ctrl／Cmd 按住點擊：切換該列選取（非連續多選）。
        let toggle_click = response
            .ctx
            .input(|i| i.modifiers.command || i.modifiers.ctrl);
        if response.clicked() {
            if toggle_click {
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
        if response.double_clicked() && !prefs.single_click_open && !toggle_click {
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
fn render_name_cell(
    ui: &mut egui::Ui,
    list: &FileListView<'_>,
    entry: &FileEntry,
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
        ui.add(egui::Label::new(RichText::new(&entry.name).color(color)).truncate());
    }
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
            render_path_bar(ui, view, tab, &drives, focus_this_path, &mut out);

            ui.add_space(1.0);

            // File table. Reserve space for the status strip first.
            let status_height = 20.0;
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

            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width(), table_height),
                Layout::top_down(Align::Min),
                |ui| {
                    // 檔名等文字不可選取，點擊才會落到整列（選取檔案）而不是開始選文字。
                    ui.style_mut().interaction.selectable_labels = false;
                    latest_scroll_y = if view_mode == ViewMode::Thumbnails {
                        render_thumbnail_grid(ui, &list, thumbnails, &mut out)
                    } else {
                        render_file_table(ui, &list, inline_rename, &mut out)
                    };
                },
            );
            tab.scroll_offset_y = latest_scroll_y;
            if need_scroll {
                tab.scroll_to_cursor = false;
            }

            // Status strip
            render_status_strip(ui, tab, &quick_search);
        }

        let PanelOutput {
            actions,
            menu_actions,
            mut inline_event,
            inline_drawn,
        } = out;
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
        if let Some(event) = inline_event {
            self.handle_inline_rename_event(event);
        }
        for action in menu_actions {
            self.apply_context_menu_action(ui.ctx(), action);
        }
    }
}
