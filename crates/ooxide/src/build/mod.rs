//! The styled DOM → the document model.
//!
//! The builder walks the DOM once, styling each element with the cascade as it goes, and
//! writes blocks into a *flow* (the body, a table cell, a footer). It does what a browser's
//! block layout does that Word cannot be told: margins collapse into one space before each
//! paragraph, nested boxes become indents, decorated boxes become paragraph borders or
//! single-cell tables, and flex or grid rows become borderless tables.

mod bars;
mod content;
mod fonts;
mod metadata;
mod page;
mod resources;
mod strings;
mod svg;
mod table;
mod targets;
mod toc;

use crate::Options;
use crate::cascade::{Styled, Styler};
use crate::computed::{
    Alignment, Border, BorderStyle, Break, ComputedStyle, Display, FlexDirection, Float,
    LineHeight, ListStyleType, Position, TextAlign, TextTransform, VerticalAlign, WhiteSpace,
};
use crate::css;
use crate::diagnostics::Diagnostics;
use crate::model::*;
use crate::values::{LengthPct, LengthPctAuto, Rgba};
use resources::Resources;
use scraper::{ElementRef, Html, Node};
use std::collections::HashMap;
use std::sync::Arc;
use targets::Targets;

/// 1 CSS px = 0.75 pt = 15 twips.
pub(crate) const TWIPS_PER_PX: f32 = 15.0;
/// Deeper elements are flattened into their ancestor's text.
const MAX_DEPTH: usize = 512;

pub fn build(html: &str, options: &Options, diagnostics: &mut Diagnostics) -> Document {
    let dom = Html::parse_document(html);
    let resources = Resources::new(options);

    let sheets = collect_stylesheets(&dom, options, &resources, diagnostics);
    for sheet in &sheets {
        css::report(sheet, diagnostics);
    }
    let targets = Targets::collect(&dom, &sheets);
    let setup = page::setup(&sheets, diagnostics);
    let viewport = (
        setup.page.content_width() as f32 / TWIPS_PER_PX,
        setup.page.content_height() as f32 / TWIPS_PER_PX,
    );
    let styler = Styler::new(sheets, viewport);

    let mut builder = Builder {
        styler,
        resources,
        diagnostics,
        document: Document {
            page: setup.page,
            word_paragraphs: options.word_paragraphs,
            ..Document::default()
        },
        flows: Vec::new(),
        boxes: Vec::new(),
        running: HashMap::new(),
        targets,
        carried: Vec::new(),
        strings: strings::Strings::default(),
        toc: None,
        running_depth: 0,
        counters: content::Counters::default(),
        quote_depth: 0,
        link_instance: 0,
        images: HashMap::new(),
        fallback: None,
        depth: 0,
        root_style: ComputedStyle::initial(),
    };

    let root = dom.root_element();
    let root_styled = builder.styler.style(root, &Styled::initial(), true);
    builder.root_style = root_styled.style.clone();
    builder.document.hyphenation = root_styled.style.hyphens_auto;
    builder.document.language = root
        .value()
        .attr("lang")
        .or_else(|| root.value().attr("xml:lang"))
        .map(str::to_string);
    builder.document.title = dom
        .select(&scraper::Selector::parse("head > title").expect("valid selector"))
        .next()
        .map(|title| title.text().collect::<String>().trim().to_string())
        .filter(|title| !title.is_empty())
        .or_else(|| options.title.clone());
    builder.document.metadata = metadata::read(&dom, builder.diagnostics);

    let width = builder.document.page.content_width();
    builder.flows.push(Flow::default());
    builder
        .boxes
        .push(BoxContext::root(&root_styled.style, width));
    builder.block_box(root, root_styled);
    builder.document.body = builder.finish_flow();

    page::margin_boxes(&mut builder, &setup.margin_boxes);
    if let Some(first) = &setup.first_boxes {
        page::first_page(&mut builder, first);
    }

    targets::resolve(&mut builder);

    builder.document
}

/// `<style>` elements and `<link rel="stylesheet">` in document order, then the caller's.
fn collect_stylesheets(
    dom: &Html,
    options: &Options,
    resources: &Resources,
    diagnostics: &mut Diagnostics,
) -> Vec<Arc<css::Sheet>> {
    let mut sheets = Vec::new();
    for node in dom.tree.root().descendants() {
        let Some(element) = ElementRef::wrap(node) else {
            continue;
        };
        let value = element.value();
        let media_matches = value.attr("media").is_none_or(|media| {
            let media = media.to_ascii_lowercase();
            media.contains("print") || media.contains("all") || !media.contains("screen")
        });
        if !media_matches {
            continue;
        }
        match value.name() {
            "style" => sheets.push(css::compile(&element.text().collect::<String>())),
            "link"
                if value.attr("rel").is_some_and(|rel| {
                    rel.split_whitespace()
                        .any(|rel| rel.eq_ignore_ascii_case("stylesheet"))
                }) =>
            {
                let Some(href) = value.attr("href") else {
                    continue;
                };
                match resources.read(href) {
                    Some(bytes) => sheets.push(css::compile(&String::from_utf8_lossy(&bytes))),
                    None => diagnostics.warn(
                        "resource.stylesheet",
                        format!("stylesheet {href} was not found: pass it in resources or under base_directory"),
                    ),
                }
            }
            _ => {}
        }
    }
    sheets.extend(options.stylesheets.iter().map(|css| css::compile(css)));
    sheets
}

/// Vertical space between two blocks, collapsing margins like CSS: adjoining positive margins
/// keep the largest, negative ones the most negative, and padding or borders stop collapsing.
#[derive(Debug, Default, Clone, Copy)]
struct Gap {
    fixed: f32,
    positive: f32,
    negative: f32,
}

impl Gap {
    fn margin(&mut self, twips: f32) {
        if twips > 0.0 {
            self.positive = self.positive.max(twips);
        } else {
            self.negative = self.negative.min(twips);
        }
    }

    fn fix(&mut self, twips: f32) {
        self.fixed += self.positive + self.negative + twips;
        self.positive = 0.0;
        self.negative = 0.0;
    }

    fn total(&self) -> f32 {
        self.fixed + self.positive + self.negative
    }

    fn take(&mut self) -> i32 {
        let total = self.total();
        *self = Gap::default();
        total.max(0.0).round() as i32
    }
}

/// Where blocks are written: the body, a table cell, a header or footer.
#[derive(Default)]
struct Flow {
    /// The `::first-letter` style waiting for the block's first letter.
    first_letter: Option<Box<ComputedStyle>>,
    blocks: Vec<Block>,
    paragraph: Option<OpenParagraph>,
    gap: Gap,
    page_break: bool,
    /// The numbering of the list item whose first paragraph is not written yet.
    marker: Option<(u32, u8)>,
    /// Bookmarks that start with the next paragraph.
    bookmarks: Vec<Bookmark>,
}

#[derive(Default)]
struct OpenParagraph {
    content: Vec<Inline>,
    /// The last character written is a collapsible space (or the paragraph is empty).
    after_space: bool,
    /// The link instance the last inline content belongs to.
    link: Option<u32>,
    /// Content besides collapsible spaces.
    visible: bool,
    images: bool,
    /// Set by a flex row laid out as a line: its `justify-content`, and the right tab stop
    /// that pushes its last item to the end.
    align: Option<Justification>,
    right_tabs: Vec<TabStop>,
}

/// A block box the builder is inside of.
#[derive(Clone)]
struct BoxContext {
    style: Arc<ComputedStyle>,
    /// From the flow's left and right edges to this box's content edges.
    indent_left: i32,
    indent_right: i32,
    /// Content width.
    width: i32,
    /// The opaque color behind this box, for blending translucent colors.
    backdrop: Rgba,
    /// Accumulated opacity of this box and its ancestors.
    opacity: f32,
    decoration: Decoration,
    heading: Option<u8>,
    list_depth: u8,
    /// For a list element: its first number, and its numbering once an item was written.
    list: Option<(u32, Option<u32>)>,
    /// Paragraph borders and shading drawn by this box, when it is decorated with one paragraph.
    frame: Option<Frame>,
}

#[derive(Clone, Copy, Default, PartialEq)]
struct Decoration {
    underline: Option<(Underline, Rgba)>,
    strike: bool,
}

#[derive(Clone, Copy, PartialEq)]
struct Frame {
    borders: [Option<BorderLine>; 4],
    shading: Option<Rgba>,
}

