//! 解析 OOXML（docx、pptx）為 [`Document`]。只取閱讀所需的內容與基本格式，不重現分頁。

use std::collections::HashMap;
use std::io::{Cursor, Read};

use eframe::egui::{Align, Color32, ColorImage, Vec2};
use roxmltree::Node;

use super::rich::{BODY_SIZE, Block, Document, Marker, Paragraph, Run, Style, Table, TableCell};
use crate::lister::decode_preview_image;

/// 單一 XML 元件解壓縮後的大小上限。
const MAX_XML_BYTES: u64 = 64 * 1024 * 1024;
const MAX_IMAGE_BYTES: u64 = 24 * 1024 * 1024;
/// 最多解碼的圖片數，以及縮圖後的最大邊長。
const MAX_IMAGES: usize = 100;
const IMAGE_SIDE: u32 = 1200;
/// 巢狀元素的處理深度上限。
const MAX_DEPTH: usize = 64;
/// Word 字級（pt）換算為畫面大小的比例；內文 12pt 對應 [`BODY_SIZE`]。
const POINT_SCALE: f32 = BODY_SIZE / 12.0;
/// 每層縮排的寬度。
const INDENT_STEP: f32 = 24.0;

type Package<'a> = zip::ZipArchive<Cursor<&'a [u8]>>;

fn unreadable(err: impl std::fmt::Display) -> String {
    tr!("Cannot read document: {}", err)
}

fn read_part(package: &mut Package<'_>, name: &str, limit: u64) -> Result<Vec<u8>, String> {
    let mut file = package.by_name(name).map_err(unreadable)?;
    let mut bytes = Vec::new();
    file.by_ref()
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(unreadable)?;
    if bytes.len() as u64 > limit {
        return Err(unreadable("too large"));
    }
    Ok(bytes)
}

fn read_xml(package: &mut Package<'_>, name: &str) -> Result<String, String> {
    let bytes = read_part(package, name, MAX_XML_BYTES)?;
    Ok(crate::viewer::decode_text_bytes(&bytes, bytes.len() as u64).text)
}

/// 依區域名稱取子元素；OOXML 的命名空間前綴不固定。
fn child<'a, 'i>(node: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    node.children().find(|n| n.tag_name().name() == name)
}

fn attr<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    node.attributes()
        .find(|a| a.name() == name)
        .map(|a| a.value())
}

/// 子元素的 `val` 屬性。
fn val<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    child(node, name).and_then(|n| attr(n, "val"))
}

/// 開關型屬性：元素存在且 `val` 不是 `0`／`false`／`none`。
fn toggle(node: Node<'_, '_>, name: &str) -> Option<bool> {
    let node = child(node, name)?;
    Some(!matches!(
        attr(node, "val"),
        Some("0" | "false" | "off" | "none")
    ))
}

fn hex_color(text: &str) -> Option<Color32> {
    let value = u32::from_str_radix(text, 16).ok()?;
    (text.len() == 6)
        .then(|| Color32::from_rgb((value >> 16) as u8, (value >> 8) as u8, value as u8))
}

/// 白紙上看不見的淺色文字改用預設顏色。
fn readable(color: Color32) -> Option<Color32> {
    let luma = 0.3 * color.r() as f32 + 0.59 * color.g() as f32 + 0.11 * color.b() as f32;
    (luma < 215.0).then_some(color)
}

/// 元件的關聯表：關聯 ID 對應到套件內的完整路徑。
fn relationships(package: &mut Package<'_>, part: &str) -> HashMap<String, String> {
    let (dir, file) = part.rsplit_once('/').unwrap_or(("", part));
    let path = format!("{dir}/_rels/{file}.rels");
    let Ok(xml) = read_xml(package, path.trim_start_matches('/')) else {
        return HashMap::new();
    };
    let Ok(doc) = roxmltree::Document::parse(&xml) else {
        return HashMap::new();
    };
    doc.root_element()
        .children()
        .filter(|n| attr(*n, "TargetMode") != Some("External"))
        .filter_map(|n| {
            Some((
                attr(n, "Id")?.to_string(),
                resolve_target(dir, attr(n, "Target")?),
            ))
        })
        .collect()
}

