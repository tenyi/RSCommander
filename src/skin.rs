//! 擬物化（iOS 5 時代風格）介面外觀：金屬漸層工具列、光澤按鈕與浮雕文字。
//!
//! egui 內建的元件只能填單色，這裡以自訂網格（mesh）畫垂直漸層的圓角矩形，
//! 再疊上高光線、描邊與文字陰影，做出立體感。

use eframe::egui::{
    Color32, Context, CornerRadius, Pos2, Rect, Response, Role, Sense, Shadow, Shape, Stroke,
    StrokeKind, TextEdit, TextStyle, Ui, Vec2, Visuals, WidgetInfo, epaint::Mesh,
};

use std::cell::Cell;

use crate::icons::{Icon, IconSet};

thread_local! {
    /// 目前是否為深色外觀；由 App 依設定（跟隨系統 / 淺色 / 深色）切換。
    /// 只在 UI 執行緒讀寫；每個執行緒各自一份，平行執行的測試才不會互相影響。
    static DARK: Cell<bool> = const { Cell::new(false) };
}

pub fn set_dark(dark: bool) {
    DARK.set(dark);
}

pub fn is_dark() -> bool {
    DARK.get()
}

/// 依外觀選色：(淺色, 深色)。
fn pick(light: u32, dark: u32) -> Color32 {
    rgb(if is_dark() { dark } else { light })
}

/// 按鈕下緣的刻痕／浮雕反光色。
fn emboss() -> Color32 {
    if is_dark() {
        Color32::from_white_alpha(14)
    } else {
        Color32::from_white_alpha(140)
    }
}

/// 光澤按鈕的色調。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    /// 一般按鈕：銀白色。
    Silver,
    /// 強調 / 作用中：藍色。
    Blue,
    /// 危險動作（刪除）：紅色。
    Red,
    /// 執行：綠色。
    Green,
}

struct Palette {
    stops: [Color32; 4],
    border: Color32,
    text: Color32,
    text_shadow: Color32,
    shadow_dy: f32,
}

fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

fn palette(tone: Tone) -> Palette {
    let (stops, border, light_text) = match tone {
        Tone::Silver if is_dark() => ([0x62676F, 0x50555C, 0x43474E, 0x383C42], 0x1C1F23, true),
        Tone::Silver => ([0xFFFFFF, 0xEEF1F5, 0xDCE1E8, 0xC6CDD6], 0x7F8A97, false),
        Tone::Blue => ([0x9CC2F2, 0x6496DC, 0x3F74C8, 0x2B5DAE], 0x1F4483, true),
        Tone::Red => ([0xF7A3A3, 0xE45A5A, 0xCF2C2C, 0xAE1C1C], 0x6E0E0E, true),
        Tone::Green => ([0xA8E48A, 0x62C043, 0x40A526, 0x2C8A17], 0x1D5C0F, true),
    };
    let (text, text_shadow, shadow_dy) = if light_text {
        (Color32::WHITE, Color32::from_black_alpha(120), -1.0)
    } else {
        (rgb(0x26313D), Color32::from_white_alpha(210), 1.0)
    };
    Palette {
        stops: stops.map(rgb),
        border: rgb(border),
        text,
        text_shadow,
        shadow_dy,
    }
}

pub fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_premultiplied(
        l(a.r(), b.r()),
        l(a.g(), b.g()),
        l(a.b(), b.b()),
        l(a.a(), b.a()),
    )
}

fn color_at(stops: &[(f32, Color32)], t: f32) -> Color32 {
    let Some(first) = stops.first() else {
        return Color32::TRANSPARENT;
    };
    if t <= first.0 {
        return first.1;
    }
    for pair in stops.windows(2) {
        let (t0, c0) = pair[0];
        let (t1, c1) = pair[1];
        if t <= t1 {
            let span = (t1 - t0).max(1e-6);
            return lerp_color(c0, c1, (t - t0) / span);
        }
    }
    stops[stops.len() - 1].1
}

