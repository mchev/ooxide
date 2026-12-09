//! `@page`: page size and margins, and margin boxes as Word headers and footers.
//!
//! The same paged-media CSS that lays a PDF out drives the DOCX: `@bottom-left { content:
//! element(footer) }` becomes the footer, `counter(page)` and `counter(pages)` the `PAGE` and
//! `NUMPAGES` fields Word keeps up to date.

use super::{Builder, InlineContext, TWIPS_PER_PX, fonts, line_spacing};
use crate::computed::{self, ComputedStyle, TextAlign, VerticalAlign};
use crate::css::{Declaration, Sheet};
use crate::diagnostics::Diagnostics;
use crate::model::*;
use crate::values::{self, LengthContext, split_top_level, unquote};
use rustc_hash::FxHashMap as HashMap;
use std::sync::Arc;

pub type MarginBoxes = Vec<(String, Vec<Declaration>)>;

pub struct Setup {
    pub page: Page,
    pub margin_boxes: MarginBoxes,
    /// The margin boxes of the first page, when `@page :first` changes them.
    pub first_boxes: Option<MarginBoxes>,
}

const MM: f32 = 1440.0 / 25.4;

pub fn setup(sheets: &[Arc<Sheet>], diagnostics: &mut Diagnostics) -> Setup {
    let mut page = Page::default();
    let mut margin_boxes: MarginBoxes = Vec::new();
    let mut first: MarginBoxes = Vec::new();
    let context = LengthContext {
        font_size: 16.0,
        root_font_size: 16.0,
        viewport: (794.0, 1123.0),
    };
    let mut size_set = false;

    for rule in sheets.iter().flat_map(|sheet| sheet.pages.iter()) {
        if rule.selector.as_deref() == Some("first") {
            if !rule.declarations.is_empty() {
                diagnostics.info(
                    "page.first",
                    "@page :first changes only the margin boxes: Word keeps one page size and margins",
                );
            }
            merge(&mut first, &rule.margin_boxes);
            continue;
        }
        if let Some(selector) = &rule.selector {
            diagnostics.info(
                "page.selector",
                format!("@page :{selector} rules are not applied: every page uses @page"),
            );
            continue;
        }
        for declaration in &rule.declarations {
            let value = declaration.value.trim();
            let side = match &*declaration.name {
                "size" => {
                    if let Some((width, height)) = page_size(value, &context) {
                        page.width = width;
                        page.height = height;
                        size_set = true;
                    }
                    continue;
                }
                "margin-top" => 0,
                "margin-right" => 1,
                "margin-bottom" => 2,
                "margin-left" => 3,
                _ => continue,
            };
            let basis = if side % 2 == 0 {
                page.height
            } else {
                page.width
            };
            if let Some(length) = values::length_pct(value, &context) {
                page.margin[side] = (length.px * TWIPS_PER_PX + length.pct / 100.0 * basis as f32)
                    .round()
                    .max(0.0) as i32;
            }
        }
        merge(&mut margin_boxes, &rule.margin_boxes);
    }
    let first_boxes = (!first.is_empty()).then(|| {
        let mut boxes = margin_boxes.clone();
        merge(&mut boxes, &first);
        boxes
    });
    let _ = size_set;

    Setup {
        page,
        margin_boxes,
        first_boxes,
    }
}

/// Adds the margin boxes of one `@page` rule: later declarations win.
fn merge(boxes: &mut MarginBoxes, added: &[(String, Vec<Declaration>)]) {
    for (name, declarations) in added {
        match boxes.iter_mut().find(|(existing, _)| existing == name) {
            Some((_, existing)) => {
                for declaration in declarations {
                    existing.retain(|earlier| earlier.name != declaration.name);
                    existing.push(declaration.clone());
                }
            }
            None => boxes.push((name.clone(), declarations.clone())),
        }
    }
}

