//! 内蔵HTMLサブセットレンダラ (Phase 3本丸の第一歩)。
//!
//! HTML(html5everパース) → Taffy(flex/blockレイアウト) →
//! tiny-skia描画 (+cosmic-textテキスト) のパイプライン。
//! 出力は透過Pixmapで、compositorが最前面オーバーレイとして合成する。
//!
//! 対応サブセット (README参照):
//! - タグ: div/span/p/button/h1-h4 (他は透過コンテナ扱い。head/style/scriptは無視)
//! - CSS: display(flex/block/none), flex-direction, justify-content,
//!   align-items, gap, padding, margin, width, height(px/%),
//!   background(-color), color, font-size(px), border-radius(px), flex-grow

use std::{borrow::Cow, cell::RefCell, collections::HashMap, path::Path, rc::Rc};

use cosmic_text::{
    Attrs, Buffer, Color as CosmicColor, Family, FontSystem, Metrics, Shaping, SwashCache,
};
use html5ever::interface::{ElemName, ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::{
    parse_document,
    tendril::{StrTendril, TendrilSink},
    Attribute, LocalName, Namespace, ParseOpts, QualName,
};
use taffy::{
    prelude::*,
    style::AvailableSpace,
    tree::{Baselines, LayoutInput, LayoutOutput},
};
use tiny_skia::{
    FillRule, Paint, PathBuilder, Pixmap, PremultipliedColorU8, Rect as SkRect,
    Transform as SkTransform,
};

/// 再帰走査の最大深さ。深いネストでスタックオーバーフローさせないための上限。
/// 通常のUIでは十分大きく、悪意ある/壊れたHTMLはここで打ち切る。
const MAX_DOM_DEPTH: usize = 256;

// ---------------------------------------------------------------------------
// DOM (html5ever TreeSinkの最小実装)
// ---------------------------------------------------------------------------

#[derive(Debug)]
enum DomNode {
    Document,
    Element {
        tag: String,
        attrs: HashMap<String, String>,
    },
    Text(String),
}

#[derive(Clone, Debug)]
struct DomHandle(Rc<RefCell<DomTree>>);

#[derive(Debug)]
struct DomTree {
    node: DomNode,
    children: Vec<DomHandle>,
}

/// elem_name用の所有型。
#[derive(Debug, Clone)]
struct DomElemName {
    ns: Namespace,
    local: LocalName,
}

impl ElemName for DomElemName {
    fn ns(&self) -> &Namespace {
        &self.ns
    }

    fn local_name(&self) -> &LocalName {
        &self.local
    }
}

#[derive(Default)]
struct DomSink {
    root: RefCell<Option<DomHandle>>,
}

impl DomSink {
    fn new_node(&self, node: DomNode) -> DomHandle {
        DomHandle(Rc::new(RefCell::new(DomTree {
            node,
            children: Vec::new(),
        })))
    }
}

fn html_ns() -> Namespace {
    Namespace::from("http://www.w3.org/1999/xhtml")
}

fn qual_tag(name: &QualName) -> String {
    name.local.to_string().to_ascii_lowercase()
}

impl TreeSink for DomSink {
    type Handle = DomHandle;
    type Output = DomHandle;
    type ElemName<'a> = DomElemName;

    fn finish(self) -> DomHandle {
        self.root.borrow().clone().expect("no document parsed")
    }

    fn parse_error(&self, _msg: Cow<'static, str>) {}

    fn get_document(&self) -> DomHandle {
        if let Some(root) = self.root.borrow().clone() {
            return root;
        }
        let doc = self.new_node(DomNode::Document);
        *self.root.borrow_mut() = Some(doc.clone());
        doc
    }

    fn elem_name<'a>(&'a self, target: &'a DomHandle) -> DomElemName {
        let borrowed = target.0.borrow();
        match &borrowed.node {
            DomNode::Element { tag, .. } => DomElemName {
                ns: html_ns(),
                local: LocalName::from(tag.as_str()),
            },
            _ => DomElemName {
                ns: html_ns(),
                local: LocalName::from("unknown"),
            },
        }
    }

    fn create_element(
        &self,
        name: QualName,
        attrs: Vec<Attribute>,
        _flags: ElementFlags,
    ) -> DomHandle {
        let mut map = HashMap::new();
        for attr in attrs {
            map.insert(
                attr.name.local.to_string().to_ascii_lowercase(),
                attr.value.to_string(),
            );
        }
        self.new_node(DomNode::Element {
            tag: qual_tag(&name),
            attrs: map,
        })
    }

    fn create_comment(&self, _text: StrTendril) -> DomHandle {
        self.new_node(DomNode::Text(String::new()))
    }

    fn create_pi(&self, _target: StrTendril, _data: StrTendril) -> DomHandle {
        self.new_node(DomNode::Text(String::new()))
    }

    fn append(&self, parent: &DomHandle, child: NodeOrText<DomHandle>) {
        match child {
            NodeOrText::AppendNode(node) => parent.0.borrow_mut().children.push(node),
            NodeOrText::AppendText(text) => parent
                .0
                .borrow_mut()
                .children
                .push(self.new_node(DomNode::Text(text.to_string()))),
        }
    }

    fn append_based_on_parent_node(
        &self,
        element: &DomHandle,
        _prev_element: &DomHandle,
        child: NodeOrText<DomHandle>,
    ) {
        self.append(element, child);
    }

    fn append_doctype_to_document(
        &self,
        _name: StrTendril,
        _public_id: StrTendril,
        _system_id: StrTendril,
    ) {
    }

    fn get_template_contents(&self, target: &DomHandle) -> DomHandle {
        target.clone()
    }

    fn same_node(&self, x: &DomHandle, y: &DomHandle) -> bool {
        Rc::ptr_eq(&x.0, &y.0)
    }

    fn set_quirks_mode(&self, _mode: QuirksMode) {}

    fn append_before_sibling(&self, sibling: &DomHandle, new_node: NodeOrText<DomHandle>) {
        // 親参照を持たないため、rootからの走査で挿入位置を探す。
        if let Some(root) = self.root.borrow().clone() {
            let _ = insert_before_recursive(&root, sibling, new_node);
        }
        // 見つからなければ捨てる (サブセット文書では稀)
    }

    fn add_attrs_if_missing(&self, target: &DomHandle, attrs: Vec<Attribute>) {
        if let DomNode::Element { attrs: map, .. } = &mut target.0.borrow_mut().node {
            for attr in attrs {
                map.entry(attr.name.local.to_string().to_ascii_lowercase())
                    .or_insert_with(|| attr.value.to_string());
            }
        }
    }

    fn remove_from_parent(&self, target: &DomHandle) {
        if let Some(root) = self.root.borrow().clone() {
            remove_child_recursive(&root, target);
        }
    }

    fn reparent_children(&self, node: &DomHandle, new_parent: &DomHandle) {
        let children = std::mem::take(&mut node.0.borrow_mut().children);
        new_parent.0.borrow_mut().children.extend(children);
    }
}

fn insert_before_recursive(
    parent: &DomHandle,
    sibling: &DomHandle,
    new_node: NodeOrText<DomHandle>,
) -> bool {
    insert_before_recursive_at(parent, sibling, new_node, 0)
}

fn insert_before_recursive_at(
    parent: &DomHandle,
    sibling: &DomHandle,
    new_node: NodeOrText<DomHandle>,
    depth: usize,
) -> bool {
    if depth > MAX_DOM_DEPTH {
        return false;
    }
    let pos = {
        let borrowed = parent.0.borrow();
        borrowed
            .children
            .iter()
            .position(|c| Rc::ptr_eq(&c.0, &sibling.0))
    };
    if let Some(pos) = pos {
        let node = match new_node {
            NodeOrText::AppendNode(node) => node,
            NodeOrText::AppendText(text) => DomHandle(Rc::new(RefCell::new(DomTree {
                node: DomNode::Text(text.to_string()),
                children: Vec::new(),
            }))),
        };
        parent.0.borrow_mut().children.insert(pos, node);
        return true;
    }
    let children = parent.0.borrow().children.clone();
    for child in children {
        if insert_before_recursive_at(&child, sibling, clone_node_or_text(&new_node), depth + 1) {
            return true;
        }
    }
    false
}

fn clone_node_or_text(node: &NodeOrText<DomHandle>) -> NodeOrText<DomHandle> {
    match node {
        NodeOrText::AppendNode(handle) => NodeOrText::AppendNode(handle.clone()),
        NodeOrText::AppendText(text) => NodeOrText::AppendText(text.clone()),
    }
}

fn remove_child_recursive(parent: &DomHandle, target: &DomHandle) {
    remove_child_recursive_at(parent, target, 0);
}

fn remove_child_recursive_at(parent: &DomHandle, target: &DomHandle, depth: usize) {
    if depth > MAX_DOM_DEPTH {
        return;
    }
    {
        let mut borrowed = parent.0.borrow_mut();
        borrowed.children.retain(|c| !Rc::ptr_eq(&c.0, &target.0));
    }
    let children = parent.0.borrow().children.clone();
    for child in children {
        remove_child_recursive_at(&child, target, depth + 1);
    }
}

fn parse_html(html: &str) -> DomHandle {
    let sink = DomSink::default();
    let mut input = html.as_bytes();
    match parse_document(sink, ParseOpts::default())
        .from_utf8()
        .read_from(&mut input)
    {
        Ok(root) => root,
        Err(e) => {
            // 不正HTMLでもパニックさせない (空のdocumentを返す)
            tracing::warn!("overlay html parse failed: {e}");
            DomHandle(Rc::new(RefCell::new(DomTree {
                node: DomNode::Document,
                children: Vec::new(),
            })))
        }
    }
}

// ---------------------------------------------------------------------------
// CSSサブセット
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Rgba(u8, u8, u8, u8);

impl Rgba {
    fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self(r, g, b, 255)
    }

    #[allow(dead_code)]
    fn is_transparent(&self) -> bool {
        self.3 == 0
    }
}