/// 垂直多段漸層的圓角矩形；`stops` 為 (0..=1 的位置, 顏色)，依位置排序。
pub fn gradient_shape(rect: Rect, radius: f32, stops: &[(f32, Color32)]) -> Shape {
    let h = rect.height().max(1e-3);
    let r = radius
        .min(rect.height() * 0.5)
        .min(rect.width() * 0.5)
        .max(0.0);
    let mut ts: Vec<f32> = vec![0.0, 1.0];
    if r > 0.0 {
        const STEPS: usize = 6;
        for i in 0..=STEPS {
            let a = i as f32 / STEPS as f32 * r / h;
            ts.push(a);
            ts.push(1.0 - a);
        }
    }
    ts.extend(stops.iter().map(|s| s.0));
    ts.retain(|t| (0.0..=1.0).contains(t));
    ts.sort_by(|a, b| a.total_cmp(b));
    ts.dedup_by(|a, b| (*a - *b).abs() < 1e-4);

    let mut mesh = Mesh::default();
    for (i, &t) in ts.iter().enumerate() {
        let y = rect.top() + t * h;
        let dy = (y - rect.top()).min(rect.bottom() - y);
        let inset = if dy < r {
            r - (r * r - (r - dy) * (r - dy)).max(0.0).sqrt()
        } else {
            0.0
        };
        let c = color_at(stops, t);
        mesh.colored_vertex(Pos2::new(rect.left() + inset, y), c);
        mesh.colored_vertex(Pos2::new(rect.right() - inset, y), c);
        if i > 0 {
            let b = i as u32 * 2;
            mesh.add_triangle(b - 2, b - 1, b);
            mesh.add_triangle(b - 1, b + 1, b);
        }
    }
    Shape::mesh(mesh)
}

/// 金屬（銀色拉絲）工具列背景：上緣白色高光、下緣深色分隔線。
pub fn toolbar_shape(rect: Rect, top_edge: bool) -> Shape {
    let mut shapes = vec![gradient_shape(
        rect,
        0.0,
        &[
            (0.0, pick(0xF6F8FA, 0x4A4E55)),
            (0.5, pick(0xE1E6EC, 0x3B3F45)),
            (1.0, pick(0xC3CBD5, 0x2D3035)),
        ],
    )];
    shapes.push(Shape::line_segment(
        [
            rect.left_top() + Vec2::new(0.0, 0.5),
            rect.right_top() + Vec2::new(0.0, 0.5),
        ],
        Stroke::new(1.0, emboss_strong()),
    ));
    let edge_y = if top_edge {
        rect.top()
    } else {
        rect.bottom() - 0.5
    };
    shapes.push(Shape::line_segment(
        [
            Pos2::new(rect.left(), edge_y),
            Pos2::new(rect.right(), edge_y),
        ],
        Stroke::new(1.0, pick(0x7E8894, 0x141619)),
    ));
    Shape::Vec(shapes)
}

/// 在面板（`egui::Panel` 內容）底下鋪上金屬工具列背景；先保留繪圖順序，
/// 等內容排版完成知道實際高度後再填入，背景才會在按鈕下面。
pub fn with_toolbar_background<R>(
    ui: &mut Ui,
    margin: f32,
    top_edge: bool,
    content: impl FnOnce(&mut Ui) -> R,
) -> R {
    let slot = ui.painter().add(Shape::Noop);
    let result = content(ui);
    let rect =
        Rect::from_x_y_ranges(ui.max_rect().x_range(), ui.min_rect().y_range()).expand(margin);
    ui.painter().set(slot, toolbar_shape(rect, top_edge));
    result
}

/// 上緣高光線：淺色為純白，深色只留淡淡反光。
fn emboss_strong() -> Color32 {
    if is_dark() {
        Color32::from_white_alpha(40)
    } else {
        Color32::WHITE
    }
}

fn button_stops(p: &Palette, hovered: bool, pressed: bool) -> [(f32, Color32); 4] {
    let [a, b, c, d] = p.stops;
    if pressed {
        // 按下：顏色整體變暗並反轉亮暗，看起來往內凹。
        let dim = |col: Color32| lerp_color(col, Color32::BLACK, 0.18);
        return [(0.0, dim(d)), (0.5, dim(c)), (0.52, dim(b)), (1.0, dim(a))];
    }
    let lift = |col: Color32| {
        if hovered {
            lerp_color(col, Color32::WHITE, 0.18)
        } else {
            col
        }
    };
    [
        (0.0, lift(a)),
        (0.5, lift(b)),
        (0.52, lift(c)),
        (1.0, lift(d)),
    ]
}

/// iOS 5 風格的光澤按鈕（可帶左側圖示）。`a11y` 為無障礙 / 測試使用的完整標籤。
pub fn bar_button(
    ui: &mut Ui,
    icons: &IconSet,
    icon: Option<Icon>,
    text: &str,
    tone: Tone,
    a11y: &str,
) -> Response {
    glossy_button(ui, icon.map(|icon| (icons, icon)), text, tone, a11y, false)
}

/// 分頁按鈕的關閉鈕寬度。
const TAB_CLOSE_W: f32 = 14.0;

/// 分頁內嵌關閉鈕的位置（按鈕右側、右邊界內 9px）。
fn tab_close_rect(rect: Rect) -> Rect {
    Rect::from_center_size(
        Pos2::new(rect.right() - 9.0 - TAB_CLOSE_W * 0.5, rect.center().y),
        Vec2::splat(TAB_CLOSE_W),
    )
}