fn page_size(value: &str, context: &LengthContext) -> Option<(i32, i32)> {
    let mut size: Option<(f32, f32)> = None;
    let mut landscape = None;
    let mut lengths = Vec::new();
    for word in split_top_level(value) {
        let millimetres = match word.to_ascii_lowercase().as_str() {
            "a3" => Some((297.0, 420.0)),
            "a4" => Some((210.0, 297.0)),
            "a5" => Some((148.0, 210.0)),
            "a6" => Some((105.0, 148.0)),
            "b4" => Some((250.0, 353.0)),
            "b5" => Some((176.0, 250.0)),
            "letter" => Some((215.9, 279.4)),
            "legal" => Some((215.9, 355.6)),
            "ledger" => Some((279.4, 431.8)),
            "landscape" => {
                landscape = Some(true);
                None
            }
            "portrait" => {
                landscape = Some(false);
                None
            }
            "auto" => Some((210.0, 297.0)),
            _ => {
                if let Some(px) = values::length(word, context) {
                    lengths.push(px * TWIPS_PER_PX);
                }
                None
            }
        };
        if let Some((width, height)) = millimetres {
            size = Some((width * MM, height * MM));
        }
    }
    let (mut width, mut height) = match (size, lengths.as_slice()) {
        (Some(size), _) => size,
        (None, [both]) => (*both, *both),
        (None, [width, height, ..]) => (*width, *height),
        (None, []) => (210.0 * MM, 297.0 * MM),
    };
    if landscape == Some(true) && width < height || landscape == Some(false) && width > height {
        std::mem::swap(&mut width, &mut height);
    }
    Some((width.round() as i32, height.round() as i32))
}

enum Item {
    Text(String),
    Field(Field),
    Element(String),
    /// `string(name, position)`.
    String(String, String),
}

fn content_items(content: &str) -> Vec<Item> {
    let mut items = Vec::new();
    for word in split_top_level(content) {
        if word.starts_with('"') || word.starts_with('\'') {
            items.push(Item::Text(unquote(word)));
        } else if let Some(name) = word
            .strip_prefix("element(")
            .and_then(|rest| rest.strip_suffix(')'))
        {
            items.push(Item::Element(
                name.split(',')
                    .next()
                    .unwrap_or_default()
                    .trim()
                    .to_string(),
            ));
        } else if let Some(arguments) = word
            .strip_prefix("counter(")
            .and_then(|rest| rest.strip_suffix(')'))
        {
            match arguments.split(',').next().unwrap_or_default().trim() {
                "page" => items.push(Item::Field(Field::Page)),
                "pages" => items.push(Item::Field(Field::PageCount)),
                _ => {}
            }
        } else if let Some(arguments) = word
            .strip_prefix("string(")
            .and_then(|rest| rest.strip_suffix(')'))
        {
            let mut parts = arguments.split(',').map(str::trim);
            items.push(Item::String(
                parts.next().unwrap_or_default().to_string(),
                parts.next().unwrap_or("first").to_string(),
            ));
        }
    }
    items
}

struct MarginBox {
    position: usize,
    style: ComputedStyle,
    blocks: Vec<Block>,
    width: Option<f32>,
}

/// Builds the header and footer from the margin boxes, and places them like CSS would.
pub fn margin_boxes(builder: &mut Builder<'_>, boxes: &[(String, Vec<Declaration>)]) {
    let (header, footer) = header_and_footer(builder, boxes);
    if let Some((blocks, distance)) = header {
        builder.document.page.header_distance = distance;
        builder.document.header = Some(blocks);
    }
    if let Some((blocks, distance)) = footer {
        builder.document.page.footer_distance = distance;
        builder.document.footer = Some(blocks);
    }
}

/// The header and footer of the first page.
pub fn first_page(builder: &mut Builder<'_>, boxes: &[(String, Vec<Declaration>)]) {
    let (header, footer) = header_and_footer(builder, boxes);
    builder.document.first_page = Some(FirstPage {
        header: header.map(|(blocks, _)| blocks),
        footer: footer.map(|(blocks, _)| blocks),
    });
}

type Placed = Option<(Vec<Block>, i32)>;

fn header_and_footer(
    builder: &mut Builder<'_>,
    boxes: &[(String, Vec<Declaration>)],
) -> (Placed, Placed) {
    let mut placed: [Placed; 2] = [None, None];
    for (edge, names) in [
        ("top", ["top-left", "top-center", "top-right"]),
        ("bottom", ["bottom-left", "bottom-center", "bottom-right"]),
    ] {
        let mut built: Vec<MarginBox> = Vec::new();
        for (name, declarations) in boxes {
            if !name.starts_with(edge) {
                continue;
            }
            let Some(position) = names.iter().position(|candidate| candidate == name) else {
                builder.diagnostics.info(
                    "page.margin-box",
                    format!("@{name} is not supported: use the left, center and right boxes"),
                );
                continue;
            };
            if let Some(margin_box) = margin_box(builder, position, declarations) {
                built.push(margin_box);
            }
        }
        if built.is_empty() {
            continue;
        }
        built.sort_by_key(|margin_box| margin_box.position);
        let page = builder.document.page;
        let width = page.content_width();
        let (blocks, height, align) = arrange(built, width);

        let margin = if edge == "top" {
            page.margin[0]
        } else {
            page.margin[2]
        };
        let free = (margin - height).max(0);
        let distance = match (edge, align) {
            ("bottom", VerticalAlign::Top) => free,
            ("bottom", VerticalAlign::Bottom) => 0,
            ("top", VerticalAlign::Bottom) => free,
            ("top", VerticalAlign::Top) => 0,
            _ => free / 2,
        };
        placed[usize::from(edge == "bottom")] = Some((blocks, distance.max(180)));
    }
    let [header, footer] = placed;
    (header, footer)
}

