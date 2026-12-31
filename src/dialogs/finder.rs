//! Find Files 對話框：搜尋條件、背景搜尋與結果清單。

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui::{self, Align, Align2, Layout, RichText, TextStyle, Vec2};

use crate::app::{Outcome, error_red, resolve_typed_path, text_gray};
use crate::core::duplicates::{find_duplicates, reclaimable_bytes};
use crate::core::format::{display_path, format_size, format_size_short};
use crate::core::search::{
    AgeUnit, AttrFilter, AttrState, SearchMatch, SearchProgress, SearchQuery, SearchResult,
    SizeUnit, compile_regex, is_match_all_mask, parse_date_range, search_files,
};
use crate::dialogs::focus::{autofocus, enter_pressed, whole};
use crate::skin::{self, Tone};

/// Find Files 對話框分頁。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FinderTab {
    General,
    Advanced,
}

/// Find Files 進階篩選條件狀態（大小 / 日期 / 屬性）。
#[derive(Clone, Debug)]
pub(crate) struct FinderAdvanced {
    /// 啟用修改日期區間篩選（YYYY-MM-DD）。
    pub(crate) use_date_range: bool,
    pub(crate) date_from: String,
    pub(crate) date_to: String,
    /// 啟用「不早於」相對時間篩選。
    pub(crate) use_not_older: bool,
    pub(crate) not_older_value: String,
    pub(crate) not_older_unit: AgeUnit,
    /// 啟用檔案大小上下限篩選。
    pub(crate) use_size: bool,
    pub(crate) min_size: String,
    pub(crate) min_size_unit: SizeUnit,
    pub(crate) max_size: String,
    pub(crate) max_size_unit: SizeUnit,
    /// 啟用檔案屬性三態篩選。
    pub(crate) use_attributes: bool,
    pub(crate) attributes: AttrFilter,
}

impl Default for FinderAdvanced {
    fn default() -> Self {
        Self {
            use_date_range: false,
            date_from: String::new(),
            date_to: String::new(),
            use_not_older: false,
            not_older_value: "7".to_string(),
            not_older_unit: AgeUnit::Days,
            use_size: false,
            min_size: String::new(),
            min_size_unit: SizeUnit::Kilobytes,
            max_size: String::new(),
            max_size_unit: SizeUnit::Megabytes,
            use_attributes: false,
            attributes: AttrFilter::default(),
        }
    }
}

impl FinderAdvanced {
    /// 是否有任一進階條件處於啟用狀態。
    pub(crate) fn is_active(&self) -> bool {
        self.use_date_range || self.use_not_older || self.use_size || self.use_attributes
    }
}

pub(crate) struct FinderDialog {
    pub(crate) panel: usize,
    pub(crate) base_dir: PathBuf,
    pub(crate) tab: FinderTab,
    pub(crate) root: String,
    pub(crate) mask: String,
    pub(crate) contains: String,
    pub(crate) mask_regex: bool,
    pub(crate) contains_regex: bool,
    pub(crate) duplicates: bool,
    /// 目前結果中讀不到內容的檔案數。
    pub(crate) unreadable: u64,
    pub(crate) case_sensitive: bool,
    pub(crate) include_subdirs: bool,
    pub(crate) advanced: FinderAdvanced,
    pub(crate) running: Option<FinderRunning>,
    pub(crate) results: Vec<SearchMatch>,
    pub(crate) selected: Option<usize>,
    pub(crate) stats: SearchProgress,
    pub(crate) error: Option<String>,
    pub(crate) finished: bool,
    pub(crate) truncated: bool,
    pub(crate) cancelled: bool,
}

pub(crate) struct FinderRunning {
    receiver: Receiver<FinderEvent>,
    pub(crate) cancel: Arc<AtomicBool>,
}

enum FinderEvent {
    Progress(SearchProgress),
    Finished(Result<SearchResult, String>),
}

/// 解析並驗證進階大小欄位（空白回傳 `Ok(None)`）。
fn parse_size_bound(text: &str, unit: SizeUnit, field_label: &str) -> Result<Option<u64>, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let value: u64 = trimmed
        .parse()
        .map_err(|_| tr!("Invalid {} value: '{}'.", field_label, trimmed))?;
    let bytes = unit
        .to_bytes(value)
        .ok_or_else(|| tr!("{} value is too large.", field_label))?;
    Ok(Some(bytes))
}

