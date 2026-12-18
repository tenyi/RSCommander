//! 擬物化（iOS 5 時代風格）介面外觀：金屬漸層工具列、光澤按鈕與浮雕文字。
//!
//! egui 內建的元件只能填單色，這裡以自訂網格（mesh）畫垂直漸層的圓角矩形，
//! 再疊上高光線、描邊與文字陰影，做出立體感。

use eframe::egui::{
    epaint::Mesh, Color32, Pos2, Rect, Response, Role, Sense, Shape, Stroke, StrokeKind, TextStyle,
    Ui, Vec2, WidgetInfo,
};

use crate::icons::{Icon, IconSet};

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
            (0.0, rgb(0xF6F8FA)),
            (0.5, rgb(0xE1E6EC)),
            (1.0, rgb(0xC3CBD5)),
        ],
    )];
    shapes.push(Shape::line_segment(
        [
            rect.left_top() + Vec2::new(0.0, 0.5),
            rect.right_top() + Vec2::new(0.0, 0.5),
        ],
        Stroke::new(1.0, Color32::WHITE),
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
        Stroke::new(1.0, rgb(0x7E8894)),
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

fn button_stops(p: &Palette, hovered: bool, pressed: bool) -> Vec<(f32, Color32)> {
    let [a, b, c, d] = p.stops;
    if pressed {
        // 按下：顏色整體變暗並反轉亮暗，看起來往內凹。
        let dim = |col: Color32| lerp_color(col, Color32::BLACK, 0.18);
        return vec![(0.0, dim(d)), (0.5, dim(c)), (0.52, dim(b)), (1.0, dim(a))];
    }
    let lift = |col: Color32| {
        if hovered {
            lerp_color(col, Color32::WHITE, 0.18)
        } else {
            col
        }
    };
    vec![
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
    let font = TextStyle::Button.resolve(ui.style());
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_string(), font, Color32::PLACEHOLDER);
    let icon_size = 16.0;
    let icon_w = if icon.is_some() { icon_size + 4.0 } else { 0.0 };
    let pad = if text.is_empty() { 5.0 } else { 9.0 };
    let height = (galley.size().y + 8.0).max(22.0);
    let size = Vec2::new(galley.size().x + icon_w + pad * 2.0, height);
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
    painter.rect_filled(
        rect.translate(Vec2::new(0.0, 1.0)),
        radius,
        Color32::from_white_alpha(140),
    );
    painter.add(gradient_shape(
        rect,
        radius,
        &button_stops(&p, response.hovered(), pressed),
    ));
    if !pressed {
        let alpha = if tone == Tone::Silver { 255 } else { 110 };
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
    if let Some(icon) = icon {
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
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, a11y));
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
                (0.0, Color32::from_white_alpha(170)),
                (1.0, Color32::from_white_alpha(40)),
            ],
        ));
        painter.rect_stroke(
            rect,
            6.0,
            Stroke::new(1.0, Color32::from_white_alpha(200)),
            StrokeKind::Inside,
        );
    }
    let nudge = if pressed { 1.0 } else { 0.0 };
    let icon_rect = Rect::from_min_size(
        Pos2::new(rect.center().x - icon_size * 0.5, rect.top() + 3.0 + nudge),
        Vec2::splat(icon_size),
    );
    icons.paint(painter, icon_rect, icon, false, false);
    let pos = Pos2::new(
        rect.center().x - galley.size().x * 0.5,
        icon_rect.bottom() + 2.0,
    );
    painter.galley(
        pos + Vec2::new(0.0, 1.0),
        galley.clone(),
        Color32::from_white_alpha(220),
    );
    painter.galley(pos, galley, rgb(0x2A3542));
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
        Stroke::new(1.0, rgb(0x9AA3AE)),
    );
    painter.line_segment(
        [
            Pos2::new(x + 1.0, rect.top() + 4.0),
            Pos2::new(x + 1.0, rect.bottom() - 4.0),
        ],
        Stroke::new(1.0, Color32::WHITE),
    );
}

/// 欄位標題列的金屬漸層。
pub fn header_shape(rect: Rect) -> Shape {
    Shape::Vec(vec![
        gradient_shape(rect, 0.0, &[(0.0, rgb(0xFBFCFD)), (1.0, rgb(0xD5DBE3))]),
        Shape::line_segment(
            [rect.left_bottom(), rect.right_bottom()],
            Stroke::new(1.0, rgb(0x9AA3AE)),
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
}