impl BoxContext {
    fn root(style: &ComputedStyle, width: i32) -> BoxContext {
        BoxContext {
            style: Arc::new(style.clone()),
            indent_left: 0,
            indent_right: 0,
            width,
            backdrop: Rgba::WHITE,
            opacity: 1.0,
            decoration: Decoration::default(),
            heading: None,
            list_depth: 0,
            list: None,
            frame: None,
        }
    }
}

/// What inline content inherits from its inline ancestors.
#[derive(Clone, Default)]
pub(crate) struct InlineContext {
    decoration: Decoration,
    background: Option<Rgba>,
    link: Option<(u32, LinkTargetRef)>,
    opacity: f32,
    /// How far inline ancestors raise their content, in px (relative positioning and
    /// length vertical alignment), and their super- or subscript.
    raise: f32,
    vertical: VerticalPosition,
}

#[derive(Clone)]
enum LinkTargetRef {
    External(u32),
    Bookmark(Arc<str>),
}

/// An image of the document: its index, and its natural size in px.
/// A loaded picture: its raster image, its vector image if it is SVG, its natural size in px.
type LoadedImage = (u32, Option<u32>, (f32, f32));

pub(crate) struct Builder<'a> {
    styler: Styler,
    resources: Resources,
    diagnostics: &'a mut Diagnostics,
    document: Document,
    flows: Vec<Flow>,
    boxes: Vec<BoxContext>,
    /// Running elements by name, built when met in the document.
    running: HashMap<String, (Vec<Block>, Arc<ComputedStyle>)>,
    /// The elements cross-references and links point to.
    targets: Targets,
    /// Inside a table of contents: the list depth around it.
    toc: Option<u8>,
    /// The named strings of `string-set`, for the margin boxes.
    strings: strings::Strings,
    /// Bookmarks that start in the next flow, such as a table row's.
    carried: Vec<Bookmark>,
    /// Inside a running element, which headers repeat: it holds no bookmark.
    running_depth: usize,
    counters: content::Counters,
    quote_depth: usize,
    link_instance: u32,
    /// Images by source, so that one picture used twice is stored once.
    images: HashMap<String, Option<LoadedImage>>,
    /// The transparent PNG vector pictures fall back to, once added.
    fallback: Option<u32>,
    depth: usize,
    root_style: ComputedStyle,
}

pub(crate) fn twips(px: f32) -> i32 {
    bounded(px * TWIPS_PER_PX).round() as i32
}

/// The largest length Word takes, in twips: 22 inches, its widest page.
const MAX_TWIPS: f32 = 31_680.0;

/// A length in twips within what Word accepts, so that no sum of them overflows either.
pub(crate) fn bounded(twips: f32) -> f32 {
    if twips.is_finite() {
        twips.clamp(-MAX_TWIPS, MAX_TWIPS)
    } else {
        0.0
    }
}

impl<'a> Builder<'a> {
    fn flow(&mut self) -> &mut Flow {
        self.flows.last_mut().expect("a flow is open")
    }

    fn top(&self) -> &BoxContext {
        self.boxes.last().expect("a box is open")
    }

    /// A length of an element in twips: `px` scaled by the element's zoom, `%` of `basis`.
    fn length(&self, length: LengthPct, style: &ComputedStyle, basis: i32) -> f32 {
        bounded(length.px * style.zoom * TWIPS_PER_PX + length.pct / 100.0 * basis as f32)
    }

    fn length_auto(&self, length: LengthPctAuto, style: &ComputedStyle, basis: i32) -> Option<f32> {
        match length {
            LengthPctAuto::Auto => None,
            LengthPctAuto::Length(length) => Some(self.length(length, style, basis)),
        }
    }

    fn border_twips(border: &Border, style: &ComputedStyle) -> f32 {
        if border.is_visible() {
            bounded(border.width * style.zoom * TWIPS_PER_PX)
        } else {
            0.0
        }
    }

    /// Adds a vertical margin of a box to the pending space of the flow.
    pub(crate) fn add_margin(&mut self, margin: LengthPctAuto, style: &ComputedStyle, basis: i32) {
        let twips = self.length_auto(margin, style, basis).unwrap_or(0.0);
        self.margin_before(twips);
    }

    /// A top margin: collapsed with the pending space like CSS, or added to it when
    /// paragraphs are a word processor's, whose spaces before and after never collapse.
    pub(crate) fn margin_before(&mut self, twips: f32) {
        if self.document.word_paragraphs {
            self.flow().gap.fix(twips);
        } else {
            self.flow().gap.margin(twips);
        }
    }

    /// A bottom margin. For a word processor's paragraphs it is the space after the box's
    /// last paragraph, when the box ends with one written since `start`.
    fn margin_after(&mut self, twips: f32, start: usize) {
        if self.document.word_paragraphs {
            let flow = self.flow();
            if flow.blocks.len() > start
                && flow.gap.total() == 0.0
                && let Some(Block::Paragraph(last)) = flow.blocks.last_mut()
            {
                last.props.spacing_after += twips.round() as i32;
                return;
            }
            flow.gap.fix(twips);
        } else {
            self.flow().gap.margin(twips);
        }
    }

    fn finish_flow(&mut self) -> Vec<Block> {
        self.flush();
        let mut flow = self.flows.pop().expect("a flow is open");
        // Trailing space inside a cell is real space: it goes after the last paragraph.
        let trailing = flow.gap.take();
        if trailing > 0
            && let Some(Block::Paragraph(last)) = flow.blocks.last_mut()
        {
            last.props.spacing_after += trailing;
        }
        if !flow.bookmarks.is_empty() {
            let mut paragraph = Paragraph::default();
            targets::wrap(&mut paragraph.content, std::mem::take(&mut flow.bookmarks));
            flow.blocks.push(Block::Paragraph(paragraph));
        }
        flow.blocks
    }

    // ---------------------------------------------------------------- Elements

    /// Children of a block container: inline content gathers into paragraphs, block-level
    /// children are boxes of their own.
    fn children(&mut self, element: ElementRef<'_>, styled: &Styled, inline: &InlineContext) {
        for child in element.children() {
            match child.value() {
                Node::Text(text) => {
                    if !styled.style.visibility_hidden {
                        self.text(text, &styled.style, inline);
                    }
                }
                Node::Element(_) => {
                    let Some(child) = ElementRef::wrap(child) else {
                        continue;
                    };
                    self.element(child, styled, inline);
                }
                _ => {}
            }
        }
    }

    fn element(&mut self, element: ElementRef<'_>, parent: &Styled, inline: &InlineContext) {
        let styled = self.styler.style(element, parent, false);
        self.styled_element(element, styled, inline);
    }

    pub(crate) fn styled_element(
        &mut self,
        element: ElementRef<'_>,
        styled: Styled,
        inline: &InlineContext,
    ) {
        let style = &styled.style;
        if style.display == Display::None {
            return;
        }
        if let Some(name) = style.running.clone() {
            self.running_element(element, styled, &name);
            return;
        }
        if self.depth >= MAX_DEPTH {
            self.diagnostics.warn(
                "html.depth",
                format!("elements nested deeper than {MAX_DEPTH} levels are flattened"),
            );
            self.text(&element.text().collect::<String>(), style, inline);
            return;
        }
        self.depth += 1;
        self.counters.enter(style);

        let name = element.value().name();
        // A block's bookmark surrounds its first paragraph, an inline element's its content.
        let block = !matches!(name, "br" | "wbr")
            && (is_block_level(style)
                || matches!(style.position, Position::Absolute | Position::Fixed));
        let mut inline_bookmark = None;
        if let Some(bookmark) = self.visit(element, &styled, true) {
            if block {
                self.flow().bookmarks.push(bookmark);
            } else {
                inline_bookmark = Some(bookmark.id);
                self.open_bookmark(bookmark, &inline.link);
            }
        }
        let style = &styled.style;

        match name {
            "br" => self.line_break(style),
            "img" => self.image(element, &styled, inline),
            "svg" => self.svg(element, &styled),
            "wbr" => {}
            "input" | "select" | "textarea" | "button"
                if !matches!(style.display, Display::Block) =>
            {
                self.form_control(element, &styled, inline)
            }
            _ => {
                if matches!(style.position, Position::Absolute | Position::Fixed) {
                    self.diagnostics.warn(
                        "layout.position",
                        "position: absolute and fixed boxes are placed in the normal flow",
                    );
                }
                let block_level = is_block_level(style)
                    || matches!(style.position, Position::Absolute | Position::Fixed);
                if block_level {
                    if style.float != Float::None {
                        self.diagnostics.info(
                            "layout.float",
                            "floated boxes other than images are placed in the flow",
                        );
                    }
                    if self.toc.is_none() && toc::is_toc(element) {
                        self.table_of_contents(element, styled);
                    } else {
                        self.block_box(element, styled);
                    }
                } else {
                    self.inline_box(element, &styled, inline);
                }
            }
        }

        if let Some(id) = inline_bookmark {
            self.close_bookmark(id, &inline.link);
        }
        self.counters.leave();
        self.depth -= 1;
    }