fn parse_color(value: &str) -> Option<Rgba> {
    let v = value.trim().to_ascii_lowercase();
    if let Some(hex) = v.strip_prefix('#') {
        let (r, g, b, a) = match hex.len() {
            3 => {
                let n = |i: usize| -> Option<u8> {
                    u8::from_str_radix(&hex[i..i + 1].repeat(2), 16).ok()
                };
                (n(0)?, n(1)?, n(2)?, 255)
            }
            4 => {
                let n = |i: usize| -> Option<u8> {
                    u8::from_str_radix(&hex[i..i + 1].repeat(2), 16).ok()
                };
                (n(0)?, n(1)?, n(2)?, n(3)?)
            }
            6 => (
                u8::from_str_radix(&hex[0..2], 16).ok()?,
                u8::from_str_radix(&hex[2..4], 16).ok()?,
                u8::from_str_radix(&hex[4..6], 16).ok()?,
                255,
            ),
            8 => (
                u8::from_str_radix(&hex[0..2], 16).ok()?,
                u8::from_str_radix(&hex[2..4], 16).ok()?,
                u8::from_str_radix(&hex[4..6], 16).ok()?,
                u8::from_str_radix(&hex[6..8], 16).ok()?,
            ),
            _ => return None,
        };
        return Some(Rgba(r, g, b, a));
    }
    if let Some(inner) = v
        .strip_prefix("rgba(")
        .or_else(|| v.strip_prefix("rgb("))
        .and_then(|s| s.strip_suffix(')'))
    {
        let parts: Vec<&str> = inner.split(',').collect();
        if parts.len() == 3 || parts.len() == 4 {
            let n = |s: &str| s.trim().parse::<u8>().ok();
            let a = if parts.len() == 4 {
                let av = parts[3].trim().parse::<f32>().ok()?;
                (av.clamp(0.0, 1.0) * 255.0) as u8
            } else {
                255
            };
            return Some(Rgba(n(parts[0])?, n(parts[1])?, n(parts[2])?, a));
        }
        return None;
    }
    Some(match v.as_str() {
        "white" => Rgba::rgb(255, 255, 255),
        "black" => Rgba::rgb(0, 0, 0),
        "red" => Rgba::rgb(255, 0, 0),
        "green" => Rgba::rgb(0, 200, 0),
        "blue" => Rgba::rgb(0, 120, 255),
        "yellow" => Rgba::rgb(255, 235, 59),
        "orange" => Rgba::rgb(255, 152, 0),
        "pink" => Rgba::rgb(233, 30, 99),
        "purple" => Rgba::rgb(156, 39, 176),
        "cyan" | "aqua" => Rgba::rgb(0, 188, 212),
        "teal" => Rgba::rgb(0, 150, 136),
        "lime" => Rgba::rgb(139, 195, 74),
        "brown" => Rgba::rgb(121, 85, 72),
        "navy" => Rgba::rgb(0, 0, 128),
        "olive" => Rgba::rgb(128, 128, 0),
        "maroon" => Rgba::rgb(128, 0, 0),
        "silver" => Rgba::rgb(192, 192, 192),
        "gray" | "grey" => Rgba::rgb(128, 128, 128),
        "magenta" | "fuchsia" => Rgba::rgb(255, 0, 255),
        "transparent" => Rgba(0, 0, 0, 0),
        _ => return None,
    })
}