/// 資料夾分頁：`closable` 時右側內嵌 × 關閉鈕。
/// 回傳 (回應, 是否要求關閉)；點 × 或中鍵點分頁都算關閉，點 × 不算點分頁本身。
pub fn tab_button(
    ui: &mut Ui,
    icons: &IconSet,
    icon: Icon,
    text: &str,
    tone: Tone,
    closable: bool,
    close_hint: &str,
) -> (Response, bool) {
    let response = glossy_button(ui, Some((icons, icon)), text, tone, text, closable);
    if !closable {
        return (response, false);
    }
    let close_rect = tab_close_rect(response.rect);
    let over_close = |pos: Option<Pos2>| pos.is_some_and(|p| close_rect.contains(p));
    let close = response.middle_clicked()
        || (response.clicked() && over_close(response.interact_pointer_pos()));
    let response = if over_close(response.hover_pos()) {
        response.on_hover_text(close_hint)
    } else {
        response
    };
    (response, close)
}

/// 對話框用的銀色光澤按鈕；文字同時是無障礙標籤（取代 `ui.button`）。
pub fn button(ui: &mut Ui, text: &str) -> Response {
    glossy_button(ui, None, text, Tone::Silver, text, false)
}

/// 指定色調的對話框按鈕（主要動作用藍色、刪除用紅色）。
pub fn button_tone(ui: &mut Ui, text: &str, tone: Tone) -> Response {
    glossy_button(ui, None, text, tone, text, false)
}

/// 可停用的對話框按鈕（取代 `ui.add_enabled(enabled, Button::new(..))`）。
pub fn enabled_button(ui: &mut Ui, enabled: bool, text: &str, tone: Tone) -> Response {
    ui.add_enabled_ui(enabled, |ui| button_tone(ui, text, tone))
        .inner
}

fn glossy_button(
    ui: &mut Ui,
    icon: Option<(&IconSet, Icon)>,
    text: &str,
    tone: Tone,
    a11y: &str,
    closable: bool,
) -> Response {
    let font = TextStyle::Button.resolve(ui.style());
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_string(), font, Color32::PLACEHOLDER);
    let icon_size = 16.0;
    let icon_w = if icon.is_some() { icon_size + 4.0 } else { 0.0 };
    let pad = if text.is_empty() { 5.0 } else { 9.0 };
    let height = (galley.size().y + 8.0).max(22.0);
    let close_w = if closable { TAB_CLOSE_W + 4.0 } else { 0.0 };
    let size = Vec2::new(galley.size().x + icon_w + close_w + pad * 2.0, height);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let enabled = ui.is_enabled();
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, a11y));
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let p = palette(tone);
    let pressed = response.is_pointer_button_down_on();
    let radius = 5.0;
    let painter = ui.painter();
    // 底部的白色刻痕，讓按鈕像是嵌在工具列上。
    painter.rect_filled(rect.translate(Vec2::new(0.0, 1.0)), radius, emboss());
    painter.add(gradient_shape(
        rect,
        radius,
        &button_stops(&p, response.hovered(), pressed),
    ));
    if !pressed {
        let alpha = if tone == Tone::Silver && !is_dark() {
            255
        } else {
            90
        };
        painter.line_segment(
            [
                rect.left_top() + Vec2::new(radius, 1.5),
                rect.right_top() + Vec2::new(-radius, 1.5),
            ],
            Stroke::new(1.0, Color32::from_white_alpha(alpha)),
        );
    }
    painter.rect_stroke(rect, radius, Stroke::new(1.0, p.border), StrokeKind::Inside);

    let mut x = rect.left() + pad;
    if let Some((icons, icon)) = icon {
        let icon_rect = Rect::from_min_size(
            Pos2::new(x, rect.center().y - icon_size * 0.5),
            Vec2::splat(icon_size),
        );
        icons.paint(painter, icon_rect, icon, !enabled, false);
        x += icon_w;
    }
    let pos = Pos2::new(x, rect.center().y - galley.size().y * 0.5);
    let text_color = if enabled {
        p.text
    } else {
        p.text.gamma_multiply(0.5)
    };
    painter.galley(
        pos + Vec2::new(0.0, p.shadow_dy),
        galley.clone(),
        p.text_shadow,
    );
    painter.galley(pos, galley, text_color);
    if closable {
        let close_rect = tab_close_rect(rect);
        if response.hover_pos().is_some_and(|p| close_rect.contains(p)) {
            painter.rect_filled(close_rect, 3.0, text_color.gamma_multiply(0.25));
        }
        let c = close_rect.shrink(4.0);
        let stroke = Stroke::new(1.5, text_color);
        painter.line_segment([c.left_top(), c.right_bottom()], stroke);
        painter.line_segment([c.right_top(), c.left_bottom()], stroke);
    }
    response
}

