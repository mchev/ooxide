//! Blocks and inline content as WordprocessingML, in the element order the schema requires.

use super::styles::{StyleSet, push_fonts};
use super::xml::push_escaped;
use crate::model::*;
use crate::values::Rgba;
use std::fmt::Write;

pub const NAMESPACES: &str = concat!(
    r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" "#,
    r#"xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" "#,
    r#"xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" "#,
    r#"xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" "#,
    r#"xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture""#,
);

pub struct Writer<'a> {
    pub out: String,
    pub styles: &'a StyleSet,
    pub document: &'a Document,
    /// Drawing ids must be unique in the document.
    pub drawing: u32,
}

impl Writer<'_> {
    pub fn blocks(&mut self, blocks: &[Block]) {
        for block in blocks {
            match block {
                Block::Paragraph(paragraph) => self.paragraph(paragraph),
                Block::Table(table) => self.table(table),
            }
        }
    }

    fn paragraph(&mut self, paragraph: &Paragraph) {
        let props = &paragraph.props;
        let base = self.styles.base(props.style.as_deref()).clone();
        self.out.push_str("<w:p>");
        // Empty paragraphs, such as spacers, have nothing to hyphenate.
        let suppress_hyphens =
            self.document.hyphenation && !props.hyphenate && !paragraph.content.is_empty();
        self.paragraph_props(props, &base, suppress_hyphens);
        for inline in &paragraph.content {
            self.inline(inline, &base);
        }
        self.out.push_str("</w:p>");
    }

    fn paragraph_props(&mut self, props: &ParagraphProps, base: &RunProps, suppress_hyphens: bool) {
        let out = &mut self.out;
        out.push_str("<w:pPr>");
        if let Some(style) = &props.style {
            out.push_str(r#"<w:pStyle w:val=""#);
            push_escaped(out, style);
            out.push_str(r#""/>"#);
        }
        if props.keep_next {
            out.push_str("<w:keepNext/>");
        }
        if props.keep_lines {
            out.push_str("<w:keepLines/>");
        }
        if props.page_break_before {
            out.push_str("<w:pageBreakBefore/>");
        }
        if props.allow_widows {
            out.push_str(r#"<w:widowControl w:val="0"/>"#);
        }
        if let Some((list, level)) = props.numbering {
            let _ = write!(
                out,
                r#"<w:numPr><w:ilvl w:val="{level}"/><w:numId w:val="{}"/></w:numPr>"#,
                list + 1
            );
        }
        if props.borders.iter().any(Option::is_some) {
            out.push_str("<w:pBdr>");
            for (index, name) in [(0, "top"), (3, "left"), (2, "bottom"), (1, "right")] {
                if let Some(border) = &props.borders[index] {
                    border_element(out, name, border);
                }
            }
            out.push_str("</w:pBdr>");
        }
        if let Some(shading) = props.shading {
            shading_element(out, shading);
        }
        if !props.right_tabs.is_empty() {
            out.push_str("<w:tabs>");
            for tab in &props.right_tabs {
                let leader = match tab.leader {
                    Leader::None => "",
                    Leader::Dot => r#" w:leader="dot""#,
                    Leader::Underscore => r#" w:leader="underscore""#,
                };
                let _ = write!(
                    out,
                    r#"<w:tab w:val="right"{leader} w:pos="{}"/>"#,
                    tab.position
                );
            }
            out.push_str("</w:tabs>");
        }
        if suppress_hyphens {
            out.push_str("<w:suppressAutoHyphens/>");
        }
        if props.rtl {
            out.push_str("<w:bidi/>");
        }
        let explicit = self.document.word_paragraphs;
        if explicit || props.spacing_before != 0 || props.spacing_after != 0 || props.line.is_some()
        {
            let _ = write!(
                out,
                r#"<w:spacing w:before="{}" w:after="{}""#,
                props.spacing_before.max(0),
                props.spacing_after.max(0)
            );
            match props.line {
                Some(LineSpacing::Auto(line)) => {
                    let _ = write!(out, r#" w:line="{line}" w:lineRule="auto""#);
                }
                Some(LineSpacing::Exact(line)) => {
                    let _ = write!(out, r#" w:line="{line}" w:lineRule="exact""#);
                }
                None if explicit => out.push_str(r#" w:line="240" w:lineRule="auto""#),
                None => {}
            }
            out.push_str("/>");
        }
        let hanging = props
            .numbering
            .and_then(|(list, level)| {
                self.document
                    .lists
                    .get(list as usize)?
                    .levels
                    .get(level as usize)
            })
            .map(|level| level.hanging);
        if explicit
            || props.indent_left != 0
            || props.indent_right != 0
            || props.indent_first != 0
            || hanging.is_some()
        {
            let _ = write!(
                out,
                r#"<w:ind w:left="{}" w:right="{}""#,
                props.indent_left, props.indent_right
            );
            match hanging {
                Some(hanging) => {
                    let _ = write!(out, r#" w:hanging="{hanging}""#);
                }
                None if props.indent_first > 0 => {
                    let _ = write!(out, r#" w:firstLine="{}""#, props.indent_first);
                }
                None if props.indent_first < 0 => {
                    let _ = write!(out, r#" w:hanging="{}""#, -props.indent_first);
                }
                None if explicit => out.push_str(r#" w:firstLine="0""#),
                None => {}
            }
            out.push_str("/>");
        }
        match props.align {
            Justification::Left if explicit => out.push_str(r#"<w:jc w:val="left"/>"#),
            Justification::Left => {}
            Justification::Center => out.push_str(r#"<w:jc w:val="center"/>"#),
            Justification::Right => out.push_str(r#"<w:jc w:val="right"/>"#),
            Justification::Both => out.push_str(r#"<w:jc w:val="both"/>"#),
        }
        if props.style.is_none()
            && let Some(level) = props.outline_level
        {
            let _ = write!(out, r#"<w:outlineLvl w:val="{level}"/>"#);
        }
        if props.mark.size > 0 {
            write_run_props(out, &props.mark, base);
        }
        out.push_str("</w:pPr>");
    }

    fn inline(&mut self, inline: &Inline, base: &RunProps) {
        match inline {
            Inline::Run(run) => {
                if run.text.is_empty() {
                    return;
                }
                self.out.push_str("<w:r>");
                write_run_props(&mut self.out, &run.props, base);
                push_text(&mut self.out, &run.text);
                self.out.push_str("</w:r>");
            }
            Inline::Break(props) => {
                self.out.push_str("<w:r>");
                write_run_props(&mut self.out, props, base);
                self.out.push_str("<w:br/></w:r>");
            }
            Inline::Tab(props) => {
                self.out.push_str("<w:r>");
                write_run_props(&mut self.out, props, base);
                self.out.push_str("<w:tab/></w:r>");
            }
            Inline::Field {
                field,
                result,
                props,
            } => {
                let instruction = match field {
                    Field::Page => "PAGE".to_string(),
                    Field::PageCount => "NUMPAGES".to_string(),
                    Field::PageReference(name) => format!("PAGEREF {name} \\h"),
                    Field::TextReference(name) => format!("REF {name} \\h"),
                    Field::StyleReference { style, last } => {
                        let switch = if *last { " \\l" } else { "" };
                        format!("STYLEREF \"{style}\"{switch}")
                    }
                };
                self.field_begin(&instruction, props, base);
                self.out.push_str("<w:r>");
                write_run_props(&mut self.out, props, base);
                push_text(&mut self.out, result);
                self.out.push_str("</w:r>");
                self.field_end(props, base);
            }
            Inline::FieldStart(instruction) => self.field_begin(instruction, base, base),
            Inline::FieldEnd => self.field_end(base, base),
            // Resolved by the builder.
            Inline::Reference { .. } => {}
            Inline::BookmarkStart(bookmark) => {
                let _ = write!(
                    self.out,
                    r#"<w:bookmarkStart w:id="{}" w:name=""#,
                    bookmark.id
                );
                push_escaped(&mut self.out, &bookmark.name);
                self.out.push_str(r#""/>"#);
            }
            Inline::BookmarkEnd(id) => {
                let _ = write!(self.out, r#"<w:bookmarkEnd w:id="{id}"/>"#);
            }
            Inline::Link { target, content } => {
                match target {
                    LinkTarget::External(index) => {
                        let _ = write!(self.out, r#"<w:hyperlink r:id="rIdL{index}">"#);
                    }
                    LinkTarget::Bookmark(name) => {
                        self.out.push_str(r#"<w:hyperlink w:anchor=""#);
                        push_escaped(&mut self.out, name);
                        self.out.push_str(r#"">"#);
                    }
                }
                for inline in content {
                    self.inline(inline, base);
                }
                self.out.push_str("</w:hyperlink>");
            }
            Inline::Image(drawing) => self.drawing(drawing),
        }
    }

    /// The start of a complex field, up to its result. Every part carries the run properties,
    /// which consumers honor more consistently than those of a simple field.
    fn field_begin(&mut self, instruction: &str, props: &RunProps, base: &RunProps) {
        self.field_part(r#"<w:fldChar w:fldCharType="begin"/>"#, props, base);
        let mut text = String::from(r#"<w:instrText xml:space="preserve"> "#);
        push_escaped(&mut text, instruction);
        text.push_str(" </w:instrText>");
        self.field_part(&text, props, base);
        self.field_part(r#"<w:fldChar w:fldCharType="separate"/>"#, props, base);
    }

    fn field_end(&mut self, props: &RunProps, base: &RunProps) {
        self.field_part(r#"<w:fldChar w:fldCharType="end"/>"#, props, base);
    }

    fn field_part(&mut self, content: &str, props: &RunProps, base: &RunProps) {
        self.out.push_str("<w:r>");
        write_run_props(&mut self.out, props, base);
        self.out.push_str(content);
        self.out.push_str("</w:r>");
    }

    fn drawing(&mut self, drawing: &Drawing) {
        self.drawing += 1;
        let id = self.drawing;
        let Some(image) = self.document.images.get(drawing.image as usize) else {
            return;
        };
        let (width, height) = (drawing.width, drawing.height);
        let out = &mut self.out;
        out.push_str("<w:r><w:drawing>");
        match drawing.float {
            None => out.push_str(r#"<wp:inline distT="0" distB="0" distL="0" distR="0">"#),
            Some(side) => {
                let _ = write!(
                    out,
                    r#"<wp:anchor distT="0" distB="0" distL="114300" distR="114300" simplePos="0" relativeHeight="{id}" behindDoc="0" locked="0" layoutInCell="1" allowOverlap="1"><wp:simplePos x="0" y="0"/><wp:positionH relativeFrom="column"><wp:align>{}</wp:align></wp:positionH><wp:positionV relativeFrom="paragraph"><wp:posOffset>0</wp:posOffset></wp:positionV>"#,
                    if side == FloatSide::Left {
                        "left"
                    } else {
                        "right"
                    }
                );
            }
        }
        let _ = write!(
            out,
            r#"<wp:extent cx="{width}" cy="{height}"/><wp:effectExtent l="0" t="0" r="0" b="0"/>"#
        );
        if drawing.float.is_some() {
            out.push_str(r#"<wp:wrapSquare wrapText="bothSides"/>"#);
        }
        let _ = write!(out, r#"<wp:docPr id="{id}" name="Picture {id}" descr=""#);
        push_escaped(out, &drawing.description);
        let _ = write!(
            out,
            concat!(
                r#""/><wp:cNvGraphicFramePr><a:graphicFrameLocks noChangeAspect="1"/></wp:cNvGraphicFramePr>"#,
                r#"<a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic>"#,
                r#"<pic:nvPicPr><pic:cNvPr id="{id}" name="image{index}.{extension}"/><pic:cNvPicPr/></pic:nvPicPr>"#,
                r#"<pic:blipFill><a:blip r:embed="rIdI{index}">"#,
            ),
            id = id,
            index = drawing.image,
            extension = image.extension,
        );
        if let Some(vector) = drawing.vector {
            let _ = write!(
                out,
                r#"<a:extLst><a:ext uri="{{96DAC541-7B7A-43D3-8B79-37D633B846F1}}"><asvg:svgBlip xmlns:asvg="http://schemas.microsoft.com/office/drawing/2016/SVG/main" r:embed="rIdI{vector}"/></a:ext></a:extLst>"#
            );
        }
        let _ = write!(
            out,
            concat!(
                r#"</a:blip><a:stretch><a:fillRect/></a:stretch></pic:blipFill>"#,
                r#"<pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{width}" cy="{height}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></pic:spPr>"#,
                r#"</pic:pic></a:graphicData></a:graphic>"#,
            ),
            width = width,
            height = height,
        );
        out.push_str(if drawing.float.is_some() {
            "</wp:anchor>"
        } else {
            "</wp:inline>"
        });
        out.push_str("</w:drawing></w:r>");
    }

    fn table(&mut self, table: &Table) {
        let props = &table.props;
        let out = &mut self.out;
        let _ = write!(
            out,
            r#"<w:tbl><w:tblPr><w:tblW w:w="{}" w:type="dxa"/>"#,
            props.width
        );
        match props.align {
            Justification::Center => out.push_str(r#"<w:jc w:val="center"/>"#),
            Justification::Right => out.push_str(r#"<w:jc w:val="right"/>"#),
            _ => {}
        }
        if props.cell_spacing > 0 {
            let _ = write!(
                out,
                r#"<w:tblCellSpacing w:w="{}" w:type="dxa"/>"#,
                props.cell_spacing
            );
        }
        if props.align == Justification::Left {
            let _ = write!(out, r#"<w:tblInd w:w="{}" w:type="dxa"/>"#, props.indent);
        }
        let [top, right, bottom, left] = props.cell_margin;
        let _ = write!(
            out,
            r#"<w:tblLayout w:type="fixed"/><w:tblCellMar><w:top w:w="{top}" w:type="dxa"/><w:left w:w="{left}" w:type="dxa"/><w:bottom w:w="{bottom}" w:type="dxa"/><w:right w:w="{right}" w:type="dxa"/></w:tblCellMar><w:tblLook w:val="0000" w:firstRow="0" w:lastRow="0" w:firstColumn="0" w:lastColumn="0" w:noHBand="1" w:noVBand="1"/></w:tblPr><w:tblGrid>"#
        );
        for column in &table.grid {
            let _ = write!(out, r#"<w:gridCol w:w="{column}"/>"#);
        }
        out.push_str("</w:tblGrid>");

        for row in &table.rows {
            self.out.push_str("<w:tr>");
            if row.cant_split || row.height.is_some() || row.header {
                self.out.push_str("<w:trPr>");
                if row.cant_split {
                    self.out.push_str("<w:cantSplit/>");
                }
                if let Some(height) = row.height {
                    let rule = if row.exact_height { "exact" } else { "atLeast" };
                    let _ = write!(
                        self.out,
                        r#"<w:trHeight w:val="{}" w:hRule="{rule}"/>"#,
                        height.max(0)
                    );
                }
                if row.header {
                    self.out.push_str("<w:tblHeader/>");
                }
                self.out.push_str("</w:trPr>");
            }
            for cell in &row.cells {
                self.cell(cell);
            }
            self.out.push_str("</w:tr>");
        }
        self.out.push_str("</w:tbl>");
    }

    fn cell(&mut self, cell: &Cell) {
        let out = &mut self.out;
        let _ = write!(
            out,
            r#"<w:tc><w:tcPr><w:tcW w:w="{}" w:type="dxa"/>"#,
            cell.width
        );
        if cell.span > 1 {
            let _ = write!(out, r#"<w:gridSpan w:val="{}"/>"#, cell.span);
        }
        match cell.merge {
            VerticalMerge::Restart => out.push_str(r#"<w:vMerge w:val="restart"/>"#),
            VerticalMerge::Continue => out.push_str("<w:vMerge/>"),
            VerticalMerge::None => {}
        }
        out.push_str("<w:tcBorders>");
        for (index, name) in [(0, "top"), (3, "left"), (2, "bottom"), (1, "right")] {
            match &cell.borders[index] {
                Some(border) => border_element(out, name, border),
                None => {
                    let _ = write!(out, r#"<w:{name} w:val="nil"/>"#);
                }
            }
        }
        out.push_str("</w:tcBorders>");
        if let Some(shading) = cell.shading {
            shading_element(out, shading);
        }
        if cell.no_wrap {
            out.push_str("<w:noWrap/>");
        }
        let [top, right, bottom, left] = cell.margin;
        let _ = write!(
            out,
            r#"<w:tcMar><w:top w:w="{top}" w:type="dxa"/><w:left w:w="{left}" w:type="dxa"/><w:bottom w:w="{bottom}" w:type="dxa"/><w:right w:w="{right}" w:type="dxa"/></w:tcMar>"#
        );
        match cell.align {
            CellAlign::Center => out.push_str(r#"<w:vAlign w:val="center"/>"#),
            CellAlign::Bottom => out.push_str(r#"<w:vAlign w:val="bottom"/>"#),
            CellAlign::Top => {}
        }
        out.push_str("</w:tcPr>");
        if cell.blocks.is_empty() {
            self.out.push_str("<w:p/>");
        } else {
            self.blocks(&cell.blocks);
        }
        self.out.push_str("</w:tc>");
    }
}

/// The text of a run; soft hyphens (U+00AD) are Word's optional hyphen element.
fn push_text(out: &mut String, text: &str) {
    for (index, part) in text.split('\u{ad}').enumerate() {
        if index > 0 {
            out.push_str("<w:softHyphen/>");
        }
        if !part.is_empty() {
            out.push_str(r#"<w:t xml:space="preserve">"#);
            push_escaped(out, part);
            out.push_str("</w:t>");
        }
    }
}

fn border_element(out: &mut String, name: &str, border: &BorderLine) {
    let kind = match border.kind {
        BorderKind::Single => "single",
        BorderKind::Dashed => "dashed",
        BorderKind::Dotted => "dotted",
        BorderKind::Double => "double",
        BorderKind::Groove => "threeDEngrave",
        BorderKind::Ridge => "threeDEmboss",
        BorderKind::Inset => "inset",
        BorderKind::Outset => "outset",
    };
    let _ = write!(
        out,
        r#"<w:{name} w:val="{kind}" w:sz="{}" w:space="{}" w:color="{}"/>"#,
        border.size,
        border.space,
        border.color.hex()
    );
}

fn shading_element(out: &mut String, color: Rgba) {
    let _ = write!(
        out,
        r#"<w:shd w:val="clear" w:color="auto" w:fill="{}"/>"#,
        color.hex()
    );
}

/// Run properties that differ from `base`, the paragraph style's.
pub fn write_run_props(out: &mut String, props: &RunProps, base: &RunProps) {
    let start = out.len();
    out.push_str("<w:rPr>");
    let opened = out.len();

    let font = props.font.as_ref().filter(|_| props.font != base.font);
    match (font, props.east_asia) {
        (Some(font), east_asia) => push_fonts(out, font, east_asia.map(EastAsia::font)),
        (None, Some(east_asia)) => {
            let _ = write!(
                out,
                r#"<w:rFonts w:hint="eastAsia" w:eastAsia="{}"/>"#,
                east_asia.font()
            );
        }
        (None, None) => {}
    }
    flag(out, "b", props.bold, base.bold);
    flag(out, "bCs", props.bold, base.bold);
    flag(out, "i", props.italic, base.italic);
    flag(out, "iCs", props.italic, base.italic);
    flag(out, "caps", props.caps, base.caps);
    flag(out, "smallCaps", props.small_caps, base.small_caps);
    flag(out, "strike", props.strike, base.strike);
    if let Some(color) = props.color
        && Some(color) != base.color
    {
        let _ = write!(out, r#"<w:color w:val="{}"/>"#, color.hex());
    }
    if props.spacing != 0 {
        let _ = write!(out, r#"<w:spacing w:val="{}"/>"#, props.spacing);
    }
    if props.position != 0 {
        let _ = write!(out, r#"<w:position w:val="{}"/>"#, props.position);
    }
    if props.size > 0 && props.size != base.size {
        let _ = write!(
            out,
            r#"<w:sz w:val="{0}"/><w:szCs w:val="{0}"/>"#,
            props.size
        );
    }
    if props.underline != base.underline {
        let kind = match props.underline {
            Underline::None => "none",
            Underline::Single => "single",
            Underline::Double => "double",
            Underline::Dotted => "dotted",
            Underline::Dashed => "dash",
            Underline::Wavy => "wave",
        };
        let _ = write!(out, r#"<w:u w:val="{kind}""#);
        if let Some(color) = props.underline_color {
            let _ = write!(out, r#" w:color="{}""#, color.hex());
        }
        out.push_str("/>");
    }
    if let Some(shading) = props.shading {
        shading_element(out, shading);
    }
    match props.vertical {
        VerticalPosition::Superscript => out.push_str(r#"<w:vertAlign w:val="superscript"/>"#),
        VerticalPosition::Subscript => out.push_str(r#"<w:vertAlign w:val="subscript"/>"#),
        VerticalPosition::Baseline => {}
    }
    if props.rtl {
        out.push_str("<w:rtl/>");
    }

    if out.len() == opened {
        out.truncate(start);
    } else {
        out.push_str("</w:rPr>");
    }
}

fn flag(out: &mut String, name: &str, value: bool, base: bool) {
    if value != base {
        out.push_str("<w:");
        out.push_str(name);
        out.push_str(if value { "/>" } else { r#" w:val="0"/>"# });
    }
}

/// `w:sectPr` of the body.
pub fn section(out: &mut String, document: &Document) {
    let page = &document.page;
    out.push_str("<w:sectPr>");
    if document.header.is_some() {
        out.push_str(r#"<w:headerReference w:type="default" r:id="rIdHeader"/>"#);
    }
    if document.footer.is_some() {
        out.push_str(r#"<w:footerReference w:type="default" r:id="rIdFooter"/>"#);
    }
    if let Some(first) = &document.first_page {
        if first.header.is_some() {
            out.push_str(r#"<w:headerReference w:type="first" r:id="rIdHeaderFirst"/>"#);
        }
        if first.footer.is_some() {
            out.push_str(r#"<w:footerReference w:type="first" r:id="rIdFooterFirst"/>"#);
        }
    }
    let title_page = if document.first_page.is_some() {
        "<w:titlePg/>"
    } else {
        ""
    };
    let orientation = if page.width > page.height {
        r#" w:orient="landscape""#
    } else {
        ""
    };
    let [top, right, bottom, left] = page.margin;
    let _ = write!(
        out,
        r#"<w:pgSz w:w="{}" w:h="{}"{orientation}/><w:pgMar w:top="{top}" w:right="{right}" w:bottom="{bottom}" w:left="{left}" w:header="{}" w:footer="{}" w:gutter="0"/><w:cols w:space="720"/>{title_page}</w:sectPr>"#,
        page.width, page.height, page.header_distance, page.footer_distance
    );
}
