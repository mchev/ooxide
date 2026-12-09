//! Tables, decorated boxes and flex or grid rows: everything that becomes a Word table.
//!
//! Word lays tables out itself, but its automatic layout differs from CSS: ooxide computes
//! the column widths the way CSS would (from declared widths and an estimate of the content),
//! then writes a fixed grid, so the document looks the same in Word, LibreOffice and Pages.

use super::{Builder, TWIPS_PER_PX, border_line, fonts, is_block_level};
use crate::cascade::Styled;
use crate::computed::{
    Alignment, Border, ComputedStyle, Display, FlexDirection, Position, VerticalAlign,
};
use crate::model::*;
use crate::values::{self, LengthContext, LengthPctAuto, Rgba, split_top_level};
use scraper::{ElementRef, Node};

/// A cell spanning rows, where it continues: column, columns, borders, shading, width.
type Continuation = (usize, usize, [Option<BorderLine>; 4], Option<Rgba>, i32);

/// A cell of the source table, before it is placed.
struct SourceCell<'d> {
    element: ElementRef<'d>,
    styled: Styled,
    column: usize,
    columns: usize,
    rows: usize,
}

struct SourceRow<'d> {
    element: ElementRef<'d>,
    styled: Styled,
    group: Option<Styled>,
    /// Rows of one row group share it.
    group_id: usize,
    header: bool,
    cells: Vec<SourceCell<'d>>,
}

/// `display: table`.
pub fn table(builder: &mut Builder<'_>, element: ElementRef<'_>, styled: Styled) {
    builder.flush();
    let style = styled.style.clone();
    let basis = builder.top().width;
    builder.break_before(&style);
    let margin_top = builder
        .length_auto(style.margin[0], &style, basis)
        .unwrap_or(0.0);
    builder.margin_before(margin_top);

    // Captions above the table are paragraphs before it.
    let mut captions_after = Vec::new();
    for child in element.children().filter_map(ElementRef::wrap) {
        let child_styled = builder.styler.style(child, &styled, false);
        if child_styled.style.display == Display::TableCaption {
            if child_styled.style.caption_bottom {
                captions_after.push(child);
            } else {
                caption_box(builder, child, child_styled);
            }
        }
    }

    let (margin_left, margin_right) = builder.box_margins(&style, basis);
    let available = (basis as f32 - margin_left - margin_right).max(TWIPS_PER_PX * 20.0);
    let declared_width = builder
        .length_auto(style.width, &style, basis)
        .map(|width| {
            // Tables size their border box.
            width.min(available)
        });

    let mut rows = collect_rows(builder, element, &styled);
    let columns = place(&mut rows);
    if columns == 0 {
        builder.add_margin(style.margin[2], &style, basis);
        return;
    }

    let column_hints = column_hints(
        builder,
        element,
        &styled,
        columns,
        declared_width.unwrap_or(available),
    );
    let grid = column_widths(
        builder,
        &rows,
        &column_hints,
        columns,
        declared_width,
        available,
        style.table_layout_fixed,
    );
    let width: i32 = grid.iter().sum();

    let start = builder.flow().blocks.len();
    let indent = builder.top().indent_left + margin_left.round() as i32;
    let centered = matches!(
        (style.margin[1], style.margin[3]),
        (LengthPctAuto::Auto, LengthPctAuto::Auto)
    );
    let table = build_table(builder, &styled, rows, grid, columns);
    let mut table = table;
    table.props.width = width;
    if centered {
        table.props.align = Justification::Center;
        table.props.indent = 0;
    } else {
        table.props.indent = indent;
    }
    if !style.border_collapse {
        let (horizontal, _) = style.border_spacing;
        if horizontal * style.zoom > 2.0 {
            table.props.cell_spacing =
                (horizontal * style.zoom * TWIPS_PER_PX / 2.0).round() as i32;
        }
    }
    builder.push_table(table);

    for caption in captions_after {
        let caption_styled = builder.styler.style(caption, &styled, false);
        caption_box(builder, caption, caption_styled);
    }
    builder.add_margin(style.margin[2], &style, basis);
    builder.break_after(&style, start);
}

fn caption_box(builder: &mut Builder<'_>, element: ElementRef<'_>, styled: Styled) {
    if let Some(bookmark) = builder.visit(element, &styled, false) {
        builder.flow().bookmarks.push(bookmark);
    }
    builder.block_box(element, styled);
}

fn collect_rows<'d>(
    builder: &mut Builder<'_>,
    table: ElementRef<'d>,
    styled: &Styled,
) -> Vec<SourceRow<'d>> {
    let mut head = Vec::new();
    let mut body = Vec::new();
    let mut foot = Vec::new();

    for (group_id, child) in table.children().filter_map(ElementRef::wrap).enumerate() {
        let child_styled = builder.styler.style(child, styled, false);
        match child_styled.style.display {
            Display::TableRow => {
                if let Some(mut row) = row(builder, child, child_styled, None, false) {
                    row.group_id = group_id;
                    body.push(row);
                }
            }
            Display::TableRowGroup | Display::TableHeaderGroup | Display::TableFooterGroup => {
                let kind = child_styled.style.display;
                for row_element in child.children().filter_map(ElementRef::wrap) {
                    let row_styled = builder.styler.style(row_element, &child_styled, false);
                    if row_styled.style.display != Display::TableRow {
                        continue;
                    }
                    let header = kind == Display::TableHeaderGroup;
                    if let Some(mut row) = row(
                        builder,
                        row_element,
                        row_styled,
                        Some(child_styled.clone()),
                        header,
                    ) {
                        row.group_id = group_id;
                        match kind {
                            Display::TableHeaderGroup => head.push(row),
                            Display::TableFooterGroup => foot.push(row),
                            _ => body.push(row),
                        }
                    }
                }
            }
            _ => {}
        }
    }
    head.extend(body);
    head.extend(foot);
    head
}

fn row<'d>(
    builder: &mut Builder<'_>,
    element: ElementRef<'d>,
    styled: Styled,
    group: Option<Styled>,
    header: bool,
) -> Option<SourceRow<'d>> {
    let mut cells = Vec::new();
    for cell in element.children().filter_map(ElementRef::wrap) {
        let cell_styled = builder.styler.style(cell, &styled, false);
        if cell_styled.style.display == Display::None {
            continue;
        }
        let span = |name: &str| -> usize {
            cell.value()
                .attr(name)
                .and_then(|value| value.trim().parse::<usize>().ok())
                .unwrap_or(1)
                .clamp(1, 1000)
        };
        cells.push(SourceCell {
            element: cell,
            styled: cell_styled,
            column: 0,
            columns: span("colspan"),
            rows: span("rowspan"),
        });
    }
    (!cells.is_empty() || styled.style.display == Display::TableRow).then_some(SourceRow {
        element,
        styled,
        group,
        group_id: 0,
        header,
        cells,
    })
}