/// 大圖示工具列項目：圖示在上、浮雕文字在下；滑過時出現玻璃光暈。
pub fn tool_item(ui: &mut Ui, icons: &IconSet, icon: Icon, label: &str, a11y: &str) -> Response {
    let font = TextStyle::Small.resolve(ui.style());
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font, Color32::PLACEHOLDER);
    let icon_size = 28.0;
    let width = (galley.size().x + 12.0).max(52.0);
    let height = icon_size + galley.size().y + 10.0;
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    let enabled = ui.is_enabled();
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, a11y));
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let painter = ui.painter();
    let pressed = response.is_pointer_button_down_on();
    if pressed {
        painter.add(gradient_shape(
            rect,
            6.0,
            &[
                (0.0, Color32::from_black_alpha(50)),
                (1.0, Color32::from_black_alpha(18)),
            ],
        ));
        painter.rect_stroke(
            rect,
            6.0,
            Stroke::new(1.0, Color32::from_black_alpha(70)),
            StrokeKind::Inside,
        );
    } else if response.hovered() {
        painter.add(gradient_shape(
            rect,
            6.0,
            &[
                (
                    0.0,
                    Color32::from_white_alpha(if is_dark() { 50 } else { 170 }),
                ),
                (
                    1.0,
                    Color32::from_white_alpha(if is_dark() { 10 } else { 40 }),
                ),
            ],
        ));
        painter.rect_stroke(
            rect,
            6.0,
            Stroke::new(
                1.0,
                Color32::from_white_alpha(if is_dark() { 60 } else { 200 }),
            ),
            StrokeKind::Inside,
        );
    }
    let nudge = if pressed { 1.0 } else { 0.0 };
    let icon_rect = Rect::from_min_size(
        Pos2::new(rect.center().x - icon_size * 0.5, rect.top() + 3.0 + nudge),
        Vec2::splat(icon_size),
    );
    icons.paint(painter, icon_rect, icon, !enabled, false);
    let pos = Pos2::new(
        rect.center().x - galley.size().x * 0.5,
        icon_rect.bottom() + 2.0,
    );
    let (shadow, dy) = if is_dark() {
        (Color32::from_black_alpha(160), -1.0)
    } else {
        (Color32::from_white_alpha(220), 1.0)
    };
    painter.galley(pos + Vec2::new(0.0, dy), galley.clone(), shadow);
    painter.galley(pos, galley, pick(0x2A3542, 0xE4E8ED));
    response
}

/// 細長的立體分隔線（工具列群組之間）。
pub fn separator(ui: &mut Ui, height: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(6.0, height), Sense::hover());
    let x = rect.center().x;
    let painter = ui.painter();
    painter.line_segment(
        [
            Pos2::new(x, rect.top() + 4.0),
            Pos2::new(x, rect.bottom() - 4.0),
        ],
        Stroke::new(1.0, pick(0x9AA3AE, 0x1C1F23)),
    );
    painter.line_segment(
        [
            Pos2::new(x + 1.0, rect.top() + 4.0),
            Pos2::new(x + 1.0, rect.bottom() - 4.0),
        ],
        Stroke::new(1.0, emboss_strong()),
    );
}

/// [`checkbox`] 所需的寬度。
pub fn checkbox_width(ui: &Ui, text: &str) -> f32 {
    let font = TextStyle::Body.resolve(ui.style());
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_string(), font, Color32::PLACEHOLDER);
    let gap = if text.is_empty() { 0.0 } else { CHECKBOX_GAP };
    CHECKBOX_SIZE + gap + galley.size().x
}

const CHECKBOX_SIZE: f32 = 16.0;
const CHECKBOX_GAP: f32 = 5.0;