fn parse_px(value: &str) -> Option<f32> {
    let trimmed = value.trim();
    trimmed
        .strip_suffix("px")
        .unwrap_or(trimmed)
        .parse::<f32>()
        .ok()
}

/// 2Dアフィン (translate/scale/rotate)。transform-origin は要素中心。
#[derive(Debug, Clone, Copy)]
struct Transform2D {
    tx: f32,
    ty: f32,
    sx: f32,
    sy: f32,
    rotate_deg: f32,
}

impl Default for Transform2D {
    fn default() -> Self {
        Self {
            tx: 0.0,
            ty: 0.0,
            sx: 1.0,
            sy: 1.0,
            rotate_deg: 0.0,
        }
    }
}

#[derive(Debug, Clone)]
struct CssStyle {
    display_flex: Option<bool>, // None=block相当, Some(true)=flex
    hidden: bool,
    flex_direction_column: bool,
    justify: JustifyContent,
    align: AlignItems,
    gap: f32,
    padding: [f32; 4], // top right bottom left
    margin: [f32; 4],
    width_px: Option<f32>,
    width_pct: Option<f32>,
    height_px: Option<f32>,
    height_pct: Option<f32>,
    background: Option<Rgba>,
    color: Rgba,
    font_size: f32,
    bold: bool,
    border_radius: f32,
    flex_grow: f32,
    opacity: f32,
    font_family: Option<String>,
    transform: Transform2D,
    /// `transition` に指定された時間 (ms)。オーバーレイ全体のクロスフェードに使う。
    transition_ms: Option<u32>,
}

impl Default for CssStyle {
    fn default() -> Self {
        Self {
            display_flex: None,
            hidden: false,
            flex_direction_column: false,
            justify: JustifyContent::START,
            align: AlignItems::START,
            gap: 0.0,
            padding: [0.0; 4],
            margin: [0.0; 4],
            width_px: None,
            width_pct: None,
            height_px: None,
            height_pct: None,
            background: None,
            color: Rgba::rgb(232, 236, 248),
            font_size: 14.0,
            bold: false,
            border_radius: 0.0,
            flex_grow: 0.0,
            opacity: 1.0,
            font_family: None,
            transform: Transform2D::default(),
            transition_ms: None,
        }
    }
}

/// `transition` / `transition-duration` から時間 (ms) を取り出す。複数指定は最大。
fn parse_transition_ms(value: &str) -> Option<u32> {
    let mut best = 0u32;
    for token in value.split([',', ' ']).filter(|s| !s.trim().is_empty()) {
        let t = token.trim();
        if let Some(n) = t.strip_suffix("ms").and_then(|s| s.parse::<f32>().ok()) {
            best = best.max(n.max(0.0) as u32);
        } else if let Some(n) = t.strip_suffix('s').and_then(|s| s.parse::<f32>().ok()) {
            best = best.max((n.max(0.0) * 1000.0) as u32);
        }
    }
    (best > 0).then_some(best)
}

/// `transform: translate(x,y) scale(s) rotate(deg)` を解析する。
fn parse_transform(value: &str, base: Transform2D) -> Transform2D {
    let mut t = base;
    let mut rest = value;
    while let Some(open) = rest.find('(') {
        let name = rest[..open].trim().to_ascii_lowercase();
        let Some(close) = rest[open..].find(')') else {
            break;
        };
        let args: Vec<f32> = rest[open + 1..open + close]
            .split([',', ' '])
            .filter(|s| !s.trim().is_empty())
            .filter_map(|s| parse_px(s.trim()))
            .collect();
        match name.as_str() {
            "translate" => {
                t.tx += args.first().copied().unwrap_or(0.0);
                t.ty += args.get(1).copied().unwrap_or(0.0);
            }
            "translatex" => t.tx += args.first().copied().unwrap_or(0.0),
            "translatey" => t.ty += args.first().copied().unwrap_or(0.0),
            "scale" => {
                let s = args.first().copied().unwrap_or(1.0);
                t.sx *= s;
                t.sy *= args.get(1).copied().unwrap_or(s);
            }
            "scalex" => t.sx *= args.first().copied().unwrap_or(1.0),
            "scaley" => t.sy *= args.first().copied().unwrap_or(1.0),
            "rotate" => t.rotate_deg += args.first().copied().unwrap_or(0.0),
            _ => {}
        }
        rest = &rest[open + close + 1..];
    }
    t
}

/// `font-family` の先頭ファミリ名を取り出す (クォート除去、総称は無視)。
fn parse_font_family(value: &str) -> Option<String> {
    let first = value.split(',').next()?.trim();
    let name = first.trim_matches(|c| c == '"' || c == '\'');
    let lower = name.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "serif" | "sans-serif" | "monospace" | "cursive" | "fantasy" | "system-ui"
    ) {
        return None;
    }
    if name.is_empty() {
        None
    } else {
        Some(name.to_string())
    }
}

fn parse_box4(value: &str) -> [f32; 4] {
    let nums: Vec<f32> = value.split_whitespace().filter_map(parse_px).collect();
    match nums.len() {
        0 => [0.0; 4],
        1 => [nums[0]; 4],
        2 => [nums[0], nums[1], nums[0], nums[1]],
        3 => [nums[0], nums[1], nums[2], nums[1]],
        _ => [nums[0], nums[1], nums[2], nums[3]],
    }
}