/// Places cells on the grid around the cells that span rows; returns the column count.
fn place(rows: &mut [SourceRow<'_>]) -> usize {
    let mut occupied: Vec<Vec<bool>> = vec![Vec::new(); rows.len()];
    let mut columns = 0;
    for row_index in 0..rows.len() {
        let mut column = 0;
        for cell_index in 0..rows[row_index].cells.len() {
            while occupied[row_index].get(column).copied().unwrap_or(false) {
                column += 1;
            }
            let cell = &mut rows[row_index].cells[cell_index];
            cell.column = column;
            cell.rows = cell.rows.min(occupied.len() - row_index);
            for spanned in occupied.iter_mut().skip(row_index).take(cell.rows) {
                if spanned.len() < column + cell.columns {
                    spanned.resize(column + cell.columns, false);
                }
                spanned[column..column + cell.columns]
                    .iter_mut()
                    .for_each(|slot| *slot = true);
            }
            column += cell.columns;
            columns = columns.max(column);
        }
    }
    columns
}

/// Widths from `<col>` elements.
fn column_hints(
    builder: &mut Builder<'_>,
    table: ElementRef<'_>,
    styled: &Styled,
    columns: usize,
    basis: f32,
) -> Vec<Option<f32>> {
    let mut hints = vec![None; columns];
    let mut index = 0;
    for child in table.children().filter_map(ElementRef::wrap) {
        let child_styled = builder.styler.style(child, styled, false);
        let cols: Vec<(ElementRef<'_>, Styled)> = match child_styled.style.display {
            Display::TableColumn => vec![(child, child_styled)],
            Display::TableColumnGroup => {
                let found: Vec<_> = child
                    .children()
                    .filter_map(ElementRef::wrap)
                    .map(|col| {
                        let col_styled = builder.styler.style(col, &child_styled, false);
                        (col, col_styled)
                    })
                    .filter(|(_, col_styled)| col_styled.style.display == Display::TableColumn)
                    .collect();
                if found.is_empty() {
                    vec![(child, child_styled)]
                } else {
                    found
                }
            }
            _ => continue,
        };
        for (col, col_styled) in cols {
            let span = col
                .value()
                .attr("span")
                .and_then(|span| span.parse::<usize>().ok())
                .unwrap_or(1)
                .clamp(1, 1000);
            let width = builder.length_auto(
                col_styled.style.width,
                &col_styled.style,
                basis.round() as i32,
            );
            for _ in 0..span {
                if index < columns {
                    hints[index] = width;
                }
                index += 1;
            }
        }
    }
    hints
}

/// Column widths in twips, CSS-like: declared widths first, then the rest shared by content.
fn column_widths(
    builder: &Builder<'_>,
    rows: &[SourceRow<'_>],
    hints: &[Option<f32>],
    columns: usize,
    declared: Option<f32>,
    available: f32,
    fixed: bool,
) -> Vec<i32> {
    let basis = declared.unwrap_or(available).round() as i32;
    let mut specified: Vec<Option<f32>> = hints.to_vec();
    let mut minimum = vec![TWIPS_PER_PX * 12.0; columns];
    let mut maximum = vec![TWIPS_PER_PX * 12.0; columns];

    for (index, row) in rows.iter().enumerate() {
        for cell in &row.cells {
            let style = &cell.styled.style;
            let edges = builder.edge(style, 1, basis) + builder.edge(style, 3, basis);
            let declared_width = builder.length_auto(style.width, style, basis).map(|width| {
                if style.border_box {
                    width
                } else {
                    width + edges
                }
            });
            if cell.columns == 1 {
                if specified[cell.column].is_none() && (index == 0 || !fixed) {
                    specified[cell.column] = declared_width;
                }
                if !fixed {
                    let (min, max) = measure(builder, cell.element, &cell.styled);
                    minimum[cell.column] = minimum[cell.column].max(min + edges);
                    maximum[cell.column] = maximum[cell.column].max(max + edges);
                }
            }
        }
    }
    // A cell spanning columns shares its declared width among those no other cell sizes.
    for (index, row) in rows.iter().enumerate() {
        if fixed && index > 0 {
            break;
        }
        for cell in row.cells.iter().filter(|cell| cell.columns > 1) {
            let style = &cell.styled.style;
            let Some(width) = builder.length_auto(style.width, style, basis) else {
                continue;
            };
            let width = if style.border_box {
                width
            } else {
                width + builder.edge(style, 1, basis) + builder.edge(style, 3, basis)
            };
            let range = cell.column..(cell.column + cell.columns).min(columns);
            let sized: f32 = range.clone().filter_map(|column| specified[column]).sum();
            let open: Vec<usize> = range
                .filter(|&column| specified[column].is_none())
                .collect();
            if !open.is_empty() && width > sized {
                let share = (width - sized) / open.len() as f32;
                open.iter()
                    .for_each(|&column| specified[column] = Some(share));
            }
        }
    }

    if !fixed {
        // Cells spanning columns widen them evenly when their content needs it.
        for row in rows {
            for cell in row.cells.iter().filter(|cell| cell.columns > 1) {
                let style = &cell.styled.style;
                let edges = builder.edge(style, 1, basis) + builder.edge(style, 3, basis);
                let (min, max) = measure(builder, cell.element, &cell.styled);
                let range = cell.column..(cell.column + cell.columns).min(columns);
                let count = range.len() as f32;
                let current_min: f32 = minimum[range.clone()].iter().sum();
                let current_max: f32 = maximum[range.clone()].iter().sum();
                for column in range {
                    if min + edges > current_min {
                        minimum[column] += (min + edges - current_min) / count;
                    }
                    if max + edges > current_max {
                        maximum[column] += (max + edges - current_max) / count;
                    }
                }
            }
        }
    }

    let mut widths: Vec<f32> = vec![0.0; columns];
    let table_width = match declared {
        Some(width) => width,
        None => {
            let wanted: f32 = (0..columns)
                .map(|column| {
                    specified[column]
                        .unwrap_or(maximum[column])
                        .max(minimum[column])
                })
                .sum();
            wanted
                .min(available)
                .max(minimum.iter().sum::<f32>().min(available))
        }
    };

    let mut free = table_width;
    let mut flexible = Vec::new();
    for column in 0..columns {
        match specified[column] {
            Some(width) => {
                widths[column] = if fixed {
                    width
                } else {
                    width.max(minimum[column])
                };
                free -= widths[column];
            }
            None => flexible.push(column),
        }
    }

    if flexible.is_empty() {
        // Every column is declared: scale them to the table width.
        let total: f32 = widths.iter().sum();
        if total > 0.0 && (declared.is_some() || total > available) {
            widths
                .iter_mut()
                .for_each(|width| *width *= table_width / total);
        }
    } else if fixed {
        let share = (free / flexible.len() as f32).max(TWIPS_PER_PX * 4.0);
        flexible.iter().for_each(|&column| widths[column] = share);
    } else {
        let min_total: f32 = flexible.iter().map(|&column| minimum[column]).sum();
        let max_total: f32 = flexible.iter().map(|&column| maximum[column]).sum();
        for &column in &flexible {
            widths[column] = if free <= min_total {
                minimum[column] * free.max(0.0) / min_total.max(1.0)
            } else if free <= max_total {
                let extra = (maximum[column] - minimum[column]) / (max_total - min_total).max(1.0);
                minimum[column] + extra * (free - min_total)
            } else {
                maximum[column] * free / max_total.max(1.0)
            };
        }
    }

    let mut grid: Vec<i32> = widths
        .iter()
        .map(|width| width.round().max(TWIPS_PER_PX * 4.0) as i32)
        .collect();
    // Rounding: the columns add up to the table width exactly.
    let target = table_width.round() as i32;
    let total: i32 = grid.iter().sum();
    if declared.is_some()
        && let Some(last) = grid.last_mut()
    {
        *last = (*last + target - total).max(TWIPS_PER_PX as i32 * 4);
    }
    grid
}

/// Minimum and preferred widths of an element's content in twips, measured with the styles
/// of its descendants: the longest word, and the longest line without wrapping.
pub(crate) fn measure(
    builder: &Builder<'_>,
    element: ElementRef<'_>,
    styled: &Styled,
) -> (f32, f32) {
    let mut state = Measure::default();
    measure_children(builder, element, styled, &mut state, 0);
    state.end_line();
    // Text measured too narrow wraps where the source does not; measured too wide, it only
    // leaves room. Real fonts vary around the estimate, so it errs on the wide side.
    (state.min * 1.1, state.max * 1.1)
}

#[derive(Default)]
struct Measure {
    min: f32,
    max: f32,
    line: f32,
}

impl Measure {
    fn end_line(&mut self) {
        self.max = self.max.max(self.line);
        self.line = 0.0;
    }

    /// A replaced element that shrinks below its preferred width: `min` is the least it needs.
    fn replaced(&mut self, min: f32, preferred: f32) {
        self.min = self.min.max(min);
        self.line += preferred;
    }

    fn word(&mut self, width: f32) {
        self.min = self.min.max(width);
        self.line += width;
    }
}

fn measure_children(
    builder: &Builder<'_>,
    element: ElementRef<'_>,
    styled: &Styled,
    state: &mut Measure,
    depth: usize,
) {
    if depth > 64 {
        return;
    }
    let style = &styled.style;
    for child in element.children() {
        match child.value() {
            Node::Text(text) => {
                let font = fonts::resolve(&style.font_family);
                let em = style.used_font_size() * TWIPS_PER_PX;
                let caps = style.text_transform == crate::computed::TextTransform::Uppercase;
                let spacing = style.letter_spacing * style.zoom * TWIPS_PER_PX;
                let width = |word: &str| {
                    fonts::text_width_em(word, &font, style.is_bold(), caps) * em
                        + spacing * word.chars().count() as f32
                };
                if style.white_space.preserves_spaces()
                    || style.white_space == crate::computed::WhiteSpace::NoWrap
                {
                    for line in text.split('\n') {
                        state.word(width(line));
                        if style.white_space.preserves_newlines() {
                            state.end_line();
                        }
                    }
                    continue;
                }
                let space = width(" ");
                let mut first = true;
                for word in text.split_whitespace() {
                    if !first || text.starts_with(char::is_whitespace) {
                        state.line += space;
                    }
                    first = false;
                    state.word(width(word));
                }
                if text.ends_with(char::is_whitespace) && !first {
                    state.line += space;
                }
            }
            Node::Element(_) => {
                let Some(child) = ElementRef::wrap(child) else {
                    continue;
                };
                let child_styled = builder.styler.style(child, styled, false);
                let child_style = &child_styled.style;
                if child_style.display == Display::None || child_style.running.is_some() {
                    continue;
                }
                let basis = builder.top().width;
                let edges = builder.edge(child_style, 1, basis)
                    + builder.edge(child_style, 3, basis)
                    + builder
                        .length_auto(child_style.margin[1], child_style, basis)
                        .unwrap_or(0.0)
                        .max(0.0)
                    + builder
                        .length_auto(child_style.margin[3], child_style, basis)
                        .unwrap_or(0.0)
                        .max(0.0);
                match child.value().name() {
                    "br" => state.end_line(),
                    "img" | "svg" => {
                        let attribute = child
                            .value()
                            .attr("width")
                            .and_then(|width| width.trim_end_matches("px").parse::<f32>().ok());
                        let natural = (child.value().name() == "svg")
                            .then(|| super::svg::natural_size(child).0);
                        let intrinsic = attribute
                            .or(natural)
                            .map(|px| px * TWIPS_PER_PX * child_style.zoom)
                            .unwrap_or(TWIPS_PER_PX * 100.0);
                        match child_style.width {
                            // A width in percent follows the cell, which is not sized yet: the
                            // picture shrinks to any column (no minimum) and asks for its
                            // intrinsic width (CSS Sizing, compressible replaced elements).
                            LengthPctAuto::Length(length) if length.pct != 0.0 => {
                                state.replaced(edges, intrinsic + edges);
                            }
                            _ => {
                                let width = builder
                                    .length_auto(child_style.width, child_style, basis)
                                    .unwrap_or(intrinsic);
                                state.word(width + edges);
                            }
                        }
                    }
                    _ if is_block_level(child_style) => {
                        state.end_line();
                        let declared = builder.length_auto(child_style.width, child_style, basis);
                        let (min, max) = match declared {
                            Some(width) => (width, width),
                            None => measure(builder, child, &child_styled),
                        };
                        state.min = state.min.max(min + edges);
                        state.max = state.max.max(max + edges);
                    }
                    _ => {
                        state.line += edges;
                        measure_children(builder, child, &child_styled, state, depth + 1);
                    }
                }
            }
            _ => {}
        }
    }
}

fn build_table(
    builder: &mut Builder<'_>,
    styled: &Styled,
    rows: Vec<SourceRow<'_>>,
    grid: Vec<i32>,
    columns: usize,
) -> Table {
    let table_style = &styled.style;
    let backdrop = builder.top().backdrop;
    let opacity = builder.top().opacity * table_style.opacity;
    let table_background = (!table_style.background_color.is_transparent()).then(|| {
        table_style
            .background_color
            .with_alpha(opacity)
            .over(backdrop)
    });
    let basis: i32 = grid.iter().sum();
    let row_count = rows.len();

    // Cells spanning rows, by (row, column) where they continue: (columns, borders).
    let mut continuing: Vec<Vec<Continuation>> = vec![Vec::new(); row_count];
    let mut out_rows = Vec::with_capacity(row_count);
    let mut header_rows = true;
    let groups: Vec<usize> = rows.iter().map(|row| row.group_id).collect();

    for (row_index, row) in rows.into_iter().enumerate() {
        let first_of_group = row_index == 0 || groups[row_index - 1] != groups[row_index];
        let last_of_group =
            row_index + 1 == row_count || groups[row_index + 1] != groups[row_index];
        let row_background = [Some(&row.styled), row.group.as_ref()]
            .into_iter()
            .flatten()
            .map(|styled| &styled.style.background_color)
            .find(|color| !color.is_transparent())
            .map(|color| {
                color
                    .with_alpha(opacity)
                    .over(table_background.unwrap_or(backdrop))
            });
        let row_height = builder.length_auto(row.styled.style.height, &row.styled.style, basis);
        // The bookmark of a row, and of its group for the first one, starts in its first cell.
        if first_of_group
            && let Some(group) = &row.group
            && let Some(parent) = row.element.parent().and_then(ElementRef::wrap)
            && let Some(bookmark) = builder.visit(parent, group, false)
        {
            builder.carried.push(bookmark);
        }
        if let Some(bookmark) = builder.visit(row.element, &row.styled, false) {
            builder.carried.push(bookmark);
        }

        let mut cells: Vec<(usize, Cell)> = Vec::new();
        for (column, columns_spanned, borders, shading, width) in continuing[row_index].drain(..) {
            let mut paragraph = Paragraph::default();
            paragraph.props.mark.size = 2;
            cells.push((
                column,
                Cell {
                    width,
                    span: columns_spanned as u32,
                    merge: VerticalMerge::Continue,
                    borders,
                    shading,
                    blocks: vec![Block::Paragraph(paragraph)],
                    ..Cell::default()
                },
            ));
        }

        let mut height: Option<f32> = row_height;
        for source in row.cells {
            let style = &source.styled.style;
            let end = (source.column + source.columns).min(columns);
            let width: i32 = grid[source.column..end].iter().sum();
            let shading = (!style.background_color.is_transparent())
                .then(|| {
                    style
                        .background_color
                        .with_alpha(opacity * style.opacity)
                        .over(row_background.or(table_background).unwrap_or(backdrop))
                })
                .or(row_background)
                .or(table_background);
            let behind = shading.unwrap_or(backdrop);

            let mut borders = [None; 4];
            for (side, border) in borders.iter_mut().enumerate() {
                *border = border_line(&style.border[side], style, opacity, behind);
            }
            // The table's own border draws on the edge cells.
            let edges = [
                row_index == 0,
                end == columns,
                row_index + source.rows >= row_count,
                source.column == 0,
            ];
            for side in 0..4 {
                if edges[side]
                    && let Some(line) =
                        border_line(&table_style.border[side], table_style, opacity, backdrop)
                    && borders[side].is_none_or(|own| own.size < line.size)
                {
                    borders[side] = Some(line);
                }
            }
            // Collapsed borders of rows and row groups draw on their cells.
            if table_style.border_collapse {
                let row_edges = [true, end == columns, true, source.column == 0];
                let group_edges = [
                    first_of_group,
                    end == columns,
                    last_of_group,
                    source.column == 0,
                ];
                for (owner, owner_edges) in [
                    (Some(&row.styled), row_edges),
                    (row.group.as_ref(), group_edges),
                ] {
                    let Some(owner) = owner else { continue };
                    for side in 0..4 {
                        if owner_edges[side]
                            && let Some(line) = border_line(
                                &owner.style.border[side],
                                &owner.style,
                                opacity,
                                behind,
                            )
                            && borders[side].is_none_or(|own| own.size < line.size)
                        {
                            borders[side] = Some(line);
                        }
                    }
                }
            }
            let mut margin = [0; 4];
            for (side, value) in margin.iter_mut().enumerate() {
                *value = builder.length(style.padding[side], style, width).round() as i32;
            }
            if let Some(cell_height) = builder.length_auto(style.height, style, basis) {
                let cell_height = cell_height
                    + if style.border_box {
                        0.0
                    } else {
                        (margin[0] + margin[2]) as f32
                    };
                height = Some(height.unwrap_or(0.0).max(cell_height));
            }
            let border_width =
                |line: &Option<BorderLine>| line.map(|line| line.size as i32 * 20 / 8).unwrap_or(0);
            let content_width = (width
                - margin[1]
                - margin[3]
                - border_width(&borders[1])
                - border_width(&borders[3]))
            .max(TWIPS_PER_PX as i32 * 4);

            let mut blocks =
                builder.cell_flow(source.element, &source.styled, content_width, behind, false);
            if !matches!(blocks.last(), Some(Block::Paragraph(_))) {
                let mut paragraph = Paragraph::default();
                paragraph.props.mark = builder.run_props(
                    style,
                    &super::InlineContext {
                        opacity: 1.0,
                        ..Default::default()
                    },
                );
                if !blocks.is_empty() {
                    paragraph.props.mark.size = 2;
                    paragraph.props.line = Some(LineSpacing::Exact(20));
                }
                blocks.push(Block::Paragraph(paragraph));
            }

            if source.rows > 1 {
                for later in 1..source.rows {
                    continuing[row_index + later].push((
                        source.column,
                        source.columns,
                        borders,
                        shading,
                        width,
                    ));
                }
            }
            cells.push((
                source.column,
                Cell {
                    width,
                    span: source.columns as u32,
                    merge: if source.rows > 1 {
                        VerticalMerge::Restart
                    } else {
                        VerticalMerge::None
                    },
                    borders,
                    shading,
                    margin,
                    align: match style.vertical_align {
                        VerticalAlign::Middle => CellAlign::Center,
                        VerticalAlign::Bottom => CellAlign::Bottom,
                        _ => CellAlign::Top,
                    },
                    no_wrap: style.white_space == crate::computed::WhiteSpace::NoWrap,
                    blocks,
                },
            ));
        }

        cells.sort_by_key(|(column, _)| *column);
        // Columns no cell covers get an empty cell, so that the grid stays whole.
        let mut filled = Vec::with_capacity(cells.len());
        let mut next = 0;
        for (column, cell) in cells {
            while next < column {
                filled.push(empty_cell(grid[next]));
                next += 1;
            }
            next = column + cell.span as usize;
            filled.push(cell);
        }
        while next < columns {
            filled.push(empty_cell(grid[next]));
            next += 1;
        }

        header_rows &= row.header;
        out_rows.push(Row {
            cells: filled,
            header: row.header && header_rows,
            cant_split: row.styled.style.break_inside_avoid,
            height: height.map(|height| height.round() as i32),
            ..Row::default()
        });
    }

    Table {
        props: TableProps::default(),
        grid,
        rows: out_rows,
    }
}

fn empty_cell(width: i32) -> Cell {
    let mut paragraph = Paragraph::default();
    paragraph.props.mark.size = 2;
    Cell {
        width,
        span: 1,
        blocks: vec![Block::Paragraph(paragraph)],
        ..Cell::default()
    }
}

/// A box with a background or borders that holds more than one paragraph: a table of one cell.
pub fn framed(builder: &mut Builder<'_>, element: ElementRef<'_>, styled: Styled) {
    builder.flush();
    let style = styled.style.clone();
    let basis = builder.top().width;
    builder.break_before(&style);
    builder.add_margin(style.margin[0], &style, basis);

    let (margin_left, margin_right) = builder.box_margins(&style, basis);
    // Margins wider than the container leave a sliver: Word takes no negative width.
    let width = (basis as f32 - margin_left - margin_right)
        .max(TWIPS_PER_PX * 4.0)
        .round() as i32;
    let context = builder.top().clone();
    let opacity = context.opacity * style.opacity;
    let shading = (!style.background_color.is_transparent()).then(|| {
        style
            .background_color
            .with_alpha(opacity)
            .over(context.backdrop)
    });
    let behind = shading.unwrap_or(context.backdrop);
    let mut borders = [None; 4];
    for (side, border) in borders.iter_mut().enumerate() {
        *border = border_line(&style.border[side], &style, opacity, behind);
    }
    let mut margin = [0; 4];
    for (side, value) in margin.iter_mut().enumerate() {
        *value = builder.length(style.padding[side], &style, basis).round() as i32;
    }
    if style.rounded {
        builder
            .diagnostics
            .info("css.border-radius", "rounded corners are drawn square");
    }
    if style.shadowed {
        builder
            .diagnostics
            .info("css.box-shadow", "box shadows are not drawn");
    }

    let edges = builder.edge(&style, 1, basis) + builder.edge(&style, 3, basis);
    let content_width = (width as f32 - edges).round() as i32;
    let layout = is_layout_row(builder, element, &styled);
    let blocks = builder.cell_flow(
        element,
        &styled,
        content_width.max(TWIPS_PER_PX as i32 * 4),
        behind,
        layout,
    );
    let mut blocks = blocks;
    if !matches!(blocks.last(), Some(Block::Paragraph(_))) {
        let mut paragraph = Paragraph::default();
        paragraph.props.mark.size = 2;
        paragraph.props.line = Some(LineSpacing::Exact(20));
        blocks.push(Block::Paragraph(paragraph));
    }

    let height = builder
        .length_auto(style.height, &style, basis)
        .or_else(|| builder.length_auto(style.min_height, &style, basis));
    let start = builder.flow().blocks.len();
    let short = lines(&blocks) <= 8;
    let table = Table {
        props: TableProps {
            width,
            indent: builder.top().indent_left + margin_left.round() as i32,
            ..TableProps::default()
        },
        grid: vec![width],
        rows: vec![Row {
            cells: vec![Cell {
                width,
                span: 1,
                borders,
                shading,
                margin,
                blocks,
                ..Cell::default()
            }],
            // A short box moves to the next page whole rather than being cut in two.
            cant_split: style.break_inside_avoid || short,
            height: height.map(|height| height.round() as i32),
            ..Row::default()
        }],
    };
    builder.push_table(table);
    builder.add_margin(style.margin[2], &style, basis);
    builder.break_after(&style, start);
}

/// Whether a flex or grid container lays its items side by side, which needs a table.
fn is_replaced(element: ElementRef<'_>) -> bool {
    matches!(
        element.value().name(),
        "img" | "svg" | "input" | "select" | "textarea" | "button"
    )
}

/// Elements that hold blocks: an item containing one cannot be set on a line.
const BLOCK_TAGS: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "dd",
    "details",
    "dl",
    "dt",
    "fieldset",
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
    "hr",
    "li",
    "main",
    "nav",
    "ol",
    "pre",
    "section",
    "table",
    "ul",
];

/// Whether a flex row only aligns content on a line: an icon beside its label, a title after
/// a dot, two labels pushed apart, a wrapping list of badges. Such a row is better written as
/// one Word paragraph, which wraps, stays editable and keeps a line's height, than as a table.
/// Items that size themselves (`flex-1`, a width) or hold blocks need the table.
pub fn is_inline_row(builder: &Builder<'_>, element: ElementRef<'_>, styled: &Styled) -> bool {
    let style = &styled.style;
    if !matches!(style.display, Display::Flex | Display::InlineFlex)
        || !matches!(
            style.flex_direction,
            FlexDirection::Row | FlexDirection::RowReverse
        )
    {
        return false;
    }
    let mut items = 0;
    for child in element.children() {
        match child.value() {
            Node::Text(text) => {
                if !text.trim().is_empty() {
                    items += 1;
                }
            }
            Node::Element(_) => {
                let Some(child) = ElementRef::wrap(child) else {
                    continue;
                };
                let child_styled = builder.styler.style(child, styled, false);
                if child_styled.style.display == Display::None {
                    continue;
                }
                if !is_inline_item(builder, child, &child_styled) {
                    return false;
                }
                items += 1;
            }
            _ => {}
        }
    }
    items > 0
}

fn is_inline_item(builder: &Builder<'_>, element: ElementRef<'_>, styled: &Styled) -> bool {
    let style = &styled.style;
    let name = element.value().name();
    if matches!(name, "img" | "svg" | "br") {
        return true;
    }
    if style.flex_grow > 0.0 || matches!(style.position, Position::Absolute | Position::Fixed) {
        return false;
    }
    let empty = !element.children().any(|child| match child.value() {
        Node::Text(text) => !text.trim().is_empty(),
        Node::Element(_) => true,
        _ => false,
    });
    if matches!(name, "input" | "button" | "select" | "textarea") {
        return style.width == LengthPctAuto::Auto || empty;
    }
    // A sized box only fits on a line as a spacer: an empty dot or bar.
    if style.width != LengthPctAuto::Auto && !empty {
        return false;
    }
    if matches!(style.display, Display::Flex | Display::InlineFlex)
        && !is_inline_row(builder, element, styled)
    {
        return false;
    }
    // Block boxes are blockified flex items: on a line they lose their borders and padding,
    // so only plain ones qualify.
    if is_block_level(style)
        && !matches!(style.display, Display::Flex | Display::InlineFlex)
        && (style.border.iter().any(Border::is_visible)
            || (0..4).any(|side| !style.padding[side].is_zero()))
    {
        return false;
    }
    !element.descendent_elements().skip(1).any(|descendant| {
        let name = descendant.value().name();
        BLOCK_TAGS.contains(&name) || matches!(name, "p" | "div")
    })
}

pub fn is_layout_row(builder: &mut Builder<'_>, element: ElementRef<'_>, styled: &Styled) -> bool {
    if is_inline_row(builder, element, styled) {
        return false;
    }
    let style = &styled.style;
    let row = match style.display {
        Display::Flex | Display::InlineFlex => matches!(
            style.flex_direction,
            FlexDirection::Row | FlexDirection::RowReverse
        ),
        Display::Grid | Display::InlineGrid => {
            grid_tracks(style).is_some_and(|tracks| tracks.len() > 1)
        }
        _ => false,
    };
    let _ = builder;
    row && element
        .children()
        .filter(|child| match child.value() {
            Node::Element(_) => true,
            Node::Text(text) => !text.trim().is_empty(),
            _ => false,
        })
        .count()
        > 1
}

/// A flex or grid row in the flow.
pub fn layout(builder: &mut Builder<'_>, element: ElementRef<'_>, styled: Styled) {
    let style = styled.style.clone();
    if style.has_box_decoration() || (0..4).any(|side| !style.padding[side].is_zero()) {
        return framed(builder, element, styled);
    }
    builder.flush();
    let basis = builder.top().width;
    builder.break_before(&style);
    builder.add_margin(style.margin[0], &style, basis);
    let (margin_left, margin_right) = builder.box_margins(&style, basis);
    let width = (basis as f32 - margin_left - margin_right).round() as i32;

    let start = builder.flow().blocks.len();
    let mut table = layout_table(builder, element, &styled, width);
    table.props.indent = builder.top().indent_left + margin_left.round() as i32;
    builder.push_table(table);
    builder.add_margin(style.margin[2], &style, basis);
    builder.break_after(&style, start);
}

/// One item of a flex or grid container.
struct Item<'d> {
    element: Option<ElementRef<'d>>,
    /// The text of an anonymous item: text directly in the container.
    text: Option<&'d str>,
    styled: Styled,
    span: usize,
    start: Option<usize>,
}