/// 擬物化核取方塊：未勾選為銀色光澤方塊，勾選後變藍色並帶白色勾號
/// （取代 `ui.checkbox`）。
pub fn checkbox(ui: &mut Ui, checked: &mut bool, text: impl AsRef<str>) -> Response {
    let text = text.as_ref();
    let font = TextStyle::Body.resolve(ui.style());
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_string(), font, Color32::PLACEHOLDER);
    let box_size = CHECKBOX_SIZE;
    let gap = if text.is_empty() { 0.0 } else { CHECKBOX_GAP };
    let size = Vec2::new(
        checkbox_width(ui, text),
        galley.size().y.max(box_size + 2.0),
    );
    let (rect, mut response) = ui.allocate_exact_size(size, Sense::click());
    if response.clicked() {
        *checked = !*checked;
        response.mark_changed();
    }
    let enabled = ui.is_enabled();
    let value = *checked;
    response.widget_info(|| WidgetInfo::selected(Role::CheckBox, enabled, value, text));
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let tone = if value { Tone::Blue } else { Tone::Silver };
    let p = palette(tone);
    let pressed = response.is_pointer_button_down_on();
    let box_rect = Rect::from_min_size(
        Pos2::new(rect.left(), rect.center().y - box_size * 0.5),
        Vec2::splat(box_size),
    );
    let radius = 4.0;
    let painter = ui.painter();
    painter.rect_filled(box_rect.translate(Vec2::new(0.0, 1.0)), radius, emboss());
    painter.add(gradient_shape(
        box_rect,
        radius,
        &button_stops(&p, response.hovered(), pressed),
    ));
    painter.rect_stroke(
        box_rect,
        radius,
        Stroke::new(1.0, p.border),
        StrokeKind::Inside,
    );
    if value {
        let c = box_rect.center();
        let points = [
            c + Vec2::new(-4.0, 0.0),
            c + Vec2::new(-1.0, 3.5),
            c + Vec2::new(4.5, -4.0),
        ];
        let shadow: Vec<Pos2> = points.iter().map(|q| *q + Vec2::new(0.0, -1.0)).collect();
        painter.add(Shape::line(
            shadow,
            Stroke::new(2.2, Color32::from_black_alpha(90)),
        ));
        painter.add(Shape::line(
            points.to_vec(),
            Stroke::new(2.2, Color32::WHITE),
        ));
    }
    let text_color = ui.visuals().widgets.inactive.text_color();
    let text_color = if enabled {
        text_color
    } else {
        text_color.gamma_multiply(0.5)
    };
    let pos = Pos2::new(
        box_rect.right() + gap,
        rect.center().y - galley.size().y * 0.5,
    );
    painter.galley(pos, galley, text_color);
    response
}

/// 內凹欄位的陰影疊層：上緣內陰影、灰色描邊與下緣白色反光。
pub fn inset_overlay(rect: Rect, radius: f32) -> Shape {
    let shadow = Rect::from_min_max(
        rect.left_top() + Vec2::new(1.0, 1.0),
        Pos2::new(rect.right() - 1.0, rect.top() + 5.0),
    );
    Shape::Vec(vec![
        gradient_shape(
            shadow,
            0.0,
            &[
                (
                    0.0,
                    Color32::from_black_alpha(if is_dark() { 90 } else { 42 }),
                ),
                (1.0, Color32::TRANSPARENT),
            ],
        ),
        Shape::line_segment(
            [
                rect.left_bottom() + Vec2::new(radius, 0.5),
                rect.right_bottom() + Vec2::new(-radius, 0.5),
            ],
            Stroke::new(
                1.0,
                Color32::from_white_alpha(if is_dark() { 20 } else { 200 }),
            ),
        ),
        Shape::rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, pick(0x8E98A4, 0x15171A)),
            StrokeKind::Inside,
        ),
    ])
}

/// 加上內凹陰影的文字框（取代 `ui.add(TextEdit::..)`）。
pub fn field(ui: &mut Ui, edit: TextEdit<'_>) -> Response {
    let response = ui.add(edit);
    ui.painter().add(inset_overlay(response.rect, 4.0));
    response
}

/// 指定大小的內凹文字框（取代 `ui.add_sized(size, TextEdit::..)`）。
pub fn field_sized(ui: &mut Ui, size: impl Into<Vec2>, edit: TextEdit<'_>) -> Response {
    let response = ui.add_sized(size, edit);
    ui.painter().add(inset_overlay(response.rect, 4.0));
    response
}

/// 狀態列：內凹的淺灰色長條，文字帶白色浮雕陰影。
pub fn status_bar(ui: &mut Ui, text: &str, color: Color32) -> Response {
    let font = TextStyle::Small.resolve(ui.style());
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_string(), font, Color32::PLACEHOLDER);
    let height = galley.size().y + 6.0;
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, text));
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let painter = ui.painter();
    painter.add(gradient_shape(
        rect,
        4.0,
        &[
            (0.0, pick(0xC9D0D8, 0x1E2024)),
            (0.3, pick(0xDCE1E7, 0x26292D)),
            (1.0, pick(0xE8ECF0, 0x2C2F33)),
        ],
    ));
    painter.add(inset_overlay(rect, 4.0));
    let pos = Pos2::new(rect.left() + 6.0, rect.center().y - galley.size().y * 0.5);
    painter.with_clip_rect(rect.shrink(1.0)).galley(
        pos + Vec2::new(0.0, if is_dark() { -1.0 } else { 1.0 }),
        galley.clone(),
        if is_dark() {
            Color32::from_black_alpha(140)
        } else {
            Color32::from_white_alpha(200)
        },
    );
    painter
        .with_clip_rect(rect.shrink(1.0))
        .galley(pos, galley, color);
    response
}