    fn inline_box(&mut self, element: ElementRef<'_>, styled: &Styled, parent: &InlineContext) {
        let style = &styled.style;
        let mut inline = parent.clone();
        inline.opacity = parent.opacity * style.opacity;
        inline.raise += style.baseline_shift * style.zoom;
        if style.position == Position::Relative {
            let em_basis = style.font_size;
            let offset = |length: LengthPctAuto| match length {
                LengthPctAuto::Length(length) => Some(length.px + length.pct / 100.0 * em_basis),
                LengthPctAuto::Auto => None,
            };
            if let Some(top) = offset(style.inset_top) {
                inline.raise -= top * style.zoom;
            } else if let Some(bottom) = offset(style.inset_bottom) {
                inline.raise += bottom * style.zoom;
            }
        }
        match style.vertical_align {
            VerticalAlign::Super => inline.vertical = VerticalPosition::Superscript,
            VerticalAlign::Sub => inline.vertical = VerticalPosition::Subscript,
            _ => {}
        }

        let decoration = merge_decoration(inline.decoration, style);
        inline.decoration = decoration;
        if !style.background_color.is_transparent() {
            let behind = parent.background.unwrap_or(self.top().backdrop);
            inline.background = Some(
                style
                    .background_color
                    .with_alpha(inline.opacity)
                    .over(behind),
            );
        }
        if element.value().name() == "a"
            && let Some(href) = element.value().attr("href")
        {
            self.link_instance += 1;
            let target = if let Some(anchor) = href.strip_prefix('#') {
                (!anchor.is_empty()).then(|| LinkTargetRef::Bookmark(self.targets.name(anchor)))
            } else if href.starts_with("javascript:") {
                None
            } else {
                self.document.links.push(href.to_string());
                Some(LinkTargetRef::External(
                    self.document.links.len() as u32 - 1,
                ))
            };
            inline.link = target.map(|target| (self.link_instance, target));
        }
        if matches!(
            style.display,
            Display::InlineBlock | Display::InlineFlex | Display::InlineGrid | Display::InlineTable
        ) && style.has_box_decoration()
            && inline.background.is_none()
        {
            self.diagnostics.info(
                "layout.inline-block",
                "inline-block boxes keep their background, not their borders",
            );
        }

        if bars::is_dot(element, styled) {
            return bars::dot(self, styled, &inline);
        }
        self.inline_spacing(style, &inline, parent, 3);
        self.generated(element, styled.before.as_ref(), &inline);
        self.children(element, styled, &inline);
        self.generated(element, styled.after.as_ref(), &inline);
        self.inline_spacing(style, &inline, parent, 1);
    }