fn parse_style_attr(attr: Option<&String>, inherited: &CssStyle, tag: &str) -> CssStyle {
    let mut style = CssStyle {
        color: inherited.color,
        font_size: match tag {
            "h1" => 28.0,
            "h2" => 22.0,
            "h3" => 18.0,
            _ => inherited.font_size,
        },
        bold: inherited.bold || matches!(tag, "b" | "strong" | "h1" | "h2" | "h3" | "h4"),
        font_family: inherited.font_family.clone(),
        ..Default::default()
    };
    let Some(attr) = attr else {
        return style;
    };
    for decl in attr.split(';') {
        let mut parts = decl.splitn(2, ':');
        let (Some(prop), Some(value)) = (parts.next(), parts.next()) else {
            continue;
        };
        match prop.trim().to_ascii_lowercase().as_str() {
            "display" => match value.trim() {
                "flex" => style.display_flex = Some(true),
                "none" => style.hidden = true,
                _ => style.display_flex = Some(false),
            },
            "flex-direction" => style.flex_direction_column = value.trim() == "column",
            "justify-content" => {
                style.justify = match value.trim() {
                    "center" => JustifyContent::CENTER,
                    "flex-end" | "end" => JustifyContent::END,
                    "space-between" => JustifyContent::SPACE_BETWEEN,
                    _ => JustifyContent::START,
                }
            }
            "align-items" => {
                style.align = match value.trim() {
                    "center" => AlignItems::CENTER,
                    "flex-end" | "end" => AlignItems::END,
                    "stretch" => AlignItems::STRETCH,
                    _ => AlignItems::START,
                }
            }
            "gap" => style.gap = parse_px(value).unwrap_or(0.0),
            "padding" => style.padding = parse_box4(value),
            "margin" => style.margin = parse_box4(value),
            "width" => {
                let v = value.trim();
                if let Some(p) = v.strip_suffix('%') {
                    style.width_pct = p.parse().ok();
                } else {
                    style.width_px = parse_px(v);
                }
            }
            "height" => {
                let v = value.trim();
                if let Some(p) = v.strip_suffix('%') {
                    style.height_pct = p.parse().ok();
                } else {
                    style.height_px = parse_px(v);
                }
            }
            "background" | "background-color" => style.background = parse_color(value),
            "color" => {
                if let Some(c) = parse_color(value) {
                    style.color = c;
                }
            }
            "font-size" => {
                if let Some(px) = parse_px(value) {
                    style.font_size = px.max(1.0);
                }
            }
            "border-radius" => style.border_radius = parse_px(value).unwrap_or(0.0).max(0.0),
            "flex-grow" => style.flex_grow = value.trim().parse().unwrap_or(0.0),
            "font-weight" => {
                style.bold = matches!(value.trim(), "bold" | "700" | "800" | "900");
            }
            "opacity" => {
                if let Ok(v) = value.trim().parse::<f32>() {
                    style.opacity = v.clamp(0.0, 1.0);
                }
            }
            "font-family" => {
                if let Some(f) = parse_font_family(value) {
                    style.font_family = Some(f);
                }
            }
            "transform" => {
                style.transform = parse_transform(value, Transform2D::default());
            }
            "transition" | "transition-duration" => {
                if let Some(ms) = parse_transition_ms(value) {
                    style.transition_ms = Some(ms);
                }
            }
            _ => {}
        }
    }
    style
}

// ---------------------------------------------------------------------------
// レイアウト (Taffy) + ペイント情報
// ---------------------------------------------------------------------------

/// 無視するサブツリー (中身を描画しないタグ)
fn is_ignored_subtree(tag: &str) -> bool {
    matches!(
        tag,
        "head" | "style" | "script" | "title" | "meta" | "link" | "noscript"
    )
}

/// 子供だけ透過的に扱うタグ (html/body等)
fn is_transparent_tag(tag: &str) -> bool {
    matches!(tag, "html" | "body")
}

#[derive(Debug, Clone)]
struct TextMeasure {
    text: String,
    font_size: f32,
    bold: bool,
    family: Option<String>,
    /// テキストを持たない葉 (img/空div) の確定サイズ (px)。Someならこれを返す。
    size: Option<(f32, f32)>,
}

#[derive(Debug, Clone)]
struct PaintBox {
    background: Option<Rgba>,
    border_radius: f32,
    text: Option<(String, Rgba, f32, bool, Option<String>)>,
    opacity: f32,
    transform: Transform2D,
    /// 解決済み画像パス (assets マップのキー)。
    image: Option<String>,
    /// 画像のフィット ("contain"/"cover"/"fill")。
    image_fit: String,
}

pub struct WebUi {
    // measureクロージャの高階ライフタイム要求を満たすため共有借用にする
    fonts: RefCell<FontSystem>,
    swash: SwashCache,
    /// 直近のrenderで見つかった最大の `transition` 時間 (ms)。
    transition_ms: Option<u32>,
}

impl WebUi {
    pub fn new() -> Self {
        Self {
            fonts: RefCell::new(FontSystem::new()),
            swash: SwashCache::new(),
            transition_ms: None,
        }
    }

    /// 直近のrenderで宣言されていた transition 時間 (ms)。
    pub fn transition_ms(&self) -> Option<u32> {
        self.transition_ms
    }

    /// タイトルバー用pixmapを生成する (背景+タイトル文字1行)。
    /// 幅w・高さはTITLEBAR_H固定。空タイトルは"(untitled)"表示。
    pub fn render_titlebar(&mut self, w: u32, title: &str) -> Option<Pixmap> {
        const H: u32 = super::TITLEBAR_H as u32;
        if w < 1 {
            return None;
        }
        let mut pixmap = Pixmap::new(w, H)?;
        let mut bg = Paint::default();
        bg.set_color_rgba8(0x1a, 0x21, 0x38, 255);
        bg.anti_alias = false;
        if let Some(rect) = SkRect::from_xywh(0.0, 0.0, w as f32, H as f32) {
            pixmap.fill_rect(rect, &bg, SkTransform::identity(), None);
        }
        let text = if title.is_empty() {
            "(untitled)"
        } else {
            title
        };
        let mut fonts = self.fonts.borrow_mut();
        draw_text(
            &mut fonts,
            &mut self.swash,
            &mut pixmap,
            text,
            Rgba::rgb(0xe8, 0xec, 0xf8),
            13.0,
            true,
            None,
            10.0,
            6.0,
            (w as f32) - 20.0,
        );
        Some(pixmap)
    }

    /// HTMLをviewportサイズで描画し、透過Pixmapを返す。
    pub fn render(
        &mut self,
        html: &str,
        viewport_w: u32,
        viewport_h: u32,
    ) -> anyhow::Result<Pixmap> {
        let root = parse_html(html);
        self.transition_ms = None;
        let assets = load_assets(&root);
        let mut taffy: TaffyTree<TextMeasure> = TaffyTree::new();
        let mut paints: HashMap<NodeId, PaintBox> = HashMap::new();
        let inherited = CssStyle::default();
        let taffy_root = self.build_node(&mut taffy, &mut paints, &root, &inherited, 0, &assets)?;

        let space = Size {
            width: AvailableSpace::Definite(viewport_w as f32),
            height: AvailableSpace::Definite(viewport_h as f32),
        };
        let fonts = &self.fonts;
        taffy
            .compute_layout_with_measure(
                taffy_root,
                space,
                &mut |input: LayoutInput,
                      _node: NodeId,
                      ctx: Option<&mut TextMeasure>,
                      _style: &Style| {
                    match ctx {
                        Some(m) => {
                            // テキストを持たない葉 (img/空div) は確定サイズを返す。
                            if let Some((w, h)) = m.size {
                                return LayoutOutput::from_sizes_and_baselines(
                                    Size {
                                        width: w,
                                        height: h,
                                    },
                                    Rect::ZERO,
                                    Baselines::NONE,
                                );
                            }
                            let max_w = input.known_dimensions.width;
                            let (w, h) = measure_text(
                                &mut fonts.borrow_mut(),
                                &m.text,
                                m.font_size,
                                m.bold,
                                m.family.as_deref(),
                                max_w,
                            );
                            LayoutOutput::from_sizes_and_baselines(
                                Size {
                                    width: w,
                                    height: h,
                                },
                                Rect::ZERO,
                                Baselines::NONE,
                            )
                        }
                        None => LayoutOutput::from_sizes_and_baselines(
                            Size::ZERO,
                            Rect::ZERO,
                            Baselines::NONE,
                        ),
                    }
                },
            )
            .map_err(|e| anyhow::anyhow!("taffy layout failed: {e:?}"))?;

        let mut pixmap = tiny_skia::Pixmap::new(viewport_w, viewport_h)
            .ok_or_else(|| anyhow::anyhow!("pixmap alloc failed"))?;
        self.paint_node(
            &mut taffy,
            &paints,
            &assets,
            taffy_root,
            &mut pixmap,
            0.0,
            0.0,
            0,
        )?;
        Ok(pixmap)
    }