/// 欄位標題列的金屬漸層。
pub fn header_shape(rect: Rect) -> Shape {
    header_cell_shape(rect, false, false, false)
}

/// 可互動欄位標題格的金屬漸層（支援目前排序中、滑鼠懸停與按下狀態）。
pub fn header_cell_shape(rect: Rect, hovered: bool, pressed: bool, active: bool) -> Shape {
    let (top, bottom) = if pressed {
        (pick(0xC5D2E0, 0x2A2F37), pick(0xE2E9F1, 0x3A404A))
    } else if hovered {
        if active {
            (pick(0xF0F7FF, 0x4A5768), pick(0xC7DCF4, 0x35404F))
        } else {
            (pick(0xFFFFFF, 0x52565E), pick(0xE2E8F0, 0x3C4047))
        }
    } else if active {
        (pick(0xEAF2FC, 0x3F4B5A), pick(0xC8D8EC, 0x2F3845))
    } else {
        (pick(0xFBFCFD, 0x46494F), pick(0xD5DBE3, 0x33363B))
    };
    Shape::Vec(vec![
        gradient_shape(rect, 0.0, &[(0.0, top), (1.0, bottom)]),
        Shape::line_segment(
            [rect.left_bottom(), rect.right_bottom()],
            Stroke::new(1.0, pick(0x9AA3AE, 0x1C1F23)),
        ),
        Shape::line_segment(
            [rect.right_top(), rect.right_bottom()],
            Stroke::new(1.0, Color32::from_black_alpha(30)),
        ),
    ])
}

/// 檔案列表游標列的玻璃藍高亮。
pub fn selection_shape(rect: Rect) -> Shape {
    Shape::Vec(vec![
        gradient_shape(
            rect,
            0.0,
            &[
                (0.0, rgb(0x5EA1F2)),
                (0.5, rgb(0x2F7DE1)),
                (0.52, rgb(0x1D6AD3)),
                (1.0, rgb(0x0F56BF)),
            ],
        ),
        Shape::line_segment(
            [rect.left_top(), rect.right_top()],
            Stroke::new(1.0, rgb(0x1A58B0)),
        ),
    ])
}

/// 套用全域擬物化捲軸與間距參數（啟動時呼叫一次）。
pub fn apply_chrome_style(ctx: &Context) {
    ctx.all_styles_mut(|style| {
        style.spacing.scroll.floating = false;
        style.spacing.scroll.bar_width = 9.0;
        style.spacing.scroll.handle_min_length = 24.0;
        style.spacing.scroll.bar_inner_margin = 3.0;
        style.spacing.scroll.bar_outer_margin = 2.0;
    });
}

/// 將視窗外框、捲軸、ComboBox、DragValue 與彈出選單的視覺細節對齊擬物化風格。
pub fn apply_chrome_visuals(visuals: &mut Visuals) {
    let dark = is_dark();
    visuals.window_corner_radius = CornerRadius::same(8);
    visuals.window_fill = pick(0xECEFF3, 0x2B2E33);
    visuals.window_stroke = Stroke::new(1.0, pick(0x8D97A4, 0x1A1D21));
    visuals.window_shadow = Shadow {
        offset: [0, 6],
        blur: 18,
        spread: 0,
        color: Color32::from_black_alpha(if dark { 145 } else { 72 }),
    };
    visuals.popup_shadow = Shadow {
        offset: [0, 4],
        blur: 12,
        spread: 0,
        color: Color32::from_black_alpha(if dark { 130 } else { 58 }),
    };

    // 讓 ComboBox、DragValue、捲軸滑塊與彈出選單呈現柔和圓角與金屬邊框。
    let r = CornerRadius::same(4);
    visuals.widgets.noninteractive.corner_radius = r;
    visuals.widgets.noninteractive.bg_fill = pick(0xE1E5EB, 0x26292E);
    visuals.widgets.noninteractive.weak_bg_fill = pick(0xE6E9EE, 0x2D3036);
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, pick(0xB8C0CA, 0x3D4148));

    visuals.widgets.inactive.corner_radius = r;
    visuals.widgets.inactive.bg_fill = pick(0xE7EBF0, 0x3A3E45);
    visuals.widgets.inactive.weak_bg_fill = pick(0xEAEEF3, 0x3E424A);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, pick(0x8E98A6, 0x202328));

    visuals.widgets.hovered.corner_radius = r;
    visuals.widgets.hovered.bg_fill = pick(0xF3F6FA, 0x4A4F58);
    visuals.widgets.hovered.weak_bg_fill = pick(0xDCE8F8, 0x454A53);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, pick(0x4A83D6, 0x5B92E5));

    visuals.widgets.active.corner_radius = r;
    visuals.widgets.active.bg_fill = pick(0xC9D6E8, 0x2F5EA8);
    visuals.widgets.active.weak_bg_fill = pick(0xC9D6E8, 0x2F5EA8);
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, pick(0x2B5DAE, 0x76A8F5));

    visuals.widgets.open.corner_radius = r;
    visuals.widgets.open.bg_fill = pick(0xDCE4EF, 0x454A53);
    visuals.widgets.open.weak_bg_fill = pick(0xDCE4EF, 0x454A53);
    visuals.widgets.open.bg_stroke = Stroke::new(1.0, pick(0x4A83D6, 0x5B92E5));
}