fn margin_box(
    builder: &mut Builder<'_>,
    position: usize,
    declarations: &[Declaration],
) -> Option<MarginBox> {
    let declared: HashMap<Box<str>, Box<str>> = declarations
        .iter()
        .filter(|declaration| !declaration.value.contains("var("))
        .map(|declaration| (declaration.name.clone(), declaration.value.clone()))
        .collect();
    let content = declared.get("content")?.to_string();
    let viewport = builder.styler.viewport();
    let mut style = computed::compute(
        &declared,
        &builder.root_style,
        builder.root_style.font_size,
        viewport,
    );
    // A margin box is not zoomed by `zoom` on the body.
    style.zoom = builder.root_style.zoom;
    if !declared.contains_key("text-align") {
        style.text_align = [TextAlign::Left, TextAlign::Center, TextAlign::Right][position];
    }
    if !declared.contains_key("vertical-align") {
        style.vertical_align = VerticalAlign::Middle;
    }

    let page_width = builder.document.page.content_width();
    let width = builder.length_auto(style.width, &style, page_width);

    let mut blocks = Vec::new();
    let mut paragraph = Paragraph::default();
    let props = builder.run_props(
        &style,
        &InlineContext {
            opacity: 1.0,
            ..InlineContext::default()
        },
    );
    for item in content_items(&content) {
        match item {
            Item::Text(text) => paragraph.content.push(Inline::Run(Run {
                text,
                props: props.clone(),
            })),
            Item::Field(field) => paragraph.content.push(Inline::Field {
                field,
                result: "1".to_string(),
                props: props.clone(),
            }),
            Item::String(name, position) => {
                paragraph
                    .content
                    .extend(builder.string_reference(&name, &position, &props));
            }
            Item::Element(name) => match builder.running.get(&name) {
                Some((running, _)) => {
                    if !paragraph.content.is_empty() {
                        blocks.push(Block::Paragraph(std::mem::take(&mut paragraph)));
                    }
                    blocks.extend(running.iter().cloned());
                }
                None => builder
                    .diagnostics
                    .info("page.running", format!("no element is running as {name}")),
            },
        }
    }
    if !paragraph.content.is_empty() {
        paragraph.props.align = match style.text_align {
            TextAlign::Center => Justification::Center,
            TextAlign::Right | TextAlign::End => Justification::Right,
            TextAlign::Justify => Justification::Both,
            _ => Justification::Left,
        };
        paragraph.props.line = line_spacing(&style, false, builder.document.word_paragraphs);
        paragraph.props.mark = props;
        builder.line_control(&style, &mut paragraph.props);
        blocks.push(Block::Paragraph(paragraph));
    }
    if blocks.is_empty() {
        return None;
    }
    Some(MarginBox {
        position,
        style,
        blocks,
        width,
    })
}