    fn build_node(
        &mut self,
        taffy: &mut TaffyTree<TextMeasure>,
        paints: &mut HashMap<NodeId, PaintBox>,
        handle: &DomHandle,
        inherited: &CssStyle,
        depth: usize,
        assets: &HashMap<String, tiny_skia::Pixmap>,
    ) -> anyhow::Result<NodeId> {
        // 深すぎるネストはスタックオーバーフローを招くため拒否する。
        if depth > MAX_DOM_DEPTH {
            anyhow::bail!("html nesting too deep (> {MAX_DOM_DEPTH})");
        }
        // 先に種類判定だけ行い、borrowを終わらせる
        enum Kind {
            Doc(Vec<DomHandle>),
            Txt(String),
            El(String, HashMap<String, String>, Vec<DomHandle>),
        }
        let kind = {
            let borrowed = handle.0.borrow();
            match &borrowed.node {
                DomNode::Document => Kind::Doc(borrowed.children.clone()),
                DomNode::Text(text) => Kind::Txt(collapse_ws(text)),
                DomNode::Element { tag, attrs } => {
                    Kind::El(tag.clone(), attrs.clone(), borrowed.children.clone())
                }
            }
        };
        match kind {
            Kind::Doc(children) => {
                let mut kids = Vec::new();
                for child in &children {
                    if is_blank_handle(child) {
                        continue;
                    }
                    kids.push(self.build_node(
                        taffy,
                        paints,
                        child,
                        inherited,
                        depth + 1,
                        assets,
                    )?);
                }
                // 文書ルートはviewportいっぱいの縦flex
                let root_style = CssStyle {
                    display_flex: Some(true),
                    flex_direction_column: true,
                    ..Default::default()
                };
                let id = taffy
                    .new_with_children(taffy_style(&root_style)?, &kids)
                    .map_err(|e| anyhow::anyhow!("taffy build failed: {e:?}"))?;
                Ok(id)
            }
            Kind::Txt(text) => {
                // 空テキストもDisplay::Noneの葉として捨てる (計測は空→ゼロ)
                if text.is_empty() {
                    return taffy
                        .new_leaf_with_context(
                            taffy::style::Style {
                                display: Display::None,
                                ..Default::default()
                            },
                            TextMeasure {
                                text: String::new(),
                                font_size: inherited.font_size,
                                bold: inherited.bold,
                                family: inherited.font_family.clone(),
                                size: None,
                            },
                        )
                        .map_err(|e| anyhow::anyhow!("taffy leaf failed: {e:?}"));
                }
                let id = taffy
                    .new_leaf_with_context(
                        taffy_style(inherited)?,
                        TextMeasure {
                            text: text.clone(),
                            font_size: inherited.font_size,
                            bold: inherited.bold,
                            family: inherited.font_family.clone(),
                            size: None,
                        },
                    )
                    .map_err(|e| anyhow::anyhow!("taffy leaf failed: {e:?}"))?;
                paints.insert(
                    id,
                    PaintBox {
                        background: None,
                        border_radius: 0.0,
                        text: Some((
                            text,
                            inherited.color,
                            inherited.font_size,
                            inherited.bold,
                            inherited.font_family.clone(),
                        )),
                        opacity: inherited.opacity,
                        transform: Transform2D::default(),
                        image: None,
                        image_fit: String::new(),
                    },
                );
                Ok(id)
            }
            Kind::El(tag, attrs, children) => {
                // 無視サブツリーとdisplay:noneは空の葉として捨てる
                let hidden = is_ignored_subtree(&tag)
                    || parse_style_attr(attrs.get("style"), inherited, &tag).hidden;
                if hidden {
                    return taffy
                        .new_leaf_with_context(
                            taffy::style::Style {
                                display: Display::None,
                                ..Default::default()
                            },
                            TextMeasure {
                                text: String::new(),
                                font_size: inherited.font_size,
                                bold: inherited.bold,
                                family: inherited.font_family.clone(),
                                size: None,
                            },
                        )
                        .map_err(|e| anyhow::anyhow!("taffy leaf failed: {e:?}"));
                }
                let mut style = parse_style_attr(attrs.get("style"), inherited, &tag);
                if let Some(ms) = style.transition_ms {
                    self.transition_ms = Some(self.transition_ms.map_or(ms, |m| m.max(ms)));
                }
                if is_transparent_tag(&tag) {
                    style.display_flex = Some(true);
                    style.flex_direction_column = true;
                }

                // <img src="/ui/..">: 画像を葉として配置する。
                if tag == "img" {
                    let src = attrs.get("src").cloned().unwrap_or_default();
                    let natural = assets
                        .get(&src)
                        .map(|pm| (pm.width() as f32, pm.height() as f32));
                    let mut leaf = taffy_style(&style)?;
                    if style.width_px.is_none() && style.width_pct.is_none() {
                        if let Some((nw, _)) = natural {
                            leaf.size.width = Dimension::length(nw);
                        }
                    }
                    if style.height_px.is_none() && style.height_pct.is_none() {
                        if let Some((_, nh)) = natural {
                            leaf.size.height = Dimension::length(nh);
                        }
                    }
                    let id = taffy
                        .new_leaf_with_context(
                            leaf,
                            TextMeasure {
                                text: String::new(),
                                font_size: inherited.font_size,
                                bold: inherited.bold,
                                family: inherited.font_family.clone(),
                                size: Some((
                                    style.width_px.or(natural.map(|n| n.0)).unwrap_or(0.0),
                                    style.height_px.or(natural.map(|n| n.1)).unwrap_or(0.0),
                                )),
                            },
                        )
                        .map_err(|e| anyhow::anyhow!("taffy img leaf failed: {e:?}"))?;
                    paints.insert(
                        id,
                        PaintBox {
                            background: None,
                            border_radius: style.border_radius,
                            text: None,
                            opacity: style.opacity,
                            transform: Transform2D::default(),
                            image: (!src.is_empty() && assets.contains_key(&src)).then_some(src),
                            image_fit: attrs
                                .get("data-fit")
                                .cloned()
                                .unwrap_or_else(|| "contain".to_string()),
                        },
                    );
                    return Ok(id);
                }

                let mut kids = Vec::new();
                for child in &children {
                    if is_blank_handle(child) {
                        continue;
                    }
                    kids.push(self.build_node(taffy, paints, child, &style, depth + 1, assets)?);
                }
                let tstyle = taffy_style(&style)?;
                let id = if kids.is_empty() {
                    taffy
                        .new_leaf_with_context(
                            tstyle,
                            TextMeasure {
                                text: String::new(),
                                font_size: style.font_size,
                                bold: style.bold,
                                family: style.font_family.clone(),
                                size: Some((
                                    style.width_px.unwrap_or(0.0),
                                    style.height_px.unwrap_or(0.0),
                                )),
                            },
                        )
                        .map_err(|e| anyhow::anyhow!("taffy leaf failed: {e:?}"))?
                } else {
                    taffy
                        .new_with_children(tstyle, &kids)
                        .map_err(|e| anyhow::anyhow!("taffy build failed: {e:?}"))?
                };
                paints.insert(
                    id,
                    PaintBox {
                        background: style.background,
                        border_radius: style.border_radius,
                        text: None,
                        opacity: style.opacity,
                        transform: style.transform,
                        image: None,
                        image_fit: String::new(),
                    },
                );
                Ok(id)
            }
        }
    }