/// 緊湊型圓角銀色光澤按鈕（用於分頁列 `x` / `+` 等小型控制鈕）。
pub fn small_button(ui: &mut Ui, label: &str) -> Response {
    let font = TextStyle::Small.resolve(ui.style());
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font, Color32::PLACEHOLDER);
    let size = Vec2::new(
        (galley.size().x + 10.0).max(19.0),
        (galley.size().y + 5.0).max(19.0),
    );
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), label));
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let pal = palette(Tone::Silver);
    let mut stops = pal.stops;
    let mut dy = 0.0;
    if response.is_pointer_button_down_on() {
        stops.reverse();
        for c in &mut stops {
            *c = lerp_color(*c, Color32::BLACK, 0.14);
        }
        dy = 1.0;
    } else if response.hovered() {
        for c in &mut stops {
            *c = lerp_color(*c, Color32::WHITE, 0.15);
        }
    }
    let painter = ui.painter();
    painter.add(gradient_shape(
        rect,
        4.0,
        &[
            (0.0, stops[0]),
            (0.49, stops[1]),
            (0.51, stops[2]),
            (1.0, stops[3]),
        ],
    ));
    painter.rect_stroke(
        rect.shrink(0.5),
        4.0,
        Stroke::new(1.0, pal.border),
        StrokeKind::Inside,
    );
    painter.line_segment(
        [
            Pos2::new(rect.left() + 3.0, rect.top() + 1.5),
            Pos2::new(rect.right() - 3.0, rect.top() + 1.5),
        ],
        Stroke::new(
            1.0,
            Color32::from_white_alpha(if is_dark() { 30 } else { 155 }),
        ),
    );
    let text_pos = Pos2::new(
        rect.center().x - galley.size().x * 0.5,
        rect.center().y - galley.size().y * 0.5 + dy,
    );
    painter.galley(
        text_pos + Vec2::new(0.0, pal.shadow_dy),
        galley.clone(),
        pal.text_shadow,
    );
    painter.galley(text_pos, galley, pal.text);
    response
}

/// 擬物化清單選項列（用於 Find Files 搜尋結果等單行選取清單）。
pub fn selectable_row(ui: &mut Ui, selected: bool, text: &str) -> Response {
    let font = TextStyle::Monospace.resolve(ui.style());
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_string(), font, Color32::PLACEHOLDER);
    let height = (galley.size().y + 5.0).max(20.0);
    // 寬度跟隨父容器，避免超長路徑把垂直 ScrollArea 與外層對話框撐爆。
    let width = ui.available_width().max(80.0);
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::Button, ui.is_enabled(), selected, text));
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let painter = ui.painter();
    if selected {
        painter.add(selection_shape(rect));
    } else if response.hovered() {
        painter.rect_filled(
            rect,
            3.0,
            if is_dark() {
                Color32::from_rgba_unmultiplied(90, 145, 225, 48)
            } else {
                Color32::from_rgba_unmultiplied(47, 125, 225, 34)
            },
        );
    }
    let text_color = if selected {
        Color32::WHITE
    } else {
        ui.visuals().text_color()
    };
    let text_pos = Pos2::new(rect.left() + 6.0, rect.center().y - galley.size().y * 0.5);
    painter
        .with_clip_rect(rect.shrink(1.0))
        .galley(text_pos, galley, text_color);
    response
}