    /// The items of a flex row set on one line (see [`table::is_inline_row`]): blockified items
    /// go back inline, `gap` becomes no-break spaces, `justify-content: space-between` a right
    /// tab stop before the last item, `center` and `end` the paragraph's alignment.
    fn inline_row(&mut self, element: ElementRef<'_>, styled: &Styled, inline: &InlineContext) {
        enum Item<'d> {
            Text(&'d str),
            Element(ElementRef<'d>, Box<Styled>),
        }
        let style = &styled.style;
        let mut items = Vec::new();
        for child in element.children() {
            match child.value() {
                Node::Text(text) if !text.trim().is_empty() => items.push(Item::Text(text)),
                Node::Element(_) => {
                    let Some(child) = ElementRef::wrap(child) else {
                        continue;
                    };
                    let mut child_styled = self.styler.style(child, styled, false);
                    if child_styled.style.display == Display::None {
                        continue;
                    }
                    if is_block_level(&child_styled.style) {
                        child_styled.style.display = Display::InlineBlock;
                    }
                    items.push(Item::Element(child, Box::new(child_styled)));
                }
                _ => {}
            }
        }
        if style.flex_direction == FlexDirection::RowReverse {
            items.reverse();
        }

        let width = self.top().width;
        let gap = self.length(style.column_gap, style, width).max(0.0);
        let space = 0.278 * style.used_font_size() * TWIPS_PER_PX;
        let between = style.justify_content == Alignment::SpaceBetween && items.len() > 1;
        let align = match (style.justify_content, between) {
            (Alignment::Center, _) => Some(Justification::Center),
            (Alignment::End, _) => Some(Justification::Right),
            (_, true) => Some(Justification::Left),
            _ => None,
        };
        let count = items.len();
        for (index, item) in items.into_iter().enumerate() {
            if index > 0 {
                let props = self.run_props(style, inline);
                if between && index == count - 1 {
                    let tab = self.top().indent_left + self.top().width;
                    let paragraph = self.open_paragraph();
                    paragraph.right_tabs.push(TabStop {
                        position: tab,
                        leader: Leader::None,
                    });
                    paragraph.content.push(Inline::Tab(props));
                    paragraph.after_space = true;
                } else if gap > 0.0 && space > 0.0 {
                    let count = ((gap / space).round() as usize).clamp(1, 40);
                    // A wrapping row may break between items, so its gap uses plain spaces.
                    let filler = if style.flex_wrap { " " } else { "\u{a0}" };
                    self.push_run(filler.repeat(count), &props, &inline.link, false);
                    self.open_paragraph().after_space = true;
                }
            }
            match item {
                Item::Text(text) => self.text(text.trim(), style, inline),
                Item::Element(child, child_styled) => {
                    self.styled_element(child, *child_styled, inline)
                }
            }
        }
        if let Some(align) = align {
            self.open_paragraph().align = Some(align);
        }
    }

    /// Horizontal padding (shaded with the box) and margin of an inline box on `side` (3 left,
    /// 1 right): Word runs have neither, so they become no-break spaces of about that width.
    fn inline_spacing(
        &mut self,
        style: &ComputedStyle,
        inline: &InlineContext,
        parent: &InlineContext,
        side: usize,
    ) {
        let basis = self.top().width;
        let space = 0.278 * style.used_font_size() * TWIPS_PER_PX;
        if space <= 0.0 {
            return;
        }
        let padding = self.length(style.padding[side], style, basis)
            + Self::border_twips(&style.border[side], style);
        let margin = self
            .length_auto(style.margin[side], style, basis)
            .unwrap_or(0.0)
            .max(0.0);
        let link = inline.link.clone();
        let push = |builder: &mut Self, width: f32, context: &InlineContext| {
            let count = (width / space).round() as usize;
            if count > 0 {
                let props = builder.run_props(style, context);
                builder.push_run("\u{a0}".repeat(count.min(40)), &props, &link, false);
            }
        };
        if side == 3 {
            push(self, margin, parent);
            push(self, padding, inline);
        } else {
            push(self, padding, inline);
            push(self, margin, parent);
        }
    }

    /// `::before` and `::after`.
    fn generated(
        &mut self,
        element: ElementRef<'_>,
        style: Option<&ComputedStyle>,
        inline: &InlineContext,
    ) {
        let Some(style) = style else { return };
        if style.display == Display::None {
            return;
        }
        let Some(content) = style.content.clone() else {
            return;
        };
        // `::before { counter-increment: … }` counts like an element would.
        self.counters.enter(style);
        let pieces = content::generated(
            &content,
            &mut content::Scope {
                element,
                counters: &self.counters,
                quote_depth: &mut self.quote_depth,
                language: self.document.language.as_deref(),
                diagnostics: self.diagnostics,
            },
        );
        self.counters.leave();
        if pieces.is_empty() {
            return;
        }
        let mut inline = inline.clone();
        if !style.background_color.is_transparent() {
            inline.background = Some(
                style
                    .background_color
                    .over(inline.background.unwrap_or(self.top().backdrop)),
            );
        }
        inline.decoration = merge_decoration(inline.decoration, style);
        if is_block_level(style) {
            self.flush();
            self.pieces(pieces, style, &inline);
            self.flush();
        } else {
            self.pieces(pieces, style, &inline);
        }
    }

    /// Writes generated content in the open paragraph.
    fn pieces(
        &mut self,
        pieces: Vec<content::Piece>,
        style: &ComputedStyle,
        inline: &InlineContext,
    ) {
        for piece in pieces {
            match piece {
                content::Piece::Text(text) => self.text(&text, style, inline),
                content::Piece::Leader(leader) => {
                    let props = self.run_props(style, inline);
                    let position = self.top().indent_left + self.top().width;
                    self.open_paragraph()
                        .right_tabs
                        .push(TabStop { position, leader });
                    self.push_inline(Inline::Tab(props), &inline.link);
                }
                content::Piece::Reference(reference) => {
                    let props = self.run_props(style, inline);
                    self.push_inline(
                        Inline::Reference {
                            reference: Box::new(reference),
                            props,
                        },
                        &inline.link,
                    );
                }
            }
        }
    }

    // ---------------------------------------------------------------- Blocks

    fn block_box(&mut self, element: ElementRef<'_>, styled: Styled) {
        let style = &styled.style;
        match style.display {
            Display::Table | Display::InlineTable => return table::table(self, element, styled),
            Display::Flex | Display::InlineFlex | Display::Grid | Display::InlineGrid
                if table::is_layout_row(self, element, &styled) =>
            {
                return table::layout(self, element, styled);
            }
            _ => {}
        }
        if element.value().name() == "hr" {
            return self.rule(style);
        }
        if bars::is_bar(element, &styled) {
            return bars::bar(self, &styled, None);
        }
        if let Some(fill) = bars::progress(self, element, &styled) {
            return bars::bar(self, &styled, Some(fill));
        }

        let decorated =
            style.has_box_decoration() && !matches!(element.value().name(), "html" | "body");
        if decorated && !self.fits_paragraph_frame(element, style) {
            return table::framed(self, element, styled);
        }

        self.flush();
        let basis = self.top().width;
        let margin_top = self
            .length_auto(style.margin[0], style, basis)
            .unwrap_or(0.0);
        let margin_bottom = self
            .length_auto(style.margin[2], style, basis)
            .unwrap_or(0.0);
        let border_top = Self::border_twips(&style.border[0], style);
        let border_bottom = Self::border_twips(&style.border[2], style);
        let padding_top = self.length(style.padding[0], style, basis);
        let padding_bottom = self.length(style.padding[2], style, basis);

        self.break_before(style);
        self.margin_before(margin_top);
        if border_top + padding_top > 0.0 && !decorated {
            self.flow().gap.fix(border_top + padding_top);
        }

        let mut context = self.child_box(element, style, decorated);
        if matches!(element.value().name(), "ul" | "ol" | "menu" | "dir") {
            context.list_depth = context.list_depth.saturating_add(1);
            let start = element
                .value()
                .attr("start")
                .and_then(|start| start.trim().parse().ok())
                .unwrap_or(1);
            context.list = Some((start, None));
        }
        let start = self.flow().blocks.len();
        self.boxes.push(context);

        if style.display == Display::ListItem {
            self.list_item(style, styled.marker.as_ref());
        }

        let inline = InlineContext {
            decoration: self.top().decoration,
            opacity: 1.0,
            ..InlineContext::default()
        };
        if let Some(first_letter) = &styled.first_letter {
            self.flow().first_letter = Some(Box::new(first_letter.clone()));
        }
        if matches!(element.value().name(), "input" | "select" | "textarea") {
            self.form_control(element, &styled, &inline);
        }
        self.generated(element, styled.before.as_ref(), &inline);
        self.start_bookmark_here(element);
        if matches!(element.value().name(), "input" | "select" | "textarea") {
            // Written above as the control's value.
        } else if table::is_inline_row(self, element, &styled) {
            self.inline_row(element, &styled, &inline);
        } else {
            self.children(element, &styled, &inline);
        }
        self.generated(element, styled.after.as_ref(), &inline);
        self.flush();
        self.flow().first_letter = None;
        // A browser gives an empty paragraph no height; in a word processor it is a blank line.
        if self.document.word_paragraphs
            && matches!(
                element.value().name(),
                "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
            )
            && self.flow().blocks.len() == start
        {
            let mut props = self.paragraph_props(false);
            props.mark = self.run_props(style, &inline);
            self.flow().blocks.push(Block::Paragraph(Paragraph {
                props,
                content: Vec::new(),
            }));
        }

        self.boxes.pop();
        // A list item without content still shows its marker.
        if style.display == Display::ListItem
            && let Some(marker) = self.flow().marker.take()
        {
            let mut paragraph = Paragraph::default();
            paragraph.props.numbering = Some(marker);
            self.flow().blocks.push(Block::Paragraph(paragraph));
        }

        if border_bottom + padding_bottom > 0.0 && !decorated {
            self.flow().gap.fix(border_bottom + padding_bottom);
        }
        self.margin_after(margin_bottom, start);
        self.break_after(style, start);
    }

    /// Horizontal border plus padding of a box on `side` (1 right, 3 left), in twips.
    fn edge(&self, style: &ComputedStyle, side: usize, basis: i32) -> f32 {
        Self::border_twips(&style.border[side], style)
            + self.length(style.padding[side], style, basis)
    }

    /// Used left and right margins of a block box in a container `basis` twips wide, with
    /// `auto` margins centering a box of definite width.
    fn box_margins(&self, style: &ComputedStyle, basis: i32) -> (f32, f32) {
        let mut margin_left = self.length_auto(style.margin[3], style, basis);
        let mut margin_right = self.length_auto(style.margin[1], style, basis);
        let inner = self.edge(style, 3, basis) + self.edge(style, 1, basis);
        let content = |width: f32| {
            if style.border_box {
                (width - inner).max(0.0)
            } else {
                width
            }
        };

        let mut width = self.length_auto(style.width, style, basis).map(content);
        if let Some(max) = self.length_auto(style.max_width, style, basis).map(content) {
            let available =
                basis as f32 - margin_left.unwrap_or(0.0) - margin_right.unwrap_or(0.0) - inner;
            width = Some(width.unwrap_or(available).min(max));
        }
        if let Some(width) = width {
            let free = basis as f32 - width - inner;
            match (margin_left, margin_right) {
                (None, None) => {
                    margin_left = Some((free / 2.0).max(0.0));
                    margin_right = Some((free / 2.0).max(0.0));
                }
                (None, Some(right)) => margin_left = Some((free - right).max(0.0)),
                (Some(left), _) => margin_right = Some((free - left).max(0.0)),
            }
        }
        (margin_left.unwrap_or(0.0), margin_right.unwrap_or(0.0))
    }

    /// The box context of a block child: its content edges and what it paints.
    fn child_box(
        &mut self,
        element: ElementRef<'_>,
        style: &ComputedStyle,
        decorated: bool,
    ) -> BoxContext {
        let parent = self.top().clone();
        let basis = parent.width;
        let horizontal = |builder: &Self, side: usize| -> f32 { builder.edge(style, side, basis) };
        let (margin_left, margin_right) = self.box_margins(style, basis);

        let left = (margin_left + horizontal(self, 3)).round() as i32;
        let right = (margin_right + horizontal(self, 1)).round() as i32;
        let opacity = parent.opacity * style.opacity;
        let backdrop = if style.background_color.is_transparent() {
            parent.backdrop
        } else {
            style
                .background_color
                .with_alpha(opacity)
                .over(parent.backdrop)
        };

        let frame = decorated.then(|| self.paragraph_frame(style, basis, opacity, parent.backdrop));
        let heading = heading_level(element.value().name());

        BoxContext {
            style: Arc::new(style.clone()),
            indent_left: parent.indent_left + left,
            indent_right: parent.indent_right + right,
            width: (parent.width - left - right).max(TWIPS_PER_PX as i32 * 10),
            backdrop,
            opacity,
            decoration: merge_decoration(parent.decoration, style),
            heading,
            list_depth: parent.list_depth,
            list: None,
            frame: frame.or(parent.frame),
        }
    }

    fn break_before(&mut self, style: &ComputedStyle) {
        if style.break_before == Break::Page {
            self.flush();
            self.flow().page_break = true;
        }
    }

    /// `break-after` and `break-inside` of a box whose blocks start at `start` in the flow.
    fn break_after(&mut self, style: &ComputedStyle, start: usize) {
        let flow = self.flow();
        if style.break_inside_avoid {
            let count = flow.blocks.len();
            for (offset, block) in flow.blocks[start..].iter_mut().enumerate() {
                match block {
                    Block::Paragraph(paragraph) => {
                        paragraph.props.keep_lines = true;
                        if start + offset + 1 < count {
                            paragraph.props.keep_next = true;
                        }
                    }
                    Block::Table(table) => {
                        table.props.keep_together = true;
                        table.rows.iter_mut().for_each(|row| row.cant_split = true);
                    }
                }
            }
        }
        match style.break_after {
            Break::Page => flow.page_break = true,
            Break::Avoid => {
                if let Some(Block::Paragraph(last)) = flow.blocks.last_mut() {
                    last.props.keep_next = true;
                }
            }
            Break::Auto => {}
        }
    }

    /// `<hr>`: an empty paragraph with a bottom border.
    fn rule(&mut self, style: &ComputedStyle) {
        self.flush();
        let basis = self.top().width;
        self.break_before(style);
        self.add_margin(style.margin[0], style, basis);
        let backdrop = self.top().backdrop;
        let border = style
            .border
            .iter()
            .find(|border| border.is_visible())
            .copied();
        let color = border.map(|border| border.color).unwrap_or(Rgba {
            r: 128,
            g: 128,
            b: 128,
            a: 1.0,
        });
        let thickness = style.border[0].width + style.border[2].width;
        let thickness = if thickness > 0.0 { thickness } else { 1.0 };
        let mut paragraph = Paragraph::default();
        paragraph.props.borders[2] = Some(BorderLine {
            kind: BorderKind::Single,
            size: eighths(thickness * style.zoom),
            color: color.over(backdrop),
            space: 0,
        });
        paragraph.props.indent_left = self.top().indent_left;
        paragraph.props.indent_right = self.top().indent_right;
        paragraph.props.line = Some(LineSpacing::Exact(20));
        paragraph.props.mark.size = 2;
        paragraph.props.spacing_before = self.flow().gap.take();
        paragraph.props.page_break_before = std::mem::take(&mut self.flow().page_break);
        self.flow().blocks.push(Block::Paragraph(paragraph));
        self.add_margin(style.margin[2], style, basis);
    }

    /// Whether a decorated box can be drawn with paragraph borders and shading: it holds one
    /// paragraph of inline content, and its padding fits Word's 31 pt border spacing.
    fn fits_paragraph_frame(&self, element: ElementRef<'_>, style: &ComputedStyle) -> bool {
        let basis = self.top().width;
        let small_padding =
            (0..4).all(|side| self.length(style.padding[side], style, basis) <= 31.0 * 20.0);
        let nested_frame = self.top().frame.is_some();
        small_padding && !nested_frame && only_inline_content(element)
    }

    fn paragraph_frame(
        &self,
        style: &ComputedStyle,
        basis: i32,
        opacity: f32,
        backdrop: Rgba,
    ) -> Frame {
        let shading = (!style.background_color.is_transparent())
            .then(|| style.background_color.with_alpha(opacity).over(backdrop));
        let behind = shading.unwrap_or(backdrop);
        let mut borders = [None; 4];
        for (side, border) in borders.iter_mut().enumerate() {
            let padding = self.length(style.padding[side], style, basis);
            if let Some(mut line) = border_line(&style.border[side], style, opacity, behind) {
                line.space = (padding / 20.0).round().clamp(0.0, 31.0) as u32;
                *border = Some(line);
            } else if shading.is_some() && padding > 0.0 {
                // An invisible border in the background color carries the padding.
                *border = Some(BorderLine {
                    kind: BorderKind::Single,
                    size: 2,
                    color: behind,
                    space: (padding / 20.0).round().clamp(0.0, 31.0) as u32,
                });
            }
        }
        Frame { borders, shading }
    }

    fn running_element(&mut self, element: ElementRef<'_>, styled: Styled, name: &str) {
        let width = self.document.page.content_width();
        let saved = std::mem::take(&mut self.boxes);
        self.flows.push(Flow::default());
        self.boxes.push(BoxContext::root(&styled.style, width));
        let style = Arc::new(styled.style.clone());
        let mut inner = styled;
        inner.style.margin = [LengthPctAuto::Length(LengthPct::ZERO); 4];
        self.running_depth += 1;
        self.block_box(element, inner);
        self.running_depth -= 1;
        let blocks = self.finish_flow();
        self.boxes = saved;
        self.running
            .entry(name.to_string())
            .or_insert((blocks, style));
    }

    // ---------------------------------------------------------------- Lists

    /// A list item: its first paragraph gets the marker, as Word numbering.
    fn list_item(&mut self, style: &ComputedStyle, marker: Option<&ComputedStyle>) {
        let kind = &style.list_style_type;
        if *kind == ListStyleType::None {
            return;
        }
        let context = self.top();
        let depth = context.list_depth.saturating_sub(1).min(8);
        let marker_style = marker.unwrap_or(style);
        let marker_props = RunProps {
            font: Some(fonts::resolve(&marker_style.font_family)),
            size: half_points(marker_style.used_font_size()),
            bold: marker_style.is_bold(),
            color: Some(
                marker_style
                    .color
                    .with_alpha(context.opacity)
                    .over(context.backdrop),
            ),
            ..RunProps::default()
        };
        let (format, text) = list_format(kind, depth);
        let indent = context.indent_left;
        let hanging = if style.list_style_inside {
            0
        } else {
            indent.clamp(0, 360)
        };
        let level = ListLevel {
            format,
            text,
            indent_left: indent,
            hanging,
            props: marker_props,
        };

        // The list element the item belongs to; items of one list share its numbering.
        let owner = (0..self.boxes.len().saturating_sub(1))
            .rev()
            .find(|&index| self.boxes[index].list.is_some());
        let (start, existing) = owner
            .and_then(|index| self.boxes[index].list)
            .unwrap_or((1, None));
        let id = match existing {
            Some(id) if self.document.lists[id as usize].levels[depth as usize] == level => id,
            _ => {
                let mut levels: Vec<ListLevel> = (0..9u8)
                    .map(|other| {
                        let (format, text) = list_format(kind, other);
                        let indent_left = 360 * (other as i32 + 1);
                        ListLevel {
                            format,
                            text,
                            indent_left,
                            hanging: 360,
                            props: level.props.clone(),
                        }
                    })
                    .collect();
                levels[depth as usize] = level;
                self.document.lists.push(List { levels, start });
                let id = self.document.lists.len() as u32 - 1;
                if let Some(index) = owner {
                    self.boxes[index].list = Some((start, Some(id)));
                }
                id
            }
        };
        self.flow().marker = Some((id, depth));
    }

    // ---------------------------------------------------------------- Inline content

    fn open_paragraph(&mut self) -> &mut OpenParagraph {
        let flow = self.flow();
        flow.paragraph.get_or_insert_with(|| OpenParagraph {
            after_space: true,
            ..OpenParagraph::default()
        })
    }

    fn line_break(&mut self, style: &ComputedStyle) {
        let props = self.run_props(
            style,
            &InlineContext {
                opacity: 1.0,
                ..InlineContext::default()
            },
        );
        let paragraph = self.open_paragraph();
        paragraph.content.push(Inline::Break(props));
        paragraph.after_space = true;
        paragraph.visible = true;
    }

    pub(crate) fn text(&mut self, text: &str, style: &ComputedStyle, inline: &InlineContext) {
        if text.is_empty() {
            return;
        }
        if self
            .flows
            .last()
            .is_some_and(|flow| flow.first_letter.is_some())
            && let Some((index, letter)) = text.char_indices().find(|(_, c)| c.is_alphanumeric())
        {
            let first = self.flow().first_letter.take().expect("checked above");
            let end = index + letter.len_utf8();
            // Opening punctuation belongs to the first letter, as in CSS.
            self.text(&text[..end], &first, inline);
            self.text(&text[end..], style, inline);
            return;
        }
        let white_space = style.white_space;
        let props = self.run_props(style, inline);
        let link = inline.link.clone();

        let mut pieces: Vec<Piece> = Vec::new();
        if white_space.preserves_spaces() {
            for (index, line) in text.split('\n').enumerate() {
                if index > 0 {
                    pieces.push(Piece::Break);
                }
                for (part, chunk) in line.split('\t').enumerate() {
                    if part > 0 {
                        pieces.push(Piece::Tab);
                    }
                    if !chunk.is_empty() {
                        pieces.push(Piece::Text(chunk.replace('\r', "")));
                    }
                }
            }
        } else {
            let lines: Vec<&str> = if white_space.preserves_newlines() {
                text.split('\n').collect()
            } else {
                vec![text]
            };
            for (index, line) in lines.into_iter().enumerate() {
                if index > 0 {
                    pieces.push(Piece::Break);
                }
                pieces.push(Piece::Collapsible(line));
            }
        }

        let nowrap = white_space == WhiteSpace::NoWrap;
        for piece in pieces {
            match piece {
                Piece::Break => {
                    let paragraph = self.open_paragraph();
                    paragraph.content.push(Inline::Break(props.clone()));
                    paragraph.after_space = true;
                    paragraph.visible = true;
                }
                Piece::Tab => {
                    let paragraph = self.open_paragraph();
                    paragraph.content.push(Inline::Tab(props.clone()));
                    paragraph.visible = true;
                    paragraph.after_space = false;
                }
                Piece::Text(text) => {
                    let text = transform(&text, style.text_transform, false);
                    self.push_run(text, &props, &link, false);
                }
                Piece::Collapsible(text) => {
                    let after_space = self
                        .flows
                        .last()
                        .and_then(|flow| flow.paragraph.as_ref())
                        .is_none_or(|paragraph| paragraph.after_space);
                    let mut collapsed = String::with_capacity(text.len());
                    let mut space = after_space;
                    for character in text.chars() {
                        if matches!(character, ' ' | '\t' | '\n' | '\r' | '\u{c}') {
                            if !space {
                                collapsed.push(if nowrap { '\u{a0}' } else { ' ' });
                                space = true;
                            }
                        } else {
                            collapsed.push(character);
                            space = false;
                        }
                    }
                    if collapsed.is_empty() {
                        continue;
                    }
                    let previous_letter = !after_space;
                    let text = transform(&collapsed, style.text_transform, previous_letter);
                    let ends_with_space = space;
                    self.push_run(text, &props, &link, ends_with_space);
                }
            }
        }
    }

    fn push_run(
        &mut self,
        text: String,
        props: &RunProps,
        link: &Option<(u32, LinkTargetRef)>,
        ends_with_space: bool,
    ) {
        let visible = text.chars().any(|character| character != ' ');
        let mut props = props.clone();
        props.east_asia = fonts::east_asian_script(&text);
        let props = &props;
        let paragraph = self.open_paragraph();
        paragraph.after_space = ends_with_space;
        paragraph.visible |= visible;

        let content = link_content(paragraph, link);
        if let Some(Inline::Run(last)) = content.last_mut()
            && last.props == *props
        {
            last.text.push_str(&text);
            return;
        }
        content.push(Inline::Run(Run {
            text,
            props: props.clone(),
        }));
    }

    pub(crate) fn run_props(&self, style: &ComputedStyle, inline: &InlineContext) -> RunProps {
        let context = self.boxes.last();
        let backdrop = context
            .map(|context| context.backdrop)
            .unwrap_or(Rgba::WHITE);
        let opacity =
            inline.opacity.max(0.0) * context.map(|context| context.opacity).unwrap_or(1.0);
        let behind = inline.background.unwrap_or(backdrop);
        let decoration = merge_decoration(inline.decoration, style);
        let color = if style.visibility_hidden {
            behind
        } else {
            style.color.with_alpha(opacity).over(behind)
        };

        let vertical = match style.vertical_align {
            VerticalAlign::Super => VerticalPosition::Superscript,
            VerticalAlign::Sub => VerticalPosition::Subscript,
            _ => inline.vertical,
        };
        let mut size = style.used_font_size();
        if vertical != VerticalPosition::Baseline {
            // Word shrinks super- and subscripts itself: size them like their parent text.
            size *= 1.2;
        }

        RunProps {
            east_asia: None,
            font: Some(fonts::resolve(&style.font_family)),
            size: half_points(size),
            bold: style.is_bold(),
            italic: style.italic,
            underline: decoration
                .underline
                .map(|(kind, _)| kind)
                .unwrap_or_default(),
            underline_color: decoration
                .underline
                .map(|(_, color)| color)
                .filter(|color| *color != style.color),
            strike: decoration.strike,
            caps: style.text_transform == TextTransform::Uppercase,
            small_caps: style.small_caps,
            color: Some(color),
            shading: inline.background,
            vertical,
            position: (inline.raise * 1.5).round() as i32,
            spacing: twips(style.letter_spacing * style.zoom),
            rtl: style.rtl,
        }
    }

    /// Appends visible inline content that is not text.
    fn push_inline(&mut self, inline: Inline, link: &Option<(u32, LinkTargetRef)>) {
        let paragraph = self.open_paragraph();
        paragraph.visible = true;
        paragraph.after_space = false;
        link_content(paragraph, link).push(inline);
    }

    /// Writes the open paragraph, if it has content.
    fn flush(&mut self) {
        let Some(flow) = self.flows.last_mut() else {
            return;
        };
        let Some(mut open) = flow.paragraph.take() else {
            return;
        };

        trim_trailing_space(&mut open.content);
        // A line break ending a paragraph adds no line in CSS, unless it is all there is.
        if let Some(last) = open.content.iter().rposition(|inline| !is_bookmark(inline))
            && matches!(open.content[last], Inline::Break(_))
        {
            open.content.remove(last);
            if open.content.iter().all(is_bookmark) {
                // The break was all there was.
                let others = open.content.len();
                open.visible |= others == 0;
            }
        }
        if !open.visible && !open.images {
            // The bookmarks of content that shows nothing move to the next paragraph.
            targets::starts(&open.content, &mut flow.bookmarks);
            return;
        }
        let mut props = self.paragraph_props(open.images);
        if let Some(align) = open.align {
            props.align = align;
        }
        props.right_tabs = open.right_tabs;
        props.right_tabs.sort_by_key(|tab| tab.position);
        props.right_tabs.dedup_by_key(|tab| tab.position);
        let mut content = open.content;
        let flow = self.flow();
        targets::wrap(&mut content, std::mem::take(&mut flow.bookmarks));
        flow.blocks
            .push(Block::Paragraph(Paragraph { props, content }));
    }

    /// Paragraph properties from the innermost box, the flow's pending space and breaks.
    fn paragraph_props(&mut self, has_images: bool) -> ParagraphProps {
        let context = self.top().clone();
        let style = &context.style;
        let mut props = ParagraphProps {
            indent_left: context.indent_left,
            indent_right: context.indent_right,
            indent_first: self.length(style.text_indent, style, context.width).round() as i32,
            align: match (style.text_align, style.rtl) {
                (TextAlign::Center, _) => Justification::Center,
                (TextAlign::Justify, _) => Justification::Both,
                (TextAlign::Right, _) | (TextAlign::End, false) | (TextAlign::Start, true) => {
                    Justification::Right
                }
                _ => Justification::Left,
            },
            line: line_spacing(style, has_images, self.document.word_paragraphs),
            rtl: style.rtl,
            mark: self.run_props(
                style,
                &InlineContext {
                    opacity: 1.0,
                    ..InlineContext::default()
                },
            ),
            ..ParagraphProps::default()
        };
        self.line_control(style, &mut props);
        // The depth of an entry; kept only by the paragraphs that become entries.
        props.toc_level = self
            .toc
            .map(|base| context.list_depth.saturating_sub(base).clamp(1, 9));
        if let Some(level) = context.heading {
            props.style = Some(Arc::from(format!("Heading{level}")));
            props.outline_level = Some(level - 1);
            props.keep_next = true;
        }
        if let Some(frame) = context.frame {
            props.borders = frame.borders;
            props.shading = frame.shading;
        }

        let flow = self.flow();
        props.spacing_before = flow.gap.take();
        props.page_break_before = std::mem::take(&mut flow.page_break);
        if let Some(marker) = flow.marker.take() {
            props.numbering = Some(marker);
            props.indent_first = 0;
        }
        props
    }

    /// `orphans`, `widows` and `hyphens` of a paragraph styled `style`. Word only knows widow
    /// control on or off, and hyphenation as a document setting paragraphs opt out of.
    pub(crate) fn line_control(&mut self, style: &ComputedStyle, props: &mut ParagraphProps) {
        props.allow_widows = style.orphans == 1 || style.widows == 1;
        if style.orphans > 2 || style.widows > 2 {
            self.diagnostics.info(
                "text.widows",
                "orphans and widows above 2 are approximated by Word's widow control of 2 lines",
            );
        }
        props.hyphenate = style.hyphens_auto;
        self.document.hyphenation |= style.hyphens_auto;
    }

    /// Ends the paragraph in progress and writes a table into the flow. Word needs something
    /// between a table and what precedes it to honor space and page breaks, and two tables in
    /// a row would merge into one: a spacer paragraph carries the space.
    pub(crate) fn push_table(&mut self, table: Table) {
        self.flush();
        let flow = self.flow();
        let gap = flow.gap.take();
        let page_break = std::mem::take(&mut flow.page_break);
        let after_table = matches!(flow.blocks.last(), Some(Block::Table(_)));
        if gap >= 20 || page_break || after_table {
            let mut spacer = Paragraph::default();
            spacer.props.line = Some(LineSpacing::Exact(gap.max(20)));
            spacer.props.mark.size = 2;
            spacer.props.page_break_before = page_break;
            self.flow().blocks.push(Block::Paragraph(spacer));
        }
        let mut table = table;
        let bookmarks = std::mem::take(&mut self.flow().bookmarks);
        if !bookmarks.is_empty() {
            match targets::first_paragraph(&mut table) {
                Some(first) => targets::wrap(&mut first.content, bookmarks),
                None => self.flow().bookmarks = bookmarks,
            }
        }
        self.flow().blocks.push(Block::Table(table));
    }

    /// Builds the content of `element` into a new flow of `width` twips, as a table cell.
    /// With `layout`, the element is a flex or grid row whose items become the columns of a
    /// layout table inside the cell.
    pub(crate) fn cell_flow(
        &mut self,
        element: ElementRef<'_>,
        styled: &Styled,
        width: i32,
        backdrop: Rgba,
        layout: bool,
    ) -> Vec<Block> {
        self.flow_in(styled, width, backdrop, |builder, inline| {
            if let Some(bookmark) = builder.visit(element, styled, false) {
                builder.flow().bookmarks.push(bookmark);
            }
            if layout {
                let table = table::layout_table(builder, element, styled, width);
                builder.push_table(table);
            } else {
                builder.generated(element, styled.before.as_ref(), inline);
                builder.children(element, styled, inline);
                builder.generated(element, styled.after.as_ref(), inline);
            }
        })
    }

    /// The blocks `content` writes in a separate flow, `width` twips wide, styled like `styled`.
    pub(crate) fn flow_in(
        &mut self,
        styled: &Styled,
        width: i32,
        backdrop: Rgba,
        content: impl FnOnce(&mut Self, &InlineContext),
    ) -> Vec<Block> {
        let parent = self.top().clone();
        let style = &styled.style;
        self.flows.push(Flow {
            bookmarks: std::mem::take(&mut self.carried),
            ..Flow::default()
        });
        self.boxes.push(BoxContext {
            style: Arc::new(style.clone()),
            indent_left: 0,
            indent_right: 0,
            width,
            backdrop,
            opacity: parent.opacity * style.opacity,
            decoration: merge_decoration(parent.decoration, style),
            heading: None,
            list_depth: 0,
            list: None,
            frame: None,
        });
        self.depth += 1;
        let inline = InlineContext {
            decoration: self.top().decoration,
            opacity: 1.0,
            ..InlineContext::default()
        };
        content(self, &inline);
        self.depth -= 1;
        let blocks = self.finish_flow();
        self.boxes.pop();
        blocks
    }

    // ---------------------------------------------------------------- Replaced elements

    fn image(&mut self, element: ElementRef<'_>, styled: &Styled, inline: &InlineContext) {
        let style = &styled.style;
        let Some(source) = element.value().attr("src") else {
            return;
        };
        let alt = element.value().attr("alt").unwrap_or_default().to_string();
        let Some((index, vector, (natural_width, natural_height))) = self.load_image(source) else {
            if !alt.is_empty() {
                self.text(&alt, style, inline);
            }
            return;
        };
        let basis = self.top().width;
        let size = self.replaced_size(style, basis, natural_width, natural_height);
        self.place_image(style, index, vector, size, alt);
    }

    /// Places a picture of `size` twips, inline or as a block of its own.
    fn place_image(
        &mut self,
        style: &ComputedStyle,
        image: u32,
        vector: Option<u32>,
        (width, height): (f32, f32),
        description: String,
    ) {
        let float = match style.float {
            Float::Left => Some(FloatSide::Left),
            Float::Right => Some(FloatSide::Right),
            Float::None => None,
        };
        let drawing = Drawing {
            image,
            vector,
            width: (width / TWIPS_PER_PX * 9525.0).round() as i64,
            height: (height / TWIPS_PER_PX * 9525.0).round() as i64,
            description,
            float,
        };
        if is_block_level(style) && float.is_none() {
            self.flush();
            let basis = self.top().width;
            self.add_margin(style.margin[0], style, basis);
            let paragraph = self.open_paragraph();
            paragraph.content.push(Inline::Image(drawing));
            paragraph.images = true;
            self.flush();
            self.add_margin(style.margin[2], style, basis);
        } else {
            let paragraph = self.open_paragraph();
            paragraph.content.push(Inline::Image(drawing));
            paragraph.images = true;
            paragraph.after_space = false;
        }
    }

    /// The used size of a replaced element in twips, from CSS sizes, aspect ratio and limits.
    fn replaced_size(
        &self,
        style: &ComputedStyle,
        basis: i32,
        natural_width: f32,
        natural_height: f32,
    ) -> (f32, f32) {
        let natural_width = natural_width * TWIPS_PER_PX * style.zoom;
        let natural_height = natural_height * TWIPS_PER_PX * style.zoom;
        let ratio = if natural_width > 0.0 {
            natural_height / natural_width
        } else {
            1.0
        };
        let css_width = self.length_auto(style.width, style, basis);
        let css_height = match style.height {
            LengthPctAuto::Length(length) if length.pct == 0.0 => {
                Some(self.length(length, style, basis))
            }
            _ => None,
        };
        let (mut width, mut height) = match (css_width, css_height) {
            (Some(width), Some(height)) => (width, height),
            (Some(width), None) => (width, width * ratio),
            (None, Some(height)) => (
                if ratio > 0.0 {
                    height / ratio
                } else {
                    natural_width
                },
                height,
            ),
            (None, None) => (natural_width, natural_height),
        };
        if let Some(max) = self
            .length_auto(style.max_width, style, basis)
            .or(Some(basis as f32))
            && width > max
        {
            if css_height.is_none() || style.object_fit_contain {
                height *= max / width;
            }
            width = max;
        }
        if let Some(max) = match style.max_height {
            LengthPctAuto::Length(length) if length.pct == 0.0 => {
                Some(self.length(length, style, basis))
            }
            _ => None,
        } && height > max
        {
            width *= max / height;
            height = max;
        }
        (width.max(1.0), height.max(1.0))
    }

    fn load_image(&mut self, source: &str) -> Option<LoadedImage> {
        if let Some(found) = self.images.get(source) {
            return *found;
        }
        let loaded = match self.resources.image(source) {
            Ok(loaded) => {
                let vector = loaded.image.extension == "svg";
                self.document.images.push(loaded.image);
                let index = self.document.images.len() as u32 - 1;
                Some(if vector {
                    (self.fallback_image(), Some(index), loaded.size)
                } else {
                    (index, None, loaded.size)
                })
            }
            Err(message) => {
                self.diagnostics.warn("image", message);
                None
            }
        };
        self.images.insert(source.to_string(), loaded);
        loaded
    }

    fn form_control(&mut self, element: ElementRef<'_>, styled: &Styled, inline: &InlineContext) {
        let value = element.value();
        let mut placeholder = false;
        let text = match value.name() {
            "input" => match value.attr("type").unwrap_or("text") {
                "checkbox" | "radio" => if value.attr("checked").is_some() {
                    "☒"
                } else {
                    "☐"
                }
                .to_string(),
                "hidden" => return,
                _ => match value.attr("value") {
                    Some(value) => value.to_string(),
                    None => {
                        placeholder = true;
                        value.attr("placeholder").unwrap_or_default().to_string()
                    }
                },
            },
            "select" => element
                .select(
                    &scraper::Selector::parse("option[selected], option").expect("valid selector"),
                )
                .next()
                .map(|option| option.text().collect())
                .unwrap_or_default(),
            _ => element.text().collect(),
        };
        let mut style = styled.style.clone();
        if placeholder {
            style.color = style.color.with_alpha(0.55);
        }
        if text.trim().is_empty() {
            // An empty field keeps its box.
            self.text("\u{a0}", &style, inline);
        } else {
            self.text(&text, &style, inline);
        }
    }
}

enum Piece<'t> {
    Collapsible(&'t str),
    Text(String),
    Break,
    Tab,
}

fn heading_level(name: &str) -> Option<u8> {
    match name {
        "h1" => Some(1),
        "h2" => Some(2),
        "h3" => Some(3),
        "h4" => Some(4),
        "h5" => Some(5),
        "h6" => Some(6),
        _ => None,
    }
}

pub(crate) fn is_block_level(style: &ComputedStyle) -> bool {
    !style.display.is_inline_level() && style.display != Display::Contents
        || style.float != Float::None
}

/// Where content of `link` goes in a paragraph: its hyperlink, opened when needed, or the
/// paragraph itself.
fn link_content<'p>(
    paragraph: &'p mut OpenParagraph,
    link: &Option<(u32, LinkTargetRef)>,
) -> &'p mut Vec<Inline> {
    let Some((instance, target)) = link else {
        paragraph.link = None;
        return &mut paragraph.content;
    };
    let continues = paragraph.link == Some(*instance)
        && matches!(paragraph.content.last(), Some(Inline::Link { .. }));
    if !continues {
        let target = match target {
            LinkTargetRef::External(index) => LinkTarget::External(*index),
            LinkTargetRef::Bookmark(name) => LinkTarget::Bookmark(name.to_string()),
        };
        paragraph.content.push(Inline::Link {
            target,
            content: Vec::new(),
        });
    }
    paragraph.link = Some(*instance);
    match paragraph.content.last_mut() {
        Some(Inline::Link { content, .. }) => content,
        _ => unreachable!("a link was just pushed"),
    }
}