fn resolve_target(dir: &str, target: &str) -> String {
    let joined = match target.strip_prefix('/') {
        Some(absolute) => absolute.to_string(),
        None => format!("{dir}/{target}"),
    };
    let mut parts = Vec::new();
    for part in joined.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

/// 已解碼的圖片；同一圖片重複使用時只解碼一次。
#[derive(Default)]
struct Images {
    decoded: Vec<ColorImage>,
    by_path: HashMap<String, Option<usize>>,
}

impl Images {
    fn load(&mut self, package: &mut Package<'_>, path: &str) -> Option<usize> {
        if let Some(known) = self.by_path.get(path) {
            return *known;
        }
        let index = (self.decoded.len() < MAX_IMAGES)
            .then(|| read_part(package, path, MAX_IMAGE_BYTES).ok())
            .flatten()
            .and_then(|bytes| decode_preview_image(&bytes).ok())
            .map(|image| {
                let natural = Vec2::new(image.width() as f32, image.height() as f32);
                let small = if image.width().max(image.height()) > IMAGE_SIDE {
                    image.thumbnail(IMAGE_SIDE, IMAGE_SIDE)
                } else {
                    image
                }
                .to_rgba8();
                let size = [small.width() as usize, small.height() as usize];
                let mut color = ColorImage::from_rgba_unmultiplied(size, small.as_raw());
                color.source_size = natural;
                self.decoded.push(color);
                self.decoded.len() - 1
            });
        self.by_path.insert(path.to_string(), index);
        index
    }
}

/// `r:embed` 圖片與顯示寬度（EMU 換算為點）。
fn picture(
    node: Node<'_, '_>,
    package: &mut Package<'_>,
    rels: &HashMap<String, String>,
    images: &mut Images,
) -> Option<Block> {
    let blip = node
        .descendants()
        .find(|n| matches!(n.tag_name().name(), "blip" | "imagedata"))?;
    let id = attr(blip, "embed").or_else(|| attr(blip, "id"))?;
    let image = rels.get(id).and_then(|path| images.load(package, path));
    let width = node
        .descendants()
        .find(|n| matches!(n.tag_name().name(), "extent" | "ext") && attr(*n, "cx").is_some())
        .and_then(|n| attr(n, "cx")?.parse::<f32>().ok())
        .map(|emu| emu / 9525.0)
        .filter(|w| *w > 0.0);
    Some(Block::Image { image, width })
}

// ---------------------------------------------------------------- Word

/// 段落與文字格式；`None` 表示未指定，沿用上層。
#[derive(Clone, Default)]
struct Props {
    bold: Option<bool>,
    italic: Option<bool>,
    underline: Option<bool>,
    strike: Option<bool>,
    hidden: Option<bool>,
    size: Option<f32>,
    color: Option<Option<Color32>>,
    align: Option<Align>,
    /// 標題層級，從 0 起算。
    outline: Option<usize>,
    /// 清單 `(numId, 層級)`。
    numbering: Option<(String, usize)>,
    left: Option<f32>,
}

impl Props {
    /// 以 `other` 已指定的項目覆寫自己。
    fn apply(&mut self, other: &Props) {
        macro_rules! merge {
            ($($field:ident),+) => {
                $(if other.$field.is_some() { self.$field = other.$field.clone(); })+
            };
        }
        merge!(
            bold, italic, underline, strike, hidden, size, color, align, outline, numbering, left
        );
    }

    fn read_run(&mut self, rpr: Node<'_, '_>) {
        let size = val(rpr, "sz").and_then(|v| v.parse::<f32>().ok());
        let color = val(rpr, "color").map(|v| hex_color(v).and_then(readable));
        self.apply(&Props {
            bold: toggle(rpr, "b"),
            italic: toggle(rpr, "i"),
            underline: toggle(rpr, "u"),
            strike: toggle(rpr, "strike"),
            hidden: toggle(rpr, "vanish"),
            size: size.map(|half_points| half_points / 2.0),
            color,
            ..Default::default()
        });
    }

    fn read_paragraph(&mut self, ppr: Node<'_, '_>) {
        let align = val(ppr, "jc").map(|v| match v {
            "center" => Align::Center,
            "right" | "end" => Align::Max,
            _ => Align::Min,
        });
        let numbering = child(ppr, "numPr").and_then(|n| {
            let level = val(n, "ilvl").and_then(|v| v.parse().ok()).unwrap_or(0);
            Some((val(n, "numId")?.to_string(), level))
        });
        let left = child(ppr, "ind")
            .and_then(|n| attr(n, "left").or_else(|| attr(n, "start")))
            .and_then(|v| v.parse::<f32>().ok())
            // 單位是 1/20 點。
            .map(|twips| (twips / 20.0 * POINT_SCALE).max(0.0));
        self.apply(&Props {
            align,
            outline: val(ppr, "outlineLvl")
                .and_then(|v| v.parse().ok())
                .filter(|level| *level < 9),
            numbering,
            left,
            ..Default::default()
        });
    }

    fn style(&self) -> Style {
        Style {
            bold: self.bold.unwrap_or(false),
            italic: self.italic.unwrap_or(false),
            underline: self.underline.unwrap_or(false),
            strike: self.strike.unwrap_or(false),
            size: (self.size.unwrap_or(12.0) * POINT_SCALE).clamp(7.0, 60.0),
            color: self.color.flatten(),
        }
    }
}

struct Styles {
    by_id: HashMap<String, (Option<String>, Props)>,
    default_paragraph: Option<String>,
    base: Props,
}

impl Styles {
    fn parse(xml: &str) -> Self {
        let mut styles = Self {
            by_id: HashMap::new(),
            default_paragraph: None,
            base: Props::default(),
        };
        let Ok(doc) = roxmltree::Document::parse(xml) else {
            return styles;
        };
        for node in doc.root_element().children() {
            match node.tag_name().name() {
                "docDefaults" => {
                    for n in node.descendants() {
                        match n.tag_name().name() {
                            "rPr" => styles.base.read_run(n),
                            "pPr" => styles.base.read_paragraph(n),
                            _ => {}
                        }
                    }
                }
                "style" => {
                    let Some(id) = attr(node, "styleId") else {
                        continue;
                    };
                    let mut props = Props::default();
                    if let Some(ppr) = child(node, "pPr") {
                        props.read_paragraph(ppr);
                    }
                    if let Some(rpr) = child(node, "rPr") {
                        props.read_run(rpr);
                    }
                    if attr(node, "type") == Some("paragraph")
                        && matches!(attr(node, "default"), Some("1" | "true"))
                    {
                        styles.default_paragraph = Some(id.to_string());
                    }
                    let parent = val(node, "basedOn").map(str::to_string);
                    styles.by_id.insert(id.to_string(), (parent, props));
                }
                _ => {}
            }
        }
        styles
    }

    /// 由最上層樣式往下套用 `id` 的格式。
    fn apply(&self, id: &str, props: &mut Props) {
        let mut chain = Vec::new();
        let mut next = Some(id);
        while let Some((parent, own)) = next.and_then(|id| self.by_id.get(id)) {
            chain.push(own);
            next = parent.as_deref();
            if chain.len() > 20 {
                break;
            }
        }
        for own in chain.into_iter().rev() {
            props.apply(own);
        }
    }
}

#[derive(Clone)]
struct ListLevel {
    format: String,
    /// 編號樣板，例如 `%1.%2`。
    template: String,
    start: usize,
    left: Option<f32>,
}

#[derive(Default)]
struct Numbering {
    /// numId 對應到各層級定義與所屬的 abstractNumId。
    lists: HashMap<String, (String, Vec<ListLevel>)>,
    /// 各 abstractNum 目前的編號。
    counters: HashMap<String, Vec<usize>>,
}

impl Numbering {
    fn parse(xml: &str) -> Self {
        let mut numbering = Self::default();
        let Ok(doc) = roxmltree::Document::parse(xml) else {
            return numbering;
        };
        let mut definitions = HashMap::new();
        for node in doc.root_element().children() {
            match node.tag_name().name() {
                "abstractNum" => {
                    let levels: Vec<ListLevel> = node
                        .children()
                        .filter(|n| n.tag_name().name() == "lvl")
                        .map(|level| {
                            let mut props = Props::default();
                            if let Some(ppr) = child(level, "pPr") {
                                props.read_paragraph(ppr);
                            }
                            ListLevel {
                                format: val(level, "numFmt").unwrap_or("decimal").to_string(),
                                template: val(level, "lvlText").unwrap_or_default().to_string(),
                                start: val(level, "start")
                                    .and_then(|v| v.parse().ok())
                                    .unwrap_or(1),
                                left: props.left,
                            }
                        })
                        .collect();
                    if let Some(id) = attr(node, "abstractNumId") {
                        definitions.insert(id.to_string(), levels);
                    }
                }
                "num" => {
                    if let (Some(id), Some(target)) =
                        (attr(node, "numId"), val(node, "abstractNumId"))
                        && let Some(levels) = definitions.get(target)
                    {
                        numbering
                            .lists
                            .insert(id.to_string(), (target.to_string(), levels.clone()));
                    }
                }
                _ => {}
            }
        }
        numbering
    }

    /// 取得下一個編號與該層級的縮排。
    fn next(&mut self, id: &str, level: usize) -> Option<(Marker, Option<f32>)> {
        let (target, levels) = self.lists.get(id)?;
        let definition = levels.get(level)?;
        if definition.format == "bullet" {
            return Some((Marker::Bullet, definition.left));
        }
        let counters = self.counters.entry(target.clone()).or_default();
        counters.truncate(level + 1);
        while counters.len() < level {
            counters.push(levels[counters.len()].start);
        }
        if counters.len() == level {
            counters.push(definition.start);
        } else {
            counters[level] = counters[level].saturating_add(1);
        }
        let mut text = definition.template.clone();
        for (i, number) in counters.iter().enumerate() {
            let shown = format_ordinal(*number, &levels[i].format);
            text = text.replace(&format!("%{}", i + 1), &shown);
        }
        Some((Marker::Number(text), definition.left))
    }
}

fn format_ordinal(number: usize, format: &str) -> String {
    let letter = |base: u8| {
        let index = number.max(1) - 1;
        let c = (base + (index % 26) as u8) as char;
        c.to_string().repeat((index / 26 + 1).min(10))
    };
    match format {
        "none" => String::new(),
        "lowerLetter" => letter(b'a'),
        "upperLetter" => letter(b'A'),
        "lowerRoman" => roman(number).to_lowercase(),
        "upperRoman" => roman(number),
        "ideographTraditional" if (1..=10).contains(&number) => {
            cjk_digit("甲乙丙丁戊己庚辛壬癸", number - 1)
        }
        _ if format.contains("ounting") || format.contains("hinese") => chinese(number),
        _ => number.to_string(),
    }
}

fn cjk_digit(digits: &str, index: usize) -> String {
    digits.chars().nth(index).into_iter().collect()
}

/// 一到九十九的中文數字；超出範圍時用阿拉伯數字。
fn chinese(number: usize) -> String {
    const DIGITS: &str = "一二三四五六七八九";
    if !(1..100).contains(&number) {
        return number.to_string();
    }
    let (tens, ones) = (number / 10, number % 10);
    let mut out = String::new();
    if tens > 1 {
        out.push_str(&cjk_digit(DIGITS, tens - 1));
    }
    if tens > 0 {
        out.push('十');
    }
    if ones > 0 {
        out.push_str(&cjk_digit(DIGITS, ones - 1));
    }
    out
}

fn roman(mut number: usize) -> String {
    const TABLE: [(usize, &str); 13] = [
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ];
    if number > 5000 {
        return number.to_string();
    }
    let mut out = String::new();
    for (value, symbol) in TABLE {
        while number >= value {
            out.push_str(symbol);
            number -= value;
        }
    }
    out
}

struct WordReader<'p, 'b> {
    package: &'p mut Package<'b>,
    rels: HashMap<String, String>,
    images: Images,
    styles: Styles,
    numbering: Numbering,
}

/// 段落的文字，以及錨定在段落內、要接在段落後面的圖片與文字方塊。
#[derive(Default)]
struct Inline {
    runs: Vec<Run>,
    after: Vec<Block>,
}

pub(super) fn parse_docx(bytes: &[u8]) -> Result<Document, String> {
    let mut package = zip::ZipArchive::new(Cursor::new(bytes)).map_err(unreadable)?;
    let main = main_part(&mut package).unwrap_or_else(|| "word/document.xml".to_string());
    let xml = read_xml(&mut package, &main)?;
    let doc = roxmltree::Document::parse(&xml).map_err(unreadable)?;
    let body = child(doc.root_element(), "body").ok_or_else(|| unreadable("no body"))?;
    let rels = relationships(&mut package, &main);
    let dir = main.rsplit_once('/').map_or("", |(dir, _)| dir);
    let styles = read_xml(&mut package, &resolve_target(dir, "styles.xml")).unwrap_or_default();
    let numbering =
        read_xml(&mut package, &resolve_target(dir, "numbering.xml")).unwrap_or_default();
    let mut reader = WordReader {
        package: &mut package,
        rels,
        images: Images::default(),
        styles: Styles::parse(&styles),
        numbering: Numbering::parse(&numbering),
    };
    let mut blocks = Vec::new();
    reader.blocks(body, &mut blocks, 0);
    Ok(Document {
        blocks,
        images: reader.images.decoded,
    })
}

/// 套件的主要元件（`_rels/.rels` 中的 officeDocument）。
fn main_part(package: &mut Package<'_>) -> Option<String> {
    let xml = read_xml(package, "_rels/.rels").ok()?;
    let doc = roxmltree::Document::parse(&xml).ok()?;
    let target = doc
        .root_element()
        .children()
        .find(|n| attr(*n, "Type").is_some_and(|t| t.ends_with("/officeDocument")))
        .and_then(|n| attr(n, "Target"))?;
    Some(resolve_target("", target))
}

/// `mc:AlternateContent` 只取其中一種寫法，避免文字方塊重複出現。
fn alternate<'a, 'i>(node: Node<'a, 'i>) -> Option<Node<'a, 'i>> {
    child(node, "Choice").or_else(|| child(node, "Fallback"))
}

impl WordReader<'_, '_> {
    fn blocks(&mut self, parent: Node<'_, '_>, out: &mut Vec<Block>, depth: usize) {
        if depth > MAX_DEPTH {
            return;
        }
        for node in parent.children() {
            match node.tag_name().name() {
                "p" => self.paragraph(node, out, depth + 1),
                "tbl" => {
                    let table = self.table(node, out, depth + 1);
                    out.push(Block::Table(table));
                }
                "AlternateContent" => {
                    if let Some(node) = alternate(node) {
                        self.blocks(node, out, depth + 1);
                    }
                }
                "sdt" | "sdtContent" | "customXml" | "ins" | "moveTo" => {
                    self.blocks(node, out, depth + 1);
                }
                _ => {}
            }
        }
    }

    fn paragraph(&mut self, node: Node<'_, '_>, out: &mut Vec<Block>, depth: usize) {
        let mut props = self.styles.base.clone();
        let ppr = child(node, "pPr");
        let style = ppr
            .and_then(|n| val(n, "pStyle"))
            .or(self.styles.default_paragraph.as_deref());
        if let Some(style) = style {
            self.styles.apply(style, &mut props);
        }
        let mut own_left = None;
        if let Some(ppr) = ppr {
            let mut own = Props::default();
            own.read_paragraph(ppr);
            own_left = own.left;
            props.apply(&own);
        }
        if let Some(level) = props.outline {
            // 有些標題樣式不含字級，補上可辨識的大小與粗體。
            if props.size.unwrap_or(12.0) <= 12.0 {
                props.size = Some([20.0, 17.0, 15.0].get(level).copied().unwrap_or(13.0));
            }
            props.bold.get_or_insert(true);
        }
        let list = props
            .numbering
            .clone()
            .and_then(|(id, level)| Some((level, self.numbering.next(&id, level)?)));
        let mut indent = props.left.unwrap_or(0.0);
        let marker = list.map(|(level, (marker, left))| {
            indent = own_left
                .or(left)
                .unwrap_or((level + 1) as f32 * INDENT_STEP)
                .max(INDENT_STEP);
            marker
        });
        let mut inline = Inline::default();
        self.runs(node, &props, &mut inline, depth);
        if inline.runs.is_empty() {
            // 空段落保留原本字級的高度。
            inline.runs.push(Run {
                text: String::new(),
                style: props.style(),
            });
        }
        let only_objects =
            !inline.after.is_empty() && inline.runs.iter().all(|r| r.text.is_empty());
        if !only_objects {
            out.push(Block::Paragraph(Paragraph {
                runs: inline.runs,
                marker,
                indent,
                align: props.align.unwrap_or(Align::Min),
                space_before: if props.outline.is_some() { 8.0 } else { 0.0 },
            }));
        }
        out.append(&mut inline.after);
    }

    fn runs(&mut self, parent: Node<'_, '_>, props: &Props, out: &mut Inline, depth: usize) {
        if depth > MAX_DEPTH {
            return;
        }
        for node in parent.children() {
            match node.tag_name().name() {
                "r" => self.run(node, props, out, depth + 1),
                "hyperlink" => {
                    let mut link = props.clone();
                    link.underline = Some(true);
                    link.color = Some(Some(Color32::from_rgb(0x05, 0x63, 0xc1)));
                    self.runs(node, &link, out, depth + 1);
                }
                // `del`、`moveFrom` 是已刪除的修訂內容，不顯示。
                "ins" | "moveTo" | "smartTag" | "sdt" | "sdtContent" | "fldSimple"
                | "customXml" => self.runs(node, props, out, depth + 1),
                "oMath" | "oMathPara" => {
                    let text: String = node
                        .descendants()
                        .filter(|n| n.tag_name().name() == "t")
                        .filter_map(|n| n.text())
                        .collect();
                    push_text(out, &text, props.style());
                }
                _ => {}
            }
        }
    }

    fn run(&mut self, node: Node<'_, '_>, props: &Props, out: &mut Inline, depth: usize) {
        if depth > MAX_DEPTH {
            return;
        }
        let mut props = props.clone();
        if let Some(rpr) = child(node, "rPr") {
            if let Some(style) = val(rpr, "rStyle") {
                self.styles.apply(style, &mut props);
            }
            props.read_run(rpr);
        }
        if props.hidden == Some(true) {
            return;
        }
        self.run_content(node, &props, out, depth);
    }

    fn run_content(&mut self, node: Node<'_, '_>, props: &Props, out: &mut Inline, depth: usize) {
        if depth > MAX_DEPTH {
            return;
        }
        for item in node.children() {
            match item.tag_name().name() {
                "t" => push_text(out, item.text().unwrap_or_default(), props.style()),
                "tab" => push_text(out, "    ", props.style()),
                "br" | "cr" if attr(item, "type") != Some("page") => {
                    push_text(out, "\n", props.style());
                }
                "noBreakHyphen" => push_text(out, "-", props.style()),
                "AlternateContent" => {
                    if let Some(node) = alternate(item) {
                        self.run_content(node, props, out, depth + 1);
                    }
                }
                "drawing" | "pict" | "object" => {
                    let boxes: Vec<_> = item
                        .descendants()
                        .filter(|n| n.tag_name().name() == "txbxContent")
                        .collect();
                    if boxes.is_empty() {
                        let image = picture(item, self.package, &self.rels, &mut self.images);
                        out.after.extend(image);
                    } else {
                        // 巢狀文字方塊由外層遞迴處理。
                        let mut end = 0;
                        for text_box in boxes {
                            let range = text_box.range();
                            if range.start >= end {
                                end = range.end;
                                self.blocks(text_box, &mut out.after, depth + 1);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// 讀取表格；儲存格內的圖片移到表格前面，因為儲存格只顯示文字。
    fn table(&mut self, node: Node<'_, '_>, objects: &mut Vec<Block>, depth: usize) -> Table {
        let mut table = Table::default();
        if depth > MAX_DEPTH {
            return table;
        }
        if let Some(grid) = child(node, "tblGrid") {
            table.columns = grid
                .children()
                .filter_map(|n| attr(n, "w")?.parse::<f32>().ok())
                .map(|w| w.max(1.0))
                .collect();
        }
        let rows: Vec<_> = node
            .descendants()
            .filter(|n| {
                n.tag_name().name() == "tr"
                    && n.ancestors().find(|a| a.tag_name().name() == "tbl") == Some(node)
            })
            .collect();
        for row in rows {
            let mut cells = Vec::new();
            for cell in row.children().flat_map(|n| match n.tag_name().name() {
                "sdt" => child(n, "sdtContent")
                    .map(|n| n.children().collect())
                    .unwrap_or_default(),
                _ => vec![n],
            }) {
                if cell.tag_name().name() != "tc" {
                    continue;
                }
                let properties = child(cell, "tcPr");
                let merged = properties
                    .and_then(|n| child(n, "vMerge"))
                    .is_some_and(|n| attr(n, "val") != Some("restart"));
                let mut blocks = Vec::new();
                if !merged {
                    self.blocks(cell, &mut blocks, depth + 1);
                }
                let mut paragraphs = Vec::new();
                for block in blocks {
                    match block {
                        Block::Paragraph(p) => paragraphs.push(p),
                        Block::Table(inner) => paragraphs.extend(flatten(inner)),
                        other => objects.push(other),
                    }
                }
                cells.push(TableCell {
                    paragraphs,
                    span: properties
                        .and_then(|n| val(n, "gridSpan"))
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(1),
                    fill: properties
                        .and_then(|n| child(n, "shd"))
                        .and_then(|n| hex_color(attr(n, "fill")?))
                        .filter(|c| readable(*c).is_none()),
                });
            }
            table.rows.push(cells);
        }
        fit_columns(&mut table);
        table
    }
}

/// 巢狀表格在儲存格內改為每列一段文字。
fn flatten(table: Table) -> impl Iterator<Item = Paragraph> {
    table.rows.into_iter().map(|row| {
        let mut runs = Vec::new();
        for run in row
            .into_iter()
            .flat_map(|cell| cell.paragraphs)
            .flat_map(|p| p.runs)
        {
            if !runs.is_empty() {
                runs.push(Run {
                    text: "  ".to_string(),
                    style: run.style.clone(),
                });
            }
            runs.push(run);
        }
        Paragraph {
            runs,
            ..Default::default()
        }
    })
}

/// 欄寬定義缺漏時補上平均寬度，確保每列的儲存格都有位置。
fn fit_columns(table: &mut Table) {
    let needed = table
        .rows
        .iter()
        .map(|row| row.iter().map(|c| c.span.clamp(1, 256)).sum::<usize>())
        .max()
        .unwrap_or(0)
        .min(256);
    if table.columns.len() < needed {
        let known: f32 = table.columns.iter().sum();
        let fill = match table.columns.len() {
            0 => 1.0,
            n => known / n as f32,
        };
        table.columns.resize(needed, fill);
    }
}

fn push_text(out: &mut Inline, text: &str, style: Style) {
    if text.is_empty() {
        return;
    }
    match out.runs.last_mut() {
        Some(last) if last.style == style => last.text.push_str(text),
        _ => out.runs.push(Run {
            text: text.to_string(),
            style,
        }),
    }
}

// ---------------------------------------------------------------- PowerPoint

struct SlideReader<'p, 'b> {
    package: &'p mut Package<'b>,
    rels: HashMap<String, String>,
    images: Images,
}

pub(super) fn parse_pptx(bytes: &[u8]) -> Result<Document, String> {
    let mut package = zip::ZipArchive::new(Cursor::new(bytes)).map_err(unreadable)?;
    let main = main_part(&mut package).unwrap_or_else(|| "ppt/presentation.xml".to_string());
    let xml = read_xml(&mut package, &main)?;
    let doc = roxmltree::Document::parse(&xml).map_err(unreadable)?;
    let rels = relationships(&mut package, &main);
    // `sldId` 同時有 `id` 與 `r:id`，只有後者帶命名空間。
    let slides: Vec<String> = doc
        .descendants()
        .filter(|n| n.tag_name().name() == "sldId")
        .filter_map(|n| {
            let id = n
                .attributes()
                .find(|a| a.name() == "id" && a.namespace().is_some())?;
            rels.get(id.value()).cloned()
        })
        .collect();
    let mut reader = SlideReader {
        package: &mut package,
        rels: HashMap::new(),
        images: Images::default(),
    };
    let mut blocks = Vec::new();
    for (i, path) in slides.iter().enumerate() {
        blocks.push(Block::Slide(i + 1));
        let Ok(xml) = read_xml(reader.package, path) else {
            continue;
        };
        let Ok(doc) = roxmltree::Document::parse(&xml) else {
            continue;
        };
        reader.rels = relationships(reader.package, path);
        if let Some(tree) = doc.descendants().find(|n| n.tag_name().name() == "spTree") {
            reader.shapes(tree, &mut blocks, 0);
        }
    }
    Ok(Document {
        blocks,
        images: reader.images.decoded,
    })
}

impl SlideReader<'_, '_> {
    fn shapes(&mut self, parent: Node<'_, '_>, out: &mut Vec<Block>, depth: usize) {
        if depth > MAX_DEPTH {
            return;
        }
        for node in parent.children() {
            match node.tag_name().name() {
                "sp" => shape(node, out),
                "grpSp" => self.shapes(node, out, depth + 1),
                "AlternateContent" => {
                    if let Some(node) = alternate(node) {
                        self.shapes(node, out, depth + 1);
                    }
                }
                "pic" => out.extend(picture(node, self.package, &self.rels, &mut self.images)),
                "graphicFrame" => {
                    if let Some(table) = node.descendants().find(|n| n.tag_name().name() == "tbl") {
                        out.push(Block::Table(slide_table(table)));
                    }
                }
                _ => {}
            }
        }
    }
}

fn shape(node: Node<'_, '_>, out: &mut Vec<Block>) {
    let placeholder = child(node, "nvSpPr")
        .and_then(|n| child(n, "nvPr"))
        .and_then(|n| child(n, "ph"));
    let kind = placeholder.map(|n| attr(n, "type").unwrap_or("body"));
    // 頁碼、日期與頁尾每頁重複，略過。
    if matches!(kind, Some("sldNum" | "dt" | "ftr")) {
        return;
    }
    let Some(body) = child(node, "txBody") else {
        return;
    };
    let title = matches!(kind, Some("title" | "ctrTitle"));
    let bullets = matches!(kind, Some("body" | "obj"));
    let paragraphs = slide_paragraphs(body, title, bullets);
    out.extend(
        paragraphs
            .into_iter()
            .filter(|p| !p.runs.is_empty())
            .map(Block::Paragraph),
    );
}

fn slide_paragraphs(body: Node<'_, '_>, title: bool, bullets: bool) -> Vec<Paragraph> {
    let mut number = 0;
    let mut paragraphs = Vec::new();
    for node in body.children().filter(|n| n.tag_name().name() == "p") {
        let ppr = child(node, "pPr");
        let has = |name| ppr.is_some_and(|n| child(n, name).is_some());
        let level: usize = ppr
            .and_then(|n| attr(n, "lvl")?.parse().ok())
            .unwrap_or(0)
            .min(8);
        let mut inline = Inline::default();
        for item in node.children() {
            let rpr = child(item, "rPr");
            let on = |name| {
                rpr.and_then(|n| attr(n, name))
                    .is_some_and(|v| !matches!(v, "0" | "false" | "none" | "noStrike"))
            };
            let style = Style {
                bold: title || on("b"),
                italic: on("i"),
                underline: on("u"),
                strike: on("strike"),
                size: if title { 22.0 } else { BODY_SIZE },
                // 投影片背景未重現，沿用原色可能看不見，因此一律用預設顏色。
                color: None,
            };
            match item.tag_name().name() {
                "r" | "fld" => {
                    let text = child(item, "t").and_then(|n| n.text()).unwrap_or_default();
                    push_text(&mut inline, text, style);
                }
                "br" => push_text(&mut inline, "\n", style),
                _ => {}
            }
        }
        let marker = if inline.runs.is_empty() || has("buNone") {
            None
        } else if has("buAutoNum") {
            number += 1;
            Some(Marker::Number(format!("{number}.")))
        } else {
            (has("buChar") || bullets).then_some(Marker::Bullet)
        };
        let align = match ppr.and_then(|n| attr(n, "algn")) {
            Some("ctr") => Align::Center,
            Some("r") => Align::Max,
            _ => Align::Min,
        };
        let depth = level + usize::from(marker.is_some());
        paragraphs.push(Paragraph {
            runs: inline.runs,
            marker,
            indent: depth as f32 * INDENT_STEP,
            align,
            space_before: 0.0,
        });
    }
    paragraphs
}

fn slide_table(node: Node<'_, '_>) -> Table {
    let mut table = Table {
        columns: child(node, "tblGrid")
            .into_iter()
            .flat_map(|n| n.children())
            .filter_map(|n| attr(n, "w")?.parse::<f32>().ok())
            .map(|w| w.max(1.0))
            .collect(),
        rows: Vec::new(),
    };
    for row in node.children().filter(|n| n.tag_name().name() == "tr") {
        let cells = row
            .children()
            .filter(|n| n.tag_name().name() == "tc" && attr(*n, "hMerge") != Some("1"))
            .map(|cell| TableCell {
                paragraphs: child(cell, "txBody")
                    .map(|body| slide_paragraphs(body, false, false))
                    .unwrap_or_default(),
                span: attr(cell, "gridSpan")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(1),
                fill: None,
            })
            .collect();
        table.rows.push(cells);
    }
    fit_columns(&mut table);
    table
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::docview::rich::RichView;
    use crate::docview::tests::zip_bytes;

    pub(crate) fn sample_docx() -> Vec<u8> {
        let document = r#"<w:document xmlns:w="w" xmlns:mc="mc" xmlns:v="v"><w:body>
            <w:p><w:pPr><w:pStyle w:val="H1"/></w:pPr><w:r><w:t>Report</w:t></w:r></w:p>
            <w:p><w:r><w:rPr><w:b/><w:color w:val="FF0000"/></w:rPr><w:t>Bold</w:t></w:r>
                 <w:r><w:rPr><w:b w:val="0"/></w:rPr><w:t xml:space="preserve"> plain</w:t></w:r>
                 <w:del><w:r><w:delText>gone</w:delText></w:r></w:del>
                 <w:ins><w:r><w:t>+new</w:t></w:r></w:ins></w:p>
            <w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr><w:r><w:t>first</w:t></w:r></w:p>
            <w:p><w:pPr><w:numPr><w:ilvl w:val="1"/><w:numId w:val="1"/></w:numPr></w:pPr><w:r><w:t>nested</w:t></w:r></w:p>
            <w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr><w:r><w:t>second</w:t></w:r></w:p>
            <w:tbl><w:tblGrid><w:gridCol w:w="1000"/><w:gridCol w:w="3000"/></w:tblGrid>
              <w:tr><w:tc><w:p><w:r><w:t>a</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>b</w:t></w:r></w:p></w:tc></w:tr>
              <w:tr><w:tc><w:tcPr><w:gridSpan w:val="2"/></w:tcPr><w:p><w:r><w:t>wide</w:t></w:r></w:p></w:tc></w:tr>
            </w:tbl>
            <w:p><w:r><mc:AlternateContent>
              <mc:Choice><w:drawing><w:txbxContent><w:p><w:r><w:t>boxed</w:t></w:r></w:p></w:txbxContent></w:drawing></mc:Choice>
              <mc:Fallback><w:pict><w:txbxContent><w:p><w:r><w:t>boxed</w:t></w:r></w:p></w:txbxContent></w:pict></mc:Fallback>
            </mc:AlternateContent></w:r></w:p>
            </w:body></w:document>"#;
        let styles = r#"<w:styles xmlns:w="w"><w:style w:type="paragraph" w:styleId="H1">
            <w:pPr><w:outlineLvl w:val="0"/></w:pPr></w:style></w:styles>"#;
        let numbering = r#"<w:numbering xmlns:w="w"><w:abstractNum w:abstractNumId="7">
            <w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="taiwaneseCountingThousand"/><w:lvlText w:val="%1、"/></w:lvl>
            <w:lvl w:ilvl="1"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="(%2)"/></w:lvl>
            </w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="7"/></w:num></w:numbering>"#;
        zip_bytes(&[
            ("word/document.xml", document),
            ("word/styles.xml", styles),
            ("word/numbering.xml", numbering),
        ])
    }

    #[test]
    fn docx_keeps_text_order_lists_and_tables() {
        let doc = parse_docx(&sample_docx()).unwrap();
        let Block::Paragraph(heading) = &doc.blocks[0] else {
            panic!("expected heading");
        };
        assert!(heading.runs[0].style.bold && heading.runs[0].style.size > BODY_SIZE);
        let Block::Paragraph(second) = &doc.blocks[1] else {
            panic!("expected paragraph");
        };
        assert_eq!(second.runs[0].style.color, Some(Color32::RED));
        assert!(second.runs[0].style.bold && !second.runs[1].style.bold);
        assert_eq!(
            RichView::new(doc).text(),
            "Report\nBold plain+new\n一、 first\n(1) nested\n二、 second\na\tb\nwide\nboxed\n"
        );
    }

    #[test]
    fn pptx_follows_the_presentation_order() {
        let slide = |title: &str, body: &str| {
            format!(
                r#"<p:sld xmlns:p="p" xmlns:a="a"><p:cSld><p:spTree>
                <p:sp><p:nvSpPr><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr>
                  <p:txBody><a:p><a:r><a:t>{title}</a:t></a:r></a:p></p:txBody></p:sp>
                <p:sp><p:nvSpPr><p:nvPr><p:ph idx="1"/></p:nvPr></p:nvSpPr>
                  <p:txBody><a:p><a:r><a:t>{body}</a:t></a:r></a:p></p:txBody></p:sp>
                <p:sp><p:nvSpPr><p:nvPr><p:ph type="sldNum"/></p:nvPr></p:nvSpPr>
                  <p:txBody><a:p><a:r><a:t>9</a:t></a:r></a:p></p:txBody></p:sp>
                </p:spTree></p:cSld></p:sld>"#
            )
        };
        let bytes = zip_bytes(&[
            (
                "ppt/presentation.xml",
                r#"<p:presentation xmlns:p="p" xmlns:r="r"><p:sldIdLst>
                   <p:sldId id="256" r:id="rId2"/><p:sldId id="257" r:id="rId1"/>
                   </p:sldIdLst></p:presentation>"#,
            ),
            (
                "ppt/_rels/presentation.xml.rels",
                r#"<Relationships><Relationship Id="rId1" Target="slides/slide1.xml"/>
                   <Relationship Id="rId2" Target="/ppt/slides/slide2.xml"/></Relationships>"#,
            ),
            ("ppt/slides/slide1.xml", &slide("One", "x")),
            ("ppt/slides/slide2.xml", &slide("Two", "y")),
        ]);
        let view = RichView::new(parse_pptx(&bytes).unwrap());
        assert_eq!(view.slide_count(), 2);
        assert_eq!(view.text(), "\n--- 1 ---\nTwo\ny\n\n--- 2 ---\nOne\nx\n");
    }

    #[test]
    fn formats_list_numbers() {
        assert_eq!(format_ordinal(4, "lowerRoman"), "iv");
        assert_eq!(format_ordinal(28, "upperLetter"), "BB");
        assert_eq!(format_ordinal(21, "taiwaneseCounting"), "二十一");
        assert_eq!(format_ordinal(10, "chineseCounting"), "十");
        assert_eq!(
            resolve_target("ppt/slides", "../media/a.png"),
            "ppt/media/a.png"
        );
    }
}