/// 已啟用的正則欄位若有語法錯誤，傳回錯誤訊息。
fn regex_error(dialog: &FinderDialog) -> Option<String> {
    let mask = dialog.mask.trim();
    let check_mask = dialog.mask_regex && !is_match_all_mask(mask);
    [
        (check_mask, mask),
        (dialog.contains_regex, dialog.contains.as_str()),
    ]
    .into_iter()
    .filter(|(enabled, _)| *enabled)
    .find_map(|(_, pattern)| compile_regex(pattern, dialog.case_sensitive).err())
}

/// 依 `FinderDialog` 欄位建構並驗證 `SearchQuery`。
fn build_finder_query(dialog: &FinderDialog) -> Result<SearchQuery, String> {
    let root_text = dialog.root.trim().trim_matches('"');
    if root_text.is_empty() {
        return Err(tr!("Enter a search root folder.").to_string());
    }
    let root = resolve_typed_path(&dialog.base_dir, root_text);
    if !root.is_dir() {
        return Err(tr!("Search root not found: {}", display_path(&root)));
    }

    let adv = &dialog.advanced;
    let mut modified_after: Option<std::time::SystemTime> = None;
    let mut modified_before: Option<std::time::SystemTime> = None;

    if adv.use_date_range {
        let (from, to) = parse_date_range(&adv.date_from, &adv.date_to)?;
        modified_after = from;
        modified_before = to;
    }

    if adv.use_not_older {
        let trimmed = adv.not_older_value.trim();
        let value: u64 = trimmed
            .parse()
            .map_err(|_| tr!("Invalid 'Not older than' value: '{}'.", trimmed))?;
        if value == 0 {
            return Err(tr!("'Not older than' must be at least 1.").to_string());
        }
        let duration = adv
            .not_older_unit
            .to_duration(value)
            .ok_or_else(|| tr!("'Not older than' value is too large.").to_string())?;
        let cutoff = std::time::SystemTime::now()
            .checked_sub(duration)
            .unwrap_or(std::time::UNIX_EPOCH);
        modified_after = Some(match modified_after {
            Some(existing) if existing > cutoff => existing,
            _ => cutoff,
        });
    }

    if let (Some(after), Some(before)) = (modified_after, modified_before)
        && after > before
    {
        return Err(tr!("Start date must not be after end date.").to_string());
    }

    let (min_size, max_size) = if adv.use_size {
        let min = parse_size_bound(&adv.min_size, adv.min_size_unit, tr!("Min size"))?;
        let max = parse_size_bound(&adv.max_size, adv.max_size_unit, tr!("Max size"))?;
        if let (Some(lo), Some(hi)) = (min, max)
            && lo > hi
        {
            return Err(tr!("Min size must not exceed max size.").to_string());
        }
        (min, max)
    } else {
        (None, None)
    };

    let attributes = if adv.use_attributes {
        adv.attributes
    } else {
        AttrFilter::default()
    };

    if let Some(err) = regex_error(dialog) {
        return Err(err);
    }

    Ok(SearchQuery {
        root,
        mask_regex: dialog.mask_regex,
        contains_regex: dialog.contains_regex,
        mask: if dialog.mask.trim().is_empty() {
            "*.*".to_string()
        } else {
            dialog.mask.trim().to_string()
        },
        contains: if dialog.contains_regex {
            dialog.contains.clone()
        } else {
            dialog.contains.trim().to_string()
        },
        case_sensitive: dialog.case_sensitive,
        include_subdirs: dialog.include_subdirs,
        max_results: 5000,
        min_size,
        max_size,
        modified_after,
        modified_before,
        attributes,
    })
}

/// 依三態屬性渲染循環切換按鈕（`Any` 銀色 / `Yes` 藍色 / `No` 紅色）。
fn render_attr_toggle(ui: &mut egui::Ui, label: &str, state: &mut AttrState) {
    let tone = match *state {
        AttrState::Any => Tone::Silver,
        AttrState::Required => Tone::Blue,
        AttrState::Excluded => Tone::Red,
    };
    let text = format!("{}: {}", label, state.label());
    if skin::button_tone(ui, &text, tone).clicked() {
        *state = state.cycle();
    }
}