/// Whether an element holds inline content only (one paragraph at most).
fn only_inline_content(element: ElementRef<'_>) -> bool {
    const BLOCKS: &[&str] = &[
        "address",
        "article",
        "aside",
        "blockquote",
        "dd",
        "details",
        "dialog",
        "div",
        "dl",
        "dt",
        "fieldset",
        "figcaption",
        "figure",
        "footer",
        "form",
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
        "h6",
        "header",
        "hgroup",
        "hr",
        "li",
        "main",
        "nav",
        "ol",
        "p",
        "pre",
        "section",
        "table",
        "ul",
        "menu",
    ];
    element
        .descendants()
        .filter_map(ElementRef::wrap)
        .skip(1)
        .all(|child| {
            let name = child.value().name();
            !BLOCKS.contains(&name)
                && !child.value().attr("class").is_some_and(|class| {
                    class
                        .split_whitespace()
                        .any(|class| matches!(class, "block" | "flex" | "grid" | "table"))
                })
        })
}

fn merge_decoration(mut decoration: Decoration, style: &ComputedStyle) -> Decoration {
    let own = &style.decoration;
    if own.underline {
        let kind = if own.double {
            Underline::Double
        } else if own.dotted {
            Underline::Dotted
        } else if own.dashed {
            Underline::Dashed
        } else if own.wavy {
            Underline::Wavy
        } else {
            Underline::Single
        };
        decoration.underline = Some((kind, own.color.unwrap_or(style.color)));
    }
    decoration.strike |= own.line_through;
    decoration
}