    /// 1ノードを描く。opacity/transform があればサブツリーを一時pixmapへ描いて
    /// から合成する (子の transform は個別に適用される)。
    #[allow(clippy::too_many_arguments)]
    fn paint_node(
        &mut self,
        taffy: &mut TaffyTree<TextMeasure>,
        paints: &HashMap<NodeId, PaintBox>,
        assets: &HashMap<String, tiny_skia::Pixmap>,
        node: NodeId,
        pixmap: &mut tiny_skia::Pixmap,
        off_x: f32,
        off_y: f32,
        depth: usize,
    ) -> anyhow::Result<()> {
        if depth > MAX_DOM_DEPTH {
            return Ok(());
        }
        let layout = taffy
            .layout(node)
            .map_err(|e| anyhow::anyhow!("taffy layout missing: {e:?}"))?;
        let x = off_x + layout.location.x;
        let y = off_y + layout.location.y;
        let w = layout.size.width;
        let h = layout.size.height;

        let (opacity, transform) = paints
            .get(&node)
            .map(|p| (p.opacity, p.transform))
            .unwrap_or((1.0, Transform2D::default()));

        let scaled = transform.sx != 1.0 || transform.sy != 1.0 || transform.rotate_deg != 0.0;
        // translateのみ・opacity=1 は一時pixmap不要 (オフセットで厳密に移動)。
        if !scaled && opacity >= 1.0 && (transform.tx != 0.0 || transform.ty != 0.0) {
            return self.paint_body(
                taffy,
                paints,
                assets,
                node,
                pixmap,
                off_x + transform.tx,
                off_y + transform.ty,
                depth,
            );
        }
        if (opacity < 1.0 || scaled) && w > 0.0 && h > 0.0 {
            let tw = (w.ceil() as u32).max(1);
            let th = (h.ceil() as u32).max(1);
            if let Some(mut temp) = tiny_skia::Pixmap::new(tw, th) {
                // ノード左上が temp の (0,0) に来るようオフセットして描く。
                self.paint_body(
                    taffy,
                    paints,
                    assets,
                    node,
                    &mut temp,
                    -layout.location.x,
                    -layout.location.y,
                    depth,
                )?;
                let paint = tiny_skia::PixmapPaint {
                    opacity,
                    blend_mode: tiny_skia::BlendMode::SourceOver,
                    quality: tiny_skia::FilterQuality::Bilinear,
                };
                let ts = if scaled {
                    let (cx, cy) = (w / 2.0, h / 2.0);
                    let mut t = SkTransform::default();
                    t = t.pre_translate(cx, cy);
                    t = t.pre_concat(SkTransform::from_scale(transform.sx, transform.sy));
                    t = t.pre_concat(SkTransform::from_rotate(transform.rotate_deg));
                    t = t.pre_translate(-cx, -cy);
                    t
                } else {
                    SkTransform::default()
                };
                pixmap.draw_pixmap(
                    (x + transform.tx).round() as i32,
                    (y + transform.ty).round() as i32,
                    temp.as_ref(),
                    &paint,
                    ts,
                    None,
                );
                return Ok(());
            }
        }
        self.paint_body(taffy, paints, assets, node, pixmap, off_x, off_y, depth)
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_body(
        &mut self,
        taffy: &mut TaffyTree<TextMeasure>,
        paints: &HashMap<NodeId, PaintBox>,
        assets: &HashMap<String, tiny_skia::Pixmap>,
        node: NodeId,
        pixmap: &mut tiny_skia::Pixmap,
        off_x: f32,
        off_y: f32,
        depth: usize,
    ) -> anyhow::Result<()> {
        if depth > MAX_DOM_DEPTH {
            return Ok(());
        }
        let layout = taffy
            .layout(node)
            .map_err(|e| anyhow::anyhow!("taffy layout missing: {e:?}"))?;
        let x = off_x + layout.location.x;
        let y = off_y + layout.location.y;
        let w = layout.size.width;
        let h = layout.size.height;

        if let Some(paint) = paints.get(&node) {
            if let Some(bg) = paint.background {
                if w > 0.0 && h > 0.0 {
                    fill_rounded_rect(pixmap, x, y, w, h, paint.border_radius, bg);
                }
            }
            if let Some(src) = &paint.image {
                if let Some(img) = assets.get(src) {
                    if w > 0.0 && h > 0.0 {
                        draw_image(pixmap, img, x, y, w, h, &paint.image_fit);
                    }
                }
            }
            if let Some((text, color, size, bold, family)) = &paint.text {
                if w > 0.0 && h > 0.0 {
                    let mut fonts = self.fonts.borrow_mut();
                    draw_text(
                        &mut fonts,
                        &mut self.swash,
                        pixmap,
                        text,
                        *color,
                        *size,
                        *bold,
                        family.as_deref(),
                        x,
                        y,
                        w,
                    );
                }
            }
        }

        let children: Vec<NodeId> = taffy.children(node).unwrap_or_default();
        for child in children {
            self.paint_node(taffy, paints, assets, child, pixmap, x, y, depth + 1)?;
        }
        Ok(())
    }
}

/// DOM木から `<img src>` を集める。
fn collect_imgs(handle: &DomHandle, out: &mut Vec<String>, depth: usize) {
    if depth > MAX_DOM_DEPTH {
        return;
    }
    let (element, children) = {
        let b = handle.0.borrow();
        let element = match &b.node {
            DomNode::Element { tag, attrs } => Some((tag.clone(), attrs.clone())),
            _ => None,
        };
        (element, b.children.clone())
    };
    if let Some((tag, attrs)) = element {
        if tag == "img" {
            if let Some(src) = attrs.get("src") {
                if !src.is_empty() && !out.iter().any(|s| s == src) {
                    out.push(src.clone());
                }
            }
        }
    }
    for child in &children {
        collect_imgs(child, out, depth + 1);
    }
}

/// パストラバーサルを避けて base 配下のファイルを解決する。
fn safe_join(base: &Path, rel: &str) -> Option<std::path::PathBuf> {
    if rel.is_empty() || rel.contains("..") || rel.contains('\0') {
        return None;
    }
    let base = base.canonicalize().ok()?;
    let candidate = base.join(rel).canonicalize().ok()?;
    (candidate.starts_with(&base) && candidate.is_file()).then_some(candidate)
}

/// `src` を解決してPNGを読む。`/ui/` と各探索ルートの `_shared/`、アクティブ
/// テンプレートのディレクトリ、CWD を対象にする。
fn load_image(src: &str) -> Option<Pixmap> {
    if src.is_empty() || src.contains("://") || src.starts_with("data:") {
        return None;
    }
    let rel = src.trim_start_matches('/');
    let rel = rel.strip_prefix("ui/").unwrap_or(rel);
    let mut bases: Vec<std::path::PathBuf> = crate::js::ui_search_roots();
    if let Some(t) = crate::js::active_template() {
        bases.push(t.dir);
    }
    bases.push(std::path::PathBuf::from("."));
    for base in bases {
        if let Some(path) = safe_join(&base, rel) {
            if let Ok(bytes) = std::fs::read(&path) {
                if let Ok(pm) = Pixmap::decode_png(&bytes) {
                    return Some(pm);
                }
            }
        }
    }
    None
}

/// HTML内の画像を先読みして `src -> Pixmap` を作る。
fn load_assets(root: &DomHandle) -> HashMap<String, Pixmap> {
    let mut srcs = Vec::new();
    collect_imgs(root, &mut srcs, 0);
    let mut map = HashMap::new();
    for src in srcs {
        if let Some(pm) = load_image(&src) {
            map.insert(src, pm);
        }
    }
    map
}

/// 画像をボックスへ描画する (contain/fill/cover)。
fn draw_image(pixmap: &mut Pixmap, img: &Pixmap, x: f32, y: f32, w: f32, h: f32, fit: &str) {
    let iw = img.width() as f32;
    let ih = img.height() as f32;
    if iw <= 0.0 || ih <= 0.0 || w <= 0.0 || h <= 0.0 {
        return;
    }
    let (sx, sy) = match fit {
        "fill" => (w / iw, h / ih),
        "cover" => {
            let s = (w / iw).max(h / ih);
            (s, s)
        }
        _ => {
            let s = (w / iw).min(h / ih);
            (s, s)
        }
    };
    let (dw, dh) = (iw * sx, ih * sy);
    let ox = x + (w - dw) / 2.0;
    let oy = y + (h - dh) / 2.0;
    let paint = tiny_skia::PixmapPaint {
        opacity: 1.0,
        blend_mode: tiny_skia::BlendMode::SourceOver,
        quality: tiny_skia::FilterQuality::Bilinear,
    };
    pixmap.draw_pixmap(
        ox.round() as i32,
        oy.round() as i32,
        img.as_ref(),
        &paint,
        SkTransform::from_scale(sx, sy),
        None,
    );
}

fn is_blank_handle(handle: &DomHandle) -> bool {
    let borrowed = handle.0.borrow();
    match &borrowed.node {
        DomNode::Text(t) => t.trim().is_empty(),
        _ => false,
    }
}

fn collapse_ws(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn taffy_style(style: &CssStyle) -> anyhow::Result<taffy::style::Style> {
    use taffy::style_helpers::length;
    let mut out = taffy::style::Style {
        display: match style.display_flex {
            Some(true) => Display::Flex,
            _ => Display::Block,
        },
        ..Default::default()
    };
    out.flex_direction = if style.flex_direction_column {
        FlexDirection::Column
    } else {
        FlexDirection::Row
    };
    out.justify_content = style.justify;
    out.align_items = style.align;
    out.gap = Size {
        width: length(style.gap),
        height: length(style.gap),
    };
    out.padding = Rect {
        left: length(style.padding[3]),
        right: length(style.padding[1]),
        top: length(style.padding[0]),
        bottom: length(style.padding[2]),
    };
    out.margin = Rect {
        left: length::<f32, LengthPercentage>(style.margin[3]).into(),
        right: length::<f32, LengthPercentage>(style.margin[1]).into(),
        top: length::<f32, LengthPercentage>(style.margin[0]).into(),
        bottom: length::<f32, LengthPercentage>(style.margin[2]).into(),
    };
    if let Some(px) = style.width_px {
        out.size.width = Dimension::length(px);
    } else if let Some(pct) = style.width_pct {
        out.size.width = Dimension::percent(pct / 100.0);
    }
    if let Some(px) = style.height_px {
        out.size.height = Dimension::length(px);
    } else if let Some(pct) = style.height_pct {
        out.size.height = Dimension::percent(pct / 100.0);
    }
    out.flex_grow = style.flex_grow;
    Ok(out)
}

fn attrs_for<'a>(bold: bool, family: Option<&'a str>) -> Attrs<'a> {
    let base = if bold {
        Attrs::new().weight(cosmic_text::Weight::BOLD)
    } else {
        Attrs::new()
    };
    match family {
        Some(f) => base.family(Family::Name(f)),
        None => base,
    }
}