/// One box: its blocks, indented by its padding. Several: a borderless one-row table.
fn arrange(boxes: Vec<MarginBox>, width: i32) -> (Vec<Block>, i32, VerticalAlign) {
    let align = boxes[0].style.vertical_align;
    let padding = |style: &ComputedStyle| -> [i32; 4] {
        let mut out = [0; 4];
        for (side, value) in out.iter_mut().enumerate() {
            *value = (style.padding[side].px * style.zoom * TWIPS_PER_PX
                + style.padding[side].pct / 100.0 * width as f32)
                .round() as i32;
        }
        out
    };

    if boxes.len() == 1 {
        let margin_box = boxes.into_iter().next().expect("one box");
        let padding = padding(&margin_box.style);
        let mut blocks = margin_box.blocks;
        for block in &mut blocks {
            if let Block::Paragraph(paragraph) = block {
                paragraph.props.indent_left += padding[3];
                paragraph.props.indent_right += padding[1];
            }
        }
        let height = estimate_height(&blocks, width) + padding[0] + padding[2];
        return (blocks, height, align);
    }

    let fixed: f32 = boxes.iter().filter_map(|margin_box| margin_box.width).sum();
    let flexible = boxes
        .iter()
        .filter(|margin_box| margin_box.width.is_none())
        .count()
        .max(1) as f32;
    let share = ((width as f32 - fixed) / flexible).max(TWIPS_PER_PX * 20.0);
    let mut grid: Vec<i32> = boxes
        .iter()
        .map(|margin_box| margin_box.width.unwrap_or(share).round() as i32)
        .collect();
    let total: i32 = grid.iter().sum();
    if let Some(last) = grid.last_mut() {
        *last = (*last + width - total).max(TWIPS_PER_PX as i32 * 4);
    }

    let mut height = 0;
    let cells: Vec<Cell> = boxes
        .into_iter()
        .zip(&grid)
        .map(|(margin_box, column)| {
            let margin = padding(&margin_box.style);
            height = height.max(
                estimate_height(&margin_box.blocks, column - margin[1] - margin[3])
                    + margin[0]
                    + margin[2],
            );
            Cell {
                width: *column,
                span: 1,
                margin,
                align: match margin_box.style.vertical_align {
                    VerticalAlign::Middle => CellAlign::Center,
                    VerticalAlign::Bottom => CellAlign::Bottom,
                    _ => CellAlign::Top,
                },
                blocks: margin_box.blocks,
                ..Cell::default()
            }
        })
        .collect();
    let table = Table {
        props: TableProps {
            width,
            ..TableProps::default()
        },
        grid,
        rows: vec![Row {
            cells,
            ..Row::default()
        }],
    };
    let mut end = Paragraph::default();
    end.props.line = Some(LineSpacing::Exact(20));
    end.props.mark.size = 2;
    (
        vec![Block::Table(table), Block::Paragraph(end)],
        height,
        align,
    )
}

/// A coarse height of blocks laid out in `width` twips, to place headers and footers.
pub fn estimate_height(blocks: &[Block], width: i32) -> i32 {
    blocks
        .iter()
        .map(|block| match block {
            Block::Paragraph(paragraph) => {
                let mut size = paragraph.props.mark.size.max(2);
                let mut characters = 0usize;
                let mut breaks = 0;
                let mut font: Arc<str> = paragraph
                    .props
                    .mark
                    .font
                    .clone()
                    .unwrap_or_else(|| Arc::from("Arial"));
                visit_runs(&paragraph.content, &mut |inline| match inline {
                    Inline::Run(run) => {
                        size = size.max(run.props.size);
                        characters += run.text.chars().count();
                        if let Some(run_font) = &run.props.font {
                            font = run_font.clone();
                        }
                    }
                    Inline::Field { result, .. } => characters += result.chars().count(),
                    Inline::Break(_) => breaks += 1,
                    _ => {}
                });
                let point = size as f32 / 2.0;
                let text_width = characters as f32 * point * 20.0 * fonts::average_advance(&font);
                let available = (width - paragraph.props.indent_left - paragraph.props.indent_right)
                    .max(200) as f32;
                let lines = (text_width / available).ceil().max(1.0) + breaks as f32;
                let line = match paragraph.props.line {
                    Some(LineSpacing::Exact(exact)) => exact as f32,
                    Some(LineSpacing::Auto(multiple)) => {
                        point * 20.0 * fonts::line_height_ratio(&font) * multiple as f32 / 240.0
                    }
                    None => point * 20.0 * fonts::line_height_ratio(&font),
                };
                (lines * line).round() as i32
                    + paragraph.props.spacing_before
                    + paragraph.props.spacing_after
            }
            Block::Table(table) => table
                .rows
                .iter()
                .map(|row| {
                    row.cells
                        .iter()
                        .map(|cell| {
                            estimate_height(
                                &cell.blocks,
                                cell.width - cell.margin[1] - cell.margin[3],
                            ) + cell.margin[0]
                                + cell.margin[2]
                        })
                        .max()
                        .unwrap_or(0)
                })
                .sum(),
        })
        .sum()
}

fn visit_runs(content: &[Inline], visit: &mut impl FnMut(&Inline)) {
    for inline in content {
        if let Inline::Link { content, .. } = inline {
            visit_runs(content, visit);
        } else {
            visit(inline);
        }
    }
}