fn is_bookmark(inline: &Inline) -> bool {
    matches!(inline, Inline::BookmarkStart(_) | Inline::BookmarkEnd(_))
}

fn trim_trailing_space(content: &mut [Inline]) {
    let Some(last) = content.iter_mut().rev().find(|inline| !is_bookmark(inline)) else {
        return;
    };
    match last {
        Inline::Run(run) => {
            let trimmed = run.text.trim_end_matches(' ').len();
            run.text.truncate(trimmed);
        }
        Inline::Link { content, .. } => trim_trailing_space(content),
        _ => {}
    }
}

pub(crate) fn half_points(px: f32) -> u32 {
    // Word sets text from 1 to 1638 pt.
    (px * 1.5).round().clamp(2.0, 3276.0) as u32
}

pub(crate) fn eighths(px: f32) -> u32 {
    // Word draws borders from 1/4 pt to 6 pt.
    (px * 0.75 * 8.0).round().clamp(2.0, 96.0) as u32
}

pub(crate) fn border_line(
    border: &Border,
    style: &ComputedStyle,
    opacity: f32,
    behind: Rgba,
) -> Option<BorderLine> {
    if !border.is_visible() {
        return None;
    }
    let kind = match border.style {
        BorderStyle::Dashed => BorderKind::Dashed,
        BorderStyle::Dotted => BorderKind::Dotted,
        BorderStyle::Double => BorderKind::Double,
        BorderStyle::Groove => BorderKind::Groove,
        BorderStyle::Ridge => BorderKind::Ridge,
        BorderStyle::Inset => BorderKind::Inset,
        BorderStyle::Outset => BorderKind::Outset,
        _ => BorderKind::Single,
    };
    Some(BorderLine {
        kind,
        size: eighths(border.width * style.zoom),
        color: border.color.with_alpha(opacity).over(behind),
        space: 0,
    })
}