fn measure_text(
    fonts: &mut FontSystem,
    text: &str,
    font_size: f32,
    bold: bool,
    family: Option<&str>,
    max_width: Option<f32>,
) -> (f32, f32) {
    if text.is_empty() {
        return (0.0, 0.0);
    }
    let metrics = Metrics::new(font_size, font_size * 1.25);
    let mut buffer = Buffer::new(fonts, metrics);
    buffer.set_size(max_width, None);
    buffer.set_text(text, &attrs_for(bold, family), Shaping::Advanced, None);
    buffer.shape_until_scroll(fonts, false);
    let (mut w, mut h) = (0.0f32, 0.0f32);
    for run in buffer.layout_runs() {
        w = w.max(run.line_w);
        h = h.max(run.line_y + run.line_height);
    }
    (w.ceil(), h.ceil())
}

#[allow(clippy::too_many_arguments)]
fn draw_text(
    fonts: &mut FontSystem,
    swash: &mut SwashCache,
    pixmap: &mut tiny_skia::Pixmap,
    text: &str,
    color: Rgba,
    font_size: f32,
    bold: bool,
    family: Option<&str>,
    x: f32,
    y: f32,
    max_w: f32,
) {
    if text.is_empty() {
        return;
    }
    let metrics = Metrics::new(font_size, font_size * 1.25);
    let mut buffer = Buffer::new(fonts, metrics);
    buffer.set_size(Some(max_w.max(1.0)), None);
    let attrs = attrs_for(bold, family);
    buffer.set_text(text, &attrs, Shaping::Advanced, None);
    let cosmic = CosmicColor::rgba(color.0, color.1, color.2, color.3);
    let ox = x.round() as i32;
    let oy = y.round() as i32;
    buffer.draw(fonts, swash, cosmic, |gx, gy, gw, gh, c| {
        blend_glyph_rect(pixmap, ox + gx, oy + gy, gw, gh, c);
    });
}