#[derive(Debug, Clone, Copy)]
enum Track {
    Fixed(f32),
    Fraction(f32),
    Auto,
}

/// The paragraphs of `blocks`, those of nested tables included: a rough measure of height.
fn lines(blocks: &[Block]) -> usize {
    blocks
        .iter()
        .map(|block| match block {
            Block::Paragraph(_) => 1,
            Block::Table(table) => table
                .rows
                .iter()
                .map(|row| {
                    row.cells
                        .iter()
                        .map(|cell| lines(&cell.blocks))
                        .max()
                        .unwrap_or(0)
                })
                .sum(),
        })
        .sum()
}

/// A borderless table laying out the items of a flex or grid container `width` twips wide.
pub fn layout_table(
    builder: &mut Builder<'_>,
    element: ElementRef<'_>,
    styled: &Styled,
    width: i32,
) -> Table {
    let style = &styled.style;
    let mut items = Vec::new();
    for child in element.children() {
        match child.value() {
            Node::Element(_) => {
                let Some(child) = ElementRef::wrap(child) else {
                    continue;
                };
                let child_styled = builder.styler.style(child, styled, false);
                if child_styled.style.display == Display::None {
                    continue;
                }
                let (start, span) = grid_placement(&child_styled.style);
                items.push(Item {
                    element: Some(child),
                    text: None,
                    styled: child_styled,
                    span,
                    start,
                });
            }
            Node::Text(text) if !text.trim().is_empty() => {
                // An anonymous item, styled by inheritance from the container only.
                let mut anonymous = builder.styler.style_anonymous(styled);
                anonymous.style.display = Display::Block;
                items.push(Item {
                    element: None,
                    text: Some(text),
                    styled: anonymous,
                    span: 1,
                    start: None,
                });
            }
            _ => {}
        }
    }
    if matches!(style.display, Display::Flex | Display::InlineFlex) {
        items.sort_by_key(|item| item.styled.style.order);
        if style.flex_direction == FlexDirection::RowReverse {
            items.reverse();
        }
    }

    let column_gap = builder.length(style.column_gap, style, width);
    let row_gap = builder.length(style.row_gap, style, width);

    let is_grid = matches!(style.display, Display::Grid | Display::InlineGrid);
    let (tracks, rows): (Vec<f32>, Vec<Vec<(usize, Item<'_>)>>) = if is_grid {
        grid_rows(builder, style, items, width as f32, column_gap)
    } else {
        flex_row(builder, style, items, width as f32, column_gap)
    };
    // Flex rows carry their gaps as tracks already.
    let column_gap = if is_grid { column_gap } else { 0.0 };

    // Gaps become spacer columns between tracks; items spanning tracks span them too.
    let mut grid = Vec::new();
    let mut track_to_column = Vec::new();
    for (index, track) in tracks.iter().enumerate() {
        if index > 0 && column_gap >= 1.0 {
            grid.push(column_gap.round() as i32);
        }
        track_to_column.push(grid.len());
        grid.push(track.round().max(TWIPS_PER_PX * 2.0) as i32);
    }
    let columns = grid.len();

    let align_default = style.align_items;
    let mut out_rows = Vec::new();
    for (row_index, row) in rows.into_iter().enumerate() {
        if row_index > 0 && row_gap >= 1.0 {
            out_rows.push(spacer_row(&grid, row_gap.round() as i32));
        }
        let mut cells: Vec<Cell> = Vec::new();
        let mut next_column = 0;
        for (track, item) in row {
            let first = track_to_column[track];
            let last_track = (track + item.span).min(tracks.len()) - 1;
            let last = track_to_column[last_track];
            while next_column < first {
                cells.push(empty_cell(grid[next_column]));
                next_column += 1;
            }
            let cell_width: i32 = grid[first..=last].iter().sum();
            cells.push(item_cell(builder, item, cell_width, align_default));
            next_column = last + 1;
        }
        while next_column < columns {
            cells.push(empty_cell(grid[next_column]));
            next_column += 1;
        }
        out_rows.push(Row {
            cells,
            ..Row::default()
        });
    }

    let total: i32 = grid.iter().sum();
    Table {
        props: TableProps {
            width: total,
            ..TableProps::default()
        },
        grid,
        rows: out_rows,
    }
}

fn spacer_row(grid: &[i32], height: i32) -> Row {
    let cells = grid
        .iter()
        .map(|width| {
            let mut paragraph = Paragraph::default();
            paragraph.props.mark.size = 2;
            paragraph.props.line = Some(LineSpacing::Exact(height.max(20)));
            Cell {
                width: *width,
                span: 1,
                blocks: vec![Block::Paragraph(paragraph)],
                ..Cell::default()
            }
        })
        .collect();
    Row {
        cells,
        ..Row::default()
    }
}

fn item_cell(
    builder: &mut Builder<'_>,
    item: Item<'_>,
    width: i32,
    align_default: Alignment,
) -> Cell {
    let style = &item.styled.style;
    let context = builder.top().clone();
    let opacity = context.opacity * style.opacity;
    let shading = (!style.background_color.is_transparent()).then(|| {
        style
            .background_color
            .with_alpha(opacity)
            .over(context.backdrop)
    });
    let behind = shading.unwrap_or(context.backdrop);
    let mut borders = [None; 4];
    for (side, border) in borders.iter_mut().enumerate() {
        *border = border_line(&style.border[side], style, opacity, behind);
    }
    let mut margin = [0; 4];
    for (side, value) in margin.iter_mut().enumerate() {
        *value = builder.length(style.padding[side], style, width).round() as i32;
    }
    let edges = builder.edge(style, 1, width) + builder.edge(style, 3, width);
    let content_width = ((width as f32 - edges).round() as i32).max(TWIPS_PER_PX as i32 * 4);
    let mut blocks = match (item.element, item.text) {
        (Some(element), _) if is_replaced(element) => {
            // The item is the picture or control itself, not a box around content.
            let styled = item.styled.clone();
            builder.flow_in(&item.styled, content_width, behind, |builder, inline| {
                builder.styled_element(element, styled, inline)
            })
        }
        (Some(element), _) => {
            if is_block_level(style) || style.display.is_inline_level() {
                let layout = is_layout_row(builder, element, &item.styled);
                builder.cell_flow(element, &item.styled, content_width, behind, layout)
            } else {
                Vec::new()
            }
        }
        (None, Some(text)) => {
            builder.flow_in(&item.styled, content_width, behind, |builder, inline| {
                builder.text(text.trim(), &item.styled.style, inline)
            })
        }
        (None, None) => Vec::new(),
    };
    if !matches!(blocks.last(), Some(Block::Paragraph(_))) {
        let mut paragraph = Paragraph::default();
        paragraph.props.mark.size = 2;
        blocks.push(Block::Paragraph(paragraph));
    }
    let alignment = if style.align_self == Alignment::Normal {
        align_default
    } else {
        style.align_self
    };
    Cell {
        width,
        span: 1,
        borders,
        shading,
        margin,
        align: match alignment {
            Alignment::Center => CellAlign::Center,
            Alignment::End => CellAlign::Bottom,
            _ => CellAlign::Top,
        },
        blocks,
        ..Cell::default()
    }
}

/// Flex items on one line (or several when wrapping): basis, then grow or shrink, CSS-like.
fn flex_row<'d>(
    builder: &mut Builder<'_>,
    style: &ComputedStyle,
    items: Vec<Item<'d>>,
    width: f32,
    gap: f32,
) -> (Vec<f32>, Vec<Vec<(usize, Item<'d>)>>) {
    let mut bases = Vec::with_capacity(items.len());
    let mut minimums = Vec::with_capacity(items.len());
    for item in &items {
        let item_style = &item.styled.style;
        let edges =
            builder.edge(item_style, 1, width as i32) + builder.edge(item_style, 3, width as i32);
        let margins = builder
            .length_auto(item_style.margin[1], item_style, width as i32)
            .unwrap_or(0.0)
            + builder
                .length_auto(item_style.margin[3], item_style, width as i32)
                .unwrap_or(0.0);
        let (min, max) = item
            .element
            .map(|element| measure(builder, element, &item.styled))
            .unwrap_or((0.0, 0.0));
        let declared = match item_style.flex_basis {
            LengthPctAuto::Length(length) => Some(builder.length(length, item_style, width as i32)),
            LengthPctAuto::Auto => builder.length_auto(item_style.width, item_style, width as i32),
        };
        let content = |value: f32| {
            if item_style.border_box {
                value
            } else {
                value + edges
            }
        };
        bases.push(declared.map(content).unwrap_or(max + edges) + margins);
        minimums.push(min + edges + margins);
    }

    let count = items.len();
    let gaps = gap * count.saturating_sub(1) as f32;
    let total: f32 = bases.iter().sum::<f32>() + gaps;
    let mut sizes = bases.clone();
    let free = width - total;
    if free > 0.0 {
        let grow: f32 = items.iter().map(|item| item.styled.style.flex_grow).sum();
        if grow > 0.0 {
            for (index, item) in items.iter().enumerate() {
                sizes[index] += free * item.styled.style.flex_grow / grow;
            }
        }
    } else if free < 0.0 {
        let weights: Vec<f32> = items
            .iter()
            .zip(&bases)
            .map(|(item, basis)| item.styled.style.flex_shrink * basis)
            .collect();
        let weight_total: f32 = weights.iter().sum::<f32>().max(1.0);
        for index in 0..count {
            sizes[index] = (sizes[index] + free * weights[index] / weight_total)
                .max(minimums[index].min(width / count as f32));
        }
    }

    // Remaining space goes where `justify-content` puts it, as empty tracks.
    let used: f32 = sizes.iter().sum::<f32>() + gaps;
    let remaining = (width - used).max(0.0);
    let mut tracks = Vec::new();
    let mut placed = Vec::new();
    let spacer = |tracks: &mut Vec<f32>, size: f32| {
        if size >= TWIPS_PER_PX {
            tracks.push(size);
        }
    };
    let (before, between, after) = match style.justify_content {
        Alignment::End => (remaining, 0.0, 0.0),
        Alignment::Center => (remaining / 2.0, 0.0, remaining / 2.0),
        Alignment::SpaceBetween if count > 1 => (0.0, remaining / (count - 1) as f32, 0.0),
        Alignment::SpaceAround => (
            remaining / count as f32 / 2.0,
            remaining / count as f32,
            remaining / count as f32 / 2.0,
        ),
        Alignment::SpaceEvenly => {
            let share = remaining / (count + 1) as f32;
            (share, share, share)
        }
        _ => (0.0, 0.0, remaining),
    };
    spacer(&mut tracks, before);
    for (index, item) in items.into_iter().enumerate() {
        if index > 0 {
            spacer(&mut tracks, between + gap);
        }
        placed.push((tracks.len(), item));
        tracks.push(sizes[index]);
    }
    spacer(&mut tracks, after);
    (tracks, vec![placed])
}

fn grid_rows<'d>(
    builder: &mut Builder<'_>,
    style: &ComputedStyle,
    items: Vec<Item<'d>>,
    width: f32,
    gap: f32,
) -> (Vec<f32>, Vec<Vec<(usize, Item<'d>)>>) {
    let definitions = grid_tracks(style).unwrap_or_else(|| vec![Track::Auto]);
    let context = LengthContext {
        font_size: style.font_size,
        root_font_size: 16.0,
        viewport: builder.styler.viewport(),
    };
    let _ = context;
    let count = definitions.len();

    // Auto placement, row by row.
    let mut rows: Vec<Vec<(usize, Item<'d>)>> = Vec::new();
    let mut row: Vec<(usize, Item<'d>)> = Vec::new();
    let mut column = 0;
    for mut item in items {
        item.span = item.span.clamp(1, count);
        if let Some(start) = item.start {
            let start = start.min(count - 1);
            if start < column {
                rows.push(std::mem::take(&mut row));
            }
            column = start;
        }
        if column + item.span > count {
            rows.push(std::mem::take(&mut row));
            column = 0;
        }
        let span = item.span;
        row.push((column, item));
        column += span;
        if column >= count {
            rows.push(std::mem::take(&mut row));
            column = 0;
        }
    }
    if !row.is_empty() {
        rows.push(row);
    }

    // Track sizes: fixed first, auto from content, fractions share what is left.
    let gaps = gap * count.saturating_sub(1) as f32;
    let mut sizes = vec![0.0; count];
    let mut fractions = 0.0;
    for (index, track) in definitions.iter().enumerate() {
        match track {
            Track::Fixed(size) => sizes[index] = *size,
            Track::Fraction(fraction) => fractions += fraction,
            Track::Auto => {
                let mut widest: f32 = TWIPS_PER_PX * 10.0;
                for (column, item) in rows.iter().flatten() {
                    if *column == index && item.span == 1 {
                        let item_style = &item.styled.style;
                        let edges = builder.edge(item_style, 1, width as i32)
                            + builder.edge(item_style, 3, width as i32);
                        let (_, max) = item
                            .element
                            .map(|element| measure(builder, element, &item.styled))
                            .unwrap_or((0.0, 0.0));
                        widest = widest.max(max + edges);
                    }
                }
                sizes[index] = widest;
            }
        }
    }
    let fixed: f32 = sizes.iter().sum();
    let free = (width - gaps - fixed).max(0.0);
    if fractions > 0.0 {
        for (index, track) in definitions.iter().enumerate() {
            if let Track::Fraction(fraction) = track {
                sizes[index] = free * fraction / fractions;
            }
        }
    } else if fixed + gaps > width {
        let scale = (width - gaps).max(1.0) / fixed.max(1.0);
        sizes.iter_mut().for_each(|size| *size *= scale);
    }
    (sizes, rows)
}

/// `grid-template-columns` as tracks; `repeat()` and `minmax()` included.
fn grid_tracks(style: &ComputedStyle) -> Option<Vec<Track>> {
    let template = style.grid_template_columns.as_deref()?;
    let context = LengthContext {
        font_size: style.font_size,
        root_font_size: 16.0,
        viewport: (720.0, 1000.0),
    };
    let mut tracks = Vec::new();
    for word in split_top_level(template) {
        if word.starts_with('[') {
            continue;
        }
        if let Some(arguments) = word
            .strip_prefix("repeat(")
            .and_then(|rest| rest.strip_suffix(')'))
        {
            let parts = values::split_commas(arguments);
            let (count, track) = (parts.first()?.trim(), parts.get(1)?.trim());
            let track = track_of(track, &context, style.zoom);
            let count = match count {
                "auto-fill" | "auto-fit" => {
                    // As many tracks as fit at their minimum: the minimum of `minmax(12rem, 1fr)`.
                    let minimum = parts
                        .get(1)
                        .and_then(|track| track.trim().strip_prefix("minmax("))
                        .and_then(|rest| rest.split(',').next())
                        .and_then(|min| values::length(min.trim(), &context))
                        .unwrap_or(200.0)
                        * TWIPS_PER_PX
                        * style.zoom;
                    ((9600.0 / minimum.max(1.0)).floor() as usize).clamp(1, 12)
                }
                count => count.parse::<usize>().ok()?.clamp(1, 64),
            };
            tracks.extend(std::iter::repeat_n(track, count));
        } else {
            tracks.push(track_of(word, &context, style.zoom));
        }
    }
    (!tracks.is_empty()).then_some(tracks)
}

fn track_of(text: &str, context: &LengthContext, zoom: f32) -> Track {
    let text = text.trim();
    if let Some(arguments) = text
        .strip_prefix("minmax(")
        .and_then(|rest| rest.strip_suffix(')'))
    {
        let max = arguments.split(',').nth(1).unwrap_or("auto").trim();
        return track_of(max, context, zoom);
    }
    if let Some(fraction) = text
        .strip_suffix("fr")
        .and_then(|number| number.trim().parse::<f32>().ok())
    {
        return Track::Fraction(fraction.max(0.0));
    }
    match values::length(text, context) {
        Some(px) => Track::Fixed(px * TWIPS_PER_PX * zoom),
        None => Track::Auto,
    }
}

/// `grid-column`: a start line and a span.
fn grid_placement(style: &ComputedStyle) -> (Option<usize>, usize) {
    let parse_span = |value: &str| {
        value
            .strip_prefix("span")
            .and_then(|count| count.trim().parse::<usize>().ok())
    };
    let start = style.grid_column_start.as_deref();
    let end = style.grid_column_end.as_deref();
    let mut span = 1;
    let mut line = None;
    if let Some(start) = start {
        if let Some(count) = parse_span(start) {
            span = count;
        } else if let Ok(number) = start.trim().parse::<i32>()
            && number > 0
        {
            line = Some(number as usize - 1);
        }
    }
    if let Some(end) = end {
        if let Some(count) = parse_span(end) {
            span = count;
        } else if let (Some(start), Ok(number)) = (line, end.trim().parse::<i32>())
            && number as usize > start + 1
        {
            span = number as usize - 1 - start;
        }
    }
    (line, span.max(1))
}