/// CSS `line-height` as Word line spacing: a multiple of the font's own line height, so that
/// it follows the font size when the text is edited.
/// For a word processor's paragraphs a unitless `line-height` is already that multiple, as
/// in Word's and Google Docs' "1.15" line spacing.
fn line_spacing(style: &ComputedStyle, has_images: bool, word: bool) -> Option<LineSpacing> {
    let ratio = match style.line_height {
        LineHeight::Normal => return None,
        LineHeight::Number(number) if word => {
            return Some(LineSpacing::Auto(((number * 240.0).round() as i32).max(60)));
        }
        LineHeight::Number(number) => number,
        LineHeight::Px(px) => {
            if style.font_size <= 0.0 {
                return None;
            }
            px / style.font_size
        }
    };
    let natural = fonts::line_height_ratio(&fonts::resolve(&style.font_family));
    let lines = (ratio / natural * 240.0).round() as i32;
    if lines < 120 && has_images {
        return None;
    }
    Some(LineSpacing::Auto(lines.max(60)))
}

fn transform(text: &str, transform: TextTransform, after_letter: bool) -> String {
    match transform {
        // Uppercase is a run property (`w:caps`): the text stays as written and editable.
        TextTransform::None | TextTransform::Uppercase => text.to_string(),
        TextTransform::Lowercase => text.to_lowercase(),
        TextTransform::Capitalize => {
            let mut out = String::with_capacity(text.len());
            let mut in_word = after_letter;
            for character in text.chars() {
                if character.is_alphanumeric() {
                    if in_word {
                        out.push(character);
                    } else {
                        out.extend(character.to_uppercase());
                    }
                    in_word = true;
                } else {
                    out.push(character);
                    in_word =
                        matches!(character, '\'' | '’' | '-') || (character == '\u{ad}' && in_word);
                }
            }
            out
        }
    }
}

fn list_format(kind: &ListStyleType, depth: u8) -> (&'static str, String) {
    let level = depth + 1;
    match kind {
        ListStyleType::Disc | ListStyleType::None => ("bullet", "•".into()),
        ListStyleType::Circle => ("bullet", "○".into()),
        ListStyleType::Square => ("bullet", "▪".into()),
        ListStyleType::Decimal => ("decimal", format!("%{level}.")),
        ListStyleType::DecimalLeadingZero => ("decimalZero", format!("%{level}.")),
        ListStyleType::LowerAlpha => ("lowerLetter", format!("%{level}.")),
        ListStyleType::UpperAlpha => ("upperLetter", format!("%{level}.")),
        ListStyleType::LowerRoman => ("lowerRoman", format!("%{level}.")),
        ListStyleType::UpperRoman => ("upperRoman", format!("%{level}.")),
        ListStyleType::String(text) => ("bullet", text.trim_end().to_string()),
    }
}