/// cosmic-textのグリフ断片をPixmapへsource-over合成する。
/// 矩形を事前にクリップし、不透明時は上書き・半透明時のみblendする。
fn blend_glyph_rect(
    pixmap: &mut tiny_skia::Pixmap,
    x: i32,
    y: i32,
    w: u32,
    h: u32,
    color: CosmicColor,
) {
    let (pw, ph) = (pixmap.width() as i32, pixmap.height() as i32);
    let (sr, sg, sb, sa) = (
        color.r() as u32,
        color.g() as u32,
        color.b() as u32,
        color.a() as u32,
    );
    if sa == 0 {
        return;
    }
    // 画面外クリップを1回で済ませる
    let x0 = x.max(0);
    let y0 = y.max(0);
    let x1 = (x + w as i32).min(pw);
    let y1 = (y + h as i32).min(ph);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let stride = pw as usize;
    let pixels = pixmap.pixels_mut();
    if sa == 255 {
        // 不透明: そのまま上書き (blend演算なし)
        let solid = PremultipliedColorU8::from_rgba(
            sr.min(255) as u8,
            sg.min(255) as u8,
            sb.min(255) as u8,
            255,
        )
        .unwrap_or(PremultipliedColorU8::TRANSPARENT);
        for py in y0..y1 {
            let base = (py as usize) * stride;
            for px in x0..x1 {
                pixels[base + (px as usize)] = solid;
            }
        }
        return;
    }
    for py in y0..y1 {
        let base = (py as usize) * stride;
        for px in x0..x1 {
            let pixel = &mut pixels[base + (px as usize)];
            let (dr, dg, db, da) = (
                pixel.red() as u32,
                pixel.green() as u32,
                pixel.blue() as u32,
                pixel.alpha() as u32,
            );
            // premultiplied同士のsource-over
            let inv = 255 - sa;
            let r = (sr * sa + dr * inv) / 255;
            let g = (sg * sa + dg * inv) / 255;
            let b = (sb * sa + db * inv) / 255;
            let a = sa + da * inv / 255;
            *pixel = PremultipliedColorU8::from_rgba(
                r.min(255) as u8,
                g.min(255) as u8,
                b.min(255) as u8,
                a.min(255) as u8,
            )
            .unwrap_or(PremultipliedColorU8::TRANSPARENT);
        }
    }
}

/// 角丸矩形を塗りつぶす (radius<=0なら通常矩形)。
fn fill_rounded_rect(
    pixmap: &mut tiny_skia::Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    color: Rgba,
) {
    let mut paint = Paint::default();
    paint.set_color_rgba8(color.0, color.1, color.2, color.3);
    paint.anti_alias = true;
    if radius <= 0.0 || w <= 0.0 || h <= 0.0 {
        if let Some(rect) = SkRect::from_xywh(x, y, w, h) {
            pixmap.fill_rect(rect, &paint, SkTransform::identity(), None);
            return;
        }
    }
    let r = radius.min(w / 2.0).min(h / 2.0);
    let mut pb = PathBuilder::new();
    // 左上から時計回りに角丸パスを組む
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.quad_to(x + w, y, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.quad_to(x + w, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.quad_to(x, y + h, x, y + h - r);
    pb.line_to(x, y + r);
    pb.quad_to(x, y, x + r, y);
    pb.close();
    if let Some(path) = pb.finish() {
        pixmap.fill_path(
            &path,
            &paint,
            FillRule::Winding,
            SkTransform::identity(),
            None,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_color, parse_px, parse_transition_ms};

    #[test]
    fn transition_duration_parsed() {
        assert_eq!(parse_transition_ms("opacity 200ms"), Some(200));
        assert_eq!(parse_transition_ms("0.2s"), Some(200));
        assert_eq!(
            parse_transition_ms("transform 1.5s, opacity 300ms"),
            Some(1500)
        );
        assert_eq!(parse_transition_ms("none"), None);
        assert_eq!(parse_transition_ms("0"), None);
    }

    #[test]
    fn render_reports_transition_ms() {
        let mut ui = super::WebUi::new();
        ui.render(
            r#"<div style="transition:200ms;width:8px;height:8px;background:#fff"></div>"#,
            16,
            16,
        )
        .expect("render ok");
        assert_eq!(ui.transition_ms(), Some(200));
    }

    #[test]
    fn named_colors_extended() {
        assert!(parse_color("#ff0000").is_some());
        assert!(parse_color("orange").is_some());
        assert!(parse_color("teal").is_some());
        assert!(parse_color("gray").is_some());
        assert!(parse_color("grey").is_some());
        assert!(parse_color("not-a-color").is_none());
    }

    #[test]
    fn px_parsing() {
        assert_eq!(parse_px("12px"), Some(12.0));
        assert_eq!(parse_px("8"), Some(8.0));
        assert!(parse_px("abc").is_none());
    }

    #[test]
    fn render_produces_visible_pixels() {
        let mut ui = super::WebUi::new();
        let html = r#"<div style="width:200px;height:60px;background:#0d1122"><span style="color:#ffffff;font-size:14px">hi</span></div>"#;
        let pix = ui.render(html, 200, 60).expect("render ok");
        assert_eq!((pix.width(), pix.height()), (200, 60));
        let opaque = pix.pixels().iter().filter(|p| p.alpha() > 0).count();
        assert!(opaque > 100, "expected visible pixels, got {opaque}");
    }

    #[test]
    fn render_bold_ok() {
        let mut ui = super::WebUi::new();
        let html = r#"<div style="width:200px;height:60px"><b>bold</b></div>"#;
        let pix = ui.render(html, 200, 60).expect("render ok");
        let opaque = pix.pixels().iter().filter(|p| p.alpha() > 0).count();
        assert!(opaque > 0, "bold text should draw something");
    }
}