fn start_finder_search(ctx: &egui::Context, dialog: &mut FinderDialog) {
    let query = match build_finder_query(dialog) {
        Ok(q) => q,
        Err(err) => {
            dialog.error = Some(err);
            return;
        }
    };
    let (tx, rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_worker = cancel.clone();
    let duplicates = dialog.duplicates;
    let ctx_worker = ctx.clone();
    dialog.running = Some(FinderRunning {
        receiver: rx,
        cancel,
    });
    dialog.results.clear();
    dialog.selected = None;
    dialog.error = None;
    dialog.finished = false;
    dialog.truncated = false;
    dialog.cancelled = false;
    dialog.stats = SearchProgress::default();
    thread::spawn(move || {
        let progress_tx = tx.clone();
        let repaint = ctx_worker.clone();
        let mut last = Instant::now() - Duration::from_secs(1);
        let mut callback = move |p: &SearchProgress| {
            if last.elapsed() >= Duration::from_millis(80) {
                last = Instant::now();
                let _ = progress_tx.send(FinderEvent::Progress(p.clone()));
                repaint.request_repaint();
            }
        };
        let search = if duplicates {
            find_duplicates
        } else {
            search_files
        };
        let result = search(&query, &cancel_worker, &mut callback).map_err(|err| err.to_string());
        let _ = tx.send(FinderEvent::Finished(result));
        ctx_worker.request_repaint();
    });
}

/// 繪製 Find Files 對話框，並接收背景搜尋的進度與結果。
pub(crate) fn render_finder_dialog(ctx: &egui::Context, dialog: &mut FinderDialog) -> Outcome {
    let mut finished: Option<Result<SearchResult, String>> = None;
    if let Some(running) = &dialog.running {
        loop {
            match running.receiver.try_recv() {
                Ok(FinderEvent::Progress(p)) => dialog.stats = p,
                Ok(FinderEvent::Finished(result)) => {
                    finished = Some(result);
                    break;
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    finished = Some(Err(tr!("Search worker ended unexpectedly").to_string()));
                    break;
                }
            }
        }
    }
    if let Some(result) = finished {
        dialog.running = None;
        match result {
            Ok(result) => {
                dialog.results = result.matches;
                dialog.truncated = result.truncated;
                dialog.cancelled = result.cancelled;
                dialog.unreadable = result.unreadable;
                dialog.stats = SearchProgress {
                    dirs_scanned: result.dirs_scanned,
                    files_scanned: result.files_scanned,
                    matches: dialog.results.len() as u64,
                    ..SearchProgress::default()
                };
                dialog.selected = if dialog.results.is_empty() {
                    None
                } else {
                    Some(0)
                };
                dialog.finished = true;
            }
            Err(err) => {
                dialog.error = Some(err);
                dialog.finished = true;
            }
        }
    }
    if dialog.running.is_some() {
        ctx.request_repaint_after(Duration::from_millis(100));
    }

    let mut outcome = Outcome::Keep;
    egui::Window::new(tr!("Find Files"))
        .collapsible(false)
        .resizable(true)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_size([820.0, 600.0])
        .show(ctx, |ui| {
            let running = dialog.running.is_some();
            let mut start_requested = false;
            let mut cancel_requested = false;
            ui.horizontal(|ui| {
                if skin::button_tone(
                    ui,
                    tr!("General"),
                    if dialog.tab == FinderTab::General {
                        Tone::Blue
                    } else {
                        Tone::Silver
                    },
                )
                .clicked()
                {
                    dialog.tab = FinderTab::General;
                }
                if skin::button_tone(
                    ui,
                    tr!("Advanced"),
                    if dialog.tab == FinderTab::Advanced {
                        Tone::Blue
                    } else {
                        Tone::Silver
                    },
                )
                .clicked()
                {
                    dialog.tab = FinderTab::Advanced;
                }
                if dialog.advanced.is_active() {
                    ui.label(
                        RichText::new(tr!("(advanced filters active)"))
                            .small()
                            .color(text_gray()),
                    );
                    if skin::enabled_button(ui, !running, tr!("Clear advanced"), Tone::Silver)
                        .clicked()
                    {
                        dialog.advanced = FinderAdvanced::default();
                    }
                }
            });
            ui.add_space(4.0);
            ui.add_enabled_ui(!running, |ui| match dialog.tab {
                FinderTab::General => {
                    egui::Grid::new("finder_fields")
                        .num_columns(2)
                        .spacing([8.0, 4.0])
                        .show(ui, |ui| {
                            ui.label(tr!("Search in"));
                            skin::field(
                                ui,
                                egui::TextEdit::singleline(&mut dialog.root)
                                    .desired_width(520.0)
                                    .font(TextStyle::Monospace),
                            );
                            ui.end_row();
                            ui.label(tr!("File mask"));
                            ui.horizontal(|ui| {
                                let field = skin::field(
                                    ui,
                                    egui::TextEdit::singleline(&mut dialog.mask)
                                        .desired_width(300.0)
                                        .font(TextStyle::Monospace),
                                );
                                autofocus(ui, &field, || whole(&dialog.mask));
                                ui.push_id("mask_regex", |ui| {
                                    skin::checkbox(ui, &mut dialog.mask_regex, tr!("Regex"));
                                });
                            });
                            ui.end_row();
                            ui.label(tr!("Containing text"));
                            ui.horizontal(|ui| {
                                skin::field(
                                    ui,
                                    egui::TextEdit::singleline(&mut dialog.contains)
                                        .desired_width(420.0)
                                        .font(TextStyle::Monospace),
                                );
                                ui.push_id("contains_regex", |ui| {
                                    skin::checkbox(ui, &mut dialog.contains_regex, tr!("Regex"));
                                });
                            });
                            ui.end_row();
                            ui.label(tr!("Options"));
                            ui.horizontal(|ui| {
                                skin::checkbox(
                                    ui,
                                    &mut dialog.case_sensitive,
                                    tr!("Case sensitive"),
                                );
                                skin::checkbox(
                                    ui,
                                    &mut dialog.include_subdirs,
                                    tr!("Include subfolders"),
                                );
                                skin::checkbox(
                                    ui,
                                    &mut dialog.duplicates,
                                    tr!("Find duplicate files (same content)"),
                                );
                            });
                            ui.end_row();
                        });
                    if let Some(err) = regex_error(dialog) {
                        ui.label(RichText::new(err).monospace().small().color(error_red()));
                    }
                }
                FinderTab::Advanced => {
                    let adv = &mut dialog.advanced;
                    egui::Grid::new("finder_advanced_fields")
                        .num_columns(2)
                        .spacing([8.0, 6.0])
                        .show(ui, |ui| {
                            skin::checkbox(ui, &mut adv.use_date_range, tr!("Date between"));
                            ui.add_enabled_ui(adv.use_date_range, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(tr!("From"));
                                    skin::field(
                                        ui,
                                        egui::TextEdit::singleline(&mut adv.date_from)
                                            .desired_width(110.0)
                                            .hint_text("YYYY-MM-DD")
                                            .font(TextStyle::Monospace),
                                    );
                                    ui.label(tr!("To"));
                                    skin::field(
                                        ui,
                                        egui::TextEdit::singleline(&mut adv.date_to)
                                            .desired_width(110.0)
                                            .hint_text("YYYY-MM-DD")
                                            .font(TextStyle::Monospace),
                                    );
                                });
                            });
                            ui.end_row();

                            skin::checkbox(ui, &mut adv.use_not_older, tr!("Not older than"));
                            ui.add_enabled_ui(adv.use_not_older, |ui| {
                                ui.horizontal(|ui| {
                                    skin::field(
                                        ui,
                                        egui::TextEdit::singleline(&mut adv.not_older_value)
                                            .desired_width(72.0)
                                            .font(TextStyle::Monospace),
                                    );
                                    egui::ComboBox::from_id_salt("finder_age_unit")
                                        .selected_text(adv.not_older_unit.label())
                                        .width(110.0)
                                        .show_ui(ui, |ui| {
                                            for unit in AgeUnit::ALL {
                                                ui.selectable_value(
                                                    &mut adv.not_older_unit,
                                                    unit,
                                                    unit.label(),
                                                );
                                            }
                                        });
                                });
                            });
                            ui.end_row();

                            skin::checkbox(ui, &mut adv.use_size, tr!("File size"));
                            ui.add_enabled_ui(adv.use_size, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(tr!("Min"));
                                    skin::field(
                                        ui,
                                        egui::TextEdit::singleline(&mut adv.min_size)
                                            .desired_width(80.0)
                                            .font(TextStyle::Monospace),
                                    );
                                    egui::ComboBox::from_id_salt("finder_min_size_unit")
                                        .selected_text(adv.min_size_unit.label())
                                        .width(56.0)
                                        .show_ui(ui, |ui| {
                                            for unit in SizeUnit::ALL {
                                                ui.selectable_value(
                                                    &mut adv.min_size_unit,
                                                    unit,
                                                    unit.label(),
                                                );
                                            }
                                        });
                                    ui.add_space(6.0);
                                    ui.label(tr!("Max"));
                                    skin::field(
                                        ui,
                                        egui::TextEdit::singleline(&mut adv.max_size)
                                            .desired_width(80.0)
                                            .font(TextStyle::Monospace),
                                    );
                                    egui::ComboBox::from_id_salt("finder_max_size_unit")
                                        .selected_text(adv.max_size_unit.label())
                                        .width(56.0)
                                        .show_ui(ui, |ui| {
                                            for unit in SizeUnit::ALL {
                                                ui.selectable_value(
                                                    &mut adv.max_size_unit,
                                                    unit,
                                                    unit.label(),
                                                );
                                            }
                                        });
                                });
                            });
                            ui.end_row();

                            skin::checkbox(ui, &mut adv.use_attributes, tr!("Attributes"));
                            ui.add_enabled_ui(adv.use_attributes, |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    render_attr_toggle(
                                        ui,
                                        tr!("Directory"),
                                        &mut adv.attributes.directory,
                                    );
                                    render_attr_toggle(
                                        ui,
                                        tr!("Hidden"),
                                        &mut adv.attributes.hidden,
                                    );
                                    render_attr_toggle(
                                        ui,
                                        tr!("Read-only"),
                                        &mut adv.attributes.readonly,
                                    );
                                    render_attr_toggle(
                                        ui,
                                        tr!("Archive"),
                                        &mut adv.attributes.archive,
                                    );
                                    render_attr_toggle(
                                        ui,
                                        tr!("System"),
                                        &mut adv.attributes.system,
                                    );
                                });
                            });
                            ui.end_row();
                        });
                }
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if skin::enabled_button(ui, !running, tr!("Search"), Tone::Blue)
                    .on_hover_text(tr!("Finds at most 5000 matches"))
                    .clicked()
                    || (!running && enter_pressed(ctx))
                {
                    start_requested = true;
                }
                if skin::enabled_button(ui, running, tr!("Cancel search"), Tone::Silver).clicked() {
                    cancel_requested = true;
                }
                if skin::button(ui, tr!("Close")).clicked() {
                    if let Some(running) = &dialog.running {
                        running.cancel.store(true, Ordering::Relaxed);
                    }
                    outcome = Outcome::Close;
                }
            });
            if cancel_requested && let Some(running) = &dialog.running {
                running.cancel.store(true, Ordering::Relaxed);
            }
            if start_requested {
                start_finder_search(ctx, dialog);
            }
            if let Some(err) = &dialog.error {
                ui.colored_label(error_red(), err);
            }
            if dialog.running.is_some() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    if dialog.stats.compare_total > 0 {
                        ui.label(tr!(
                            "Comparing contents: {} / {}",
                            format_size_short(dialog.stats.compared),
                            format_size_short(dialog.stats.compare_total)
                        ));
                    } else {
                        ui.label(tr!(
                            "Searching: {} folder(s), {} file(s), {} match(es)",
                            dialog.stats.dirs_scanned,
                            dialog.stats.files_scanned,
                            dialog.stats.matches
                        ));
                    }
                });
                if !dialog.stats.current_dir.is_empty() {
                    ui.add(
                        egui::Label::new(
                            RichText::new(&dialog.stats.current_dir)
                                .small()
                                .color(text_gray()),
                        )
                        .truncate(),
                    );
                }
            } else if dialog.finished && dialog.error.is_none() {
                // 依實際結果判斷，搜尋後切換選項不影響已有的結果。
                if let Some(groups) = dialog.results.last().and_then(|m| m.group) {
                    ui.label(tr!(
                        "Found {} duplicate group(s), {} file(s), up to {} can be freed",
                        groups,
                        dialog.results.len(),
                        format_size_short(reclaimable_bytes(&dialog.results))
                    ));
                } else {
                    ui.label(tr!(
                        "Found {} match(es){}",
                        dialog.results.len(),
                        if dialog.truncated {
                            tr!(" (result limit reached)")
                        } else {
                            ""
                        }
                    ));
                }
                if dialog.unreadable > 0 {
                    ui.colored_label(
                        error_red(),
                        tr!("{} file(s) could not be read.", dialog.unreadable),
                    );
                }
                if dialog.cancelled {
                    ui.colored_label(error_red(), tr!("Search cancelled - partial results."));
                }
            }
            ui.separator();
            let mut clicked_idx: Option<usize> = None;
            let mut activated: Option<(usize, PathBuf, bool)> = None;
            // 最多 5000 筆：只繪製可見的列（列高與 skin::selectable_row 相同）。
            let row_height = {
                let font = TextStyle::Monospace.resolve(ui.style());
                (ui.fonts_mut(|f| f.row_height(&font)) + 5.0).max(20.0)
                    + ui.spacing().item_spacing.y
            };
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .max_height(220.0)
                .show_rows(ui, row_height, dialog.results.len(), |ui, rows| {
                    for (idx, item) in dialog
                        .results
                        .iter()
                        .enumerate()
                        .skip(rows.start)
                        .take(rows.len())
                    {
                        let label = if item.is_dir {
                            tr!("[DIR] {}", display_path(&item.path))
                        } else if let Some(line) = item.line_number {
                            tr!(
                                "{}  ({} bytes) line {}: {}",
                                display_path(&item.path),
                                format_size(item.size),
                                line,
                                item.line_preview.as_deref().unwrap_or("")
                            )
                        } else {
                            let text = format!(
                                "{}  ({})",
                                display_path(&item.path),
                                format_size(item.size)
                            );
                            match item.group {
                                Some(group) => format!("#{group}  {text}"),
                                None => text,
                            }
                        };
                        let response =
                            skin::selectable_row(ui, dialog.selected == Some(idx), &label);
                        if response.clicked() {
                            clicked_idx = Some(idx);
                        }
                        if response.double_clicked() {
                            activated = Some((idx, item.path.clone(), item.is_dir));
                        }
                    }
                    if dialog.results.is_empty() && dialog.finished && !running {
                        ui.label(tr!("No matches."));
                    }
                });
            if let Some(idx) = clicked_idx {
                dialog.selected = Some(idx);
            }
            if let Some((idx, path, is_dir)) = activated {
                dialog.selected = Some(idx);
                outcome = Outcome::SearchGoTo {
                    panel: dialog.panel,
                    path,
                    is_dir,
                };
            }
            ui.separator();
            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width(), 56.0),
                Layout::top_down(Align::Min),
                |ui| {
                    let selected_item = dialog.selected.and_then(|idx| dialog.results.get(idx));
                    if let Some(item) = selected_item {
                        ui.add(
                            egui::Label::new(
                                RichText::new(tr!("Selected: {}", display_path(&item.path)))
                                    .small()
                                    .color(text_gray()),
                            )
                            .truncate(),
                        );
                    } else {
                        ui.label(
                            RichText::new(tr!("Run a search and select a result."))
                                .small()
                                .color(text_gray()),
                        );
                    }
                    ui.horizontal(|ui| {
                        let has_selected = selected_item.is_some();
                        let is_file = selected_item.map(|item| !item.is_dir).unwrap_or(false);
                        if skin::enabled_button(ui, has_selected, tr!("Go to folder"), Tone::Silver)
                            .clicked()
                            && let Some(item) = selected_item
                        {
                            outcome = Outcome::SearchGoTo {
                                panel: dialog.panel,
                                path: item.path.clone(),
                                is_dir: item.is_dir,
                            };
                        }
                        if skin::enabled_button(ui, is_file, tr!("View"), Tone::Silver).clicked()
                            && let Some(item) = selected_item
                        {
                            outcome = Outcome::SearchView {
                                path: item.path.clone(),
                            };
                        }
                        let can_feed = !running && !dialog.results.is_empty();
                        if skin::enabled_button(ui, can_feed, tr!("Feed to listbox"), Tone::Blue)
                            .clicked()
                        {
                            let root = resolve_typed_path(&dialog.base_dir, dialog.root.trim());
                            let mask = dialog.mask.trim();
                            let mask = if mask.is_empty() { "*.*" } else { mask };
                            let contains = dialog.contains.trim();
                            let query_label = if contains.is_empty() {
                                mask.to_string()
                            } else {
                                format!("{mask} | {contains}")
                            };
                            outcome = Outcome::SearchFeed {
                                panel: dialog.panel,
                                root,
                                query_label,
                                results: dialog.results.clone(),
                            };
                        }
                    });
                },
            );
        });
    outcome
}