/// 擬物化對話框頂端金屬漸層標題橫幅（iOS 5 風格，附頂部高光與浮雕字體，保留原生視窗拖曳與無障礙標題）。
pub fn dialog_header_strip(ui: &mut Ui, title: &str) {
    let width = ui.available_width().max(120.0);
    let height = 26.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter();
    painter.add(gradient_shape(
        rect,
        5.0,
        &[
            (0.0, pick(0xF6F8FB, 0x4A4E56)),
            (0.49, pick(0xE2E7EE, 0x3C4047)),
            (0.51, pick(0xD6DCE6, 0x33373E)),
            (1.0, pick(0xC5CDD9, 0x2B2E34)),
        ],
    ));
    painter.rect_stroke(
        rect.shrink(0.5),
        5.0,
        Stroke::new(1.0, pick(0x9BA5B2, 0x1B1E22)),
        StrokeKind::Inside,
    );
    painter.line_segment(
        [
            Pos2::new(rect.left() + 5.0, rect.top() + 1.5),
            Pos2::new(rect.right() - 5.0, rect.top() + 1.5),
        ],
        Stroke::new(
            1.0,
            Color32::from_white_alpha(if is_dark() { 32 } else { 185 }),
        ),
    );
    let font = TextStyle::Body.resolve(ui.style());
    let galley = painter.layout_no_wrap(title.to_string(), font, Color32::PLACEHOLDER);
    let text_pos = Pos2::new(rect.left() + 10.0, rect.center().y - galley.size().y * 0.5);
    let (text_color, shadow_color, shadow_dy) = if is_dark() {
        (rgb(0xECEFF4), Color32::from_black_alpha(140), -1.0)
    } else {
        (rgb(0x25303C), Color32::from_white_alpha(210), 1.0)
    };
    painter.galley(
        text_pos + Vec2::new(0.0, shadow_dy),
        galley.clone(),
        shadow_color,
    );
    painter.galley(text_pos, galley, text_color);
    ui.add_space(4.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gradient_interpolates_stops() {
        let stops = [(0.0, Color32::BLACK), (1.0, Color32::WHITE)];
        assert_eq!(color_at(&stops, -1.0), Color32::BLACK);
        assert_eq!(color_at(&stops, 2.0), Color32::WHITE);
        let mid = color_at(&stops, 0.5);
        assert!((120..=135).contains(&mid.r()));
    }

    #[test]
    fn gradient_mesh_covers_rect() {
        let rect = Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::new(80.0, 24.0));
        let Shape::Mesh(mesh) =
            gradient_shape(rect, 5.0, &[(0.0, Color32::RED), (1.0, Color32::BLUE)])
        else {
            panic!("expected mesh");
        };
        assert!(mesh.is_valid());
        let bounds = mesh.calc_bounds();
        assert!((bounds.top() - rect.top()).abs() < 1e-3);
        assert!((bounds.bottom() - rect.bottom()).abs() < 1e-3);
        assert!((bounds.left() - rect.left()).abs() < 1e-3);
    }

    #[test]
    fn checkbox_toggles_and_reports_state() {
        use egui_kittest::kittest::Queryable;
        let mut harness = egui_kittest::Harness::new_ui_state(
            |ui, checked: &mut bool| {
                checkbox(ui, checked, "Hidden");
            },
            false,
        );
        harness
            .get_by_role_and_label(Role::CheckBox, "Hidden")
            .click();
        harness.run();
        assert!(*harness.state());
        harness
            .get_by_role_and_label(Role::CheckBox, "Hidden")
            .click();
        harness.run();
        assert!(!*harness.state());
    }

    #[test]
    fn small_button_and_selectable_row_respond_to_clicks() {
        use egui_kittest::kittest::Queryable;
        let mut harness = egui_kittest::Harness::new_ui_state(
            |ui, state: &mut (usize, bool)| {
                if small_button(ui, "+").clicked() {
                    state.0 += 1;
                }
                if selectable_row(ui, state.1, "src/main.rs").clicked() {
                    state.1 = !state.1;
                }
            },
            (0usize, false),
        );
        harness.get_by_role_and_label(Role::Button, "+").click();
        harness
            .get_by_role_and_label(Role::Button, "src/main.rs")
            .click();
        harness.run();
        assert_eq!(*harness.state(), (1, true));
    }

    /// 測試是平行執行的；共用旗標會讓其他測試重新套用外觀，多出重繪而隨機失敗。
    #[test]
    fn dark_flag_is_per_thread() {
        set_dark(false);
        std::thread::spawn(|| {
            set_dark(true);
            assert!(is_dark());
        })
        .join()
        .unwrap();
        assert!(!is_dark());
    }

    #[test]
    fn dialog_header_strip_renders_in_light_and_dark() {
        for dark in [false, true] {
            set_dark(dark);
            let mut harness = egui_kittest::Harness::new_ui(|ui| {
                dialog_header_strip(ui, "Pack Archive");
            });
            harness.step();
        }
        set_dark(false);
    }
}
