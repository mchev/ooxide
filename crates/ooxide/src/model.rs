//! The document model: what Word can represent, in Word's own units.
//!
//! Lengths are twips (1/20 pt), font sizes half-points, border widths eighths of a point.
//! The builder ([`crate::build`]) resolves CSS into this model, and the writer
//! ([`crate::ooxml`]) serializes it without further decisions.

use crate::values::Rgba;
use std::sync::Arc;

#[derive(Debug, Default)]
pub struct Document {
    pub body: Vec<Block>,
    pub page: Page,
    pub header: Option<Vec<Block>>,
    pub footer: Option<Vec<Block>>,
    /// The header and footer of the first page, when `@page :first` makes them differ.
    pub first_page: Option<FirstPage>,
    pub lists: Vec<List>,
    pub images: Vec<Image>,
    pub links: Vec<String>,
    pub title: Option<String>,
    pub language: Option<String>,
    pub metadata: Metadata,
    /// Word must update the fields when it opens the document: their results, such as the
    /// page of a cross-reference, cannot be known without laying the document out.
    pub update_fields: bool,
    /// Some text hyphenates automatically: Word turns it on for the whole document, and the
    /// paragraphs that do not hyphenate opt out.
    pub hyphenation: bool,
    /// See [`crate::Options::word_paragraphs`].
    pub word_paragraphs: bool,
}

/// What Word shows in File > Info besides the title, from the `<meta>` elements.
#[derive(Debug, Default)]
pub struct Metadata {
    pub author: Option<String>,
    pub subject: Option<String>,
    pub description: Option<String>,
    pub keywords: Option<String>,
    /// W3C date and time formats, already validated.
    pub created: Option<String>,
    pub modified: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Page {
    pub width: i32,
    pub height: i32,
    /// Top, right, bottom, left.
    pub margin: [i32; 4],
    /// Distance from the top edge to the header, and from the bottom edge to the footer.
    pub header_distance: i32,
    pub footer_distance: i32,
}

/// Blank where `None`.
#[derive(Debug, Clone, Default)]
pub struct FirstPage {
    pub header: Option<Vec<Block>>,
    pub footer: Option<Vec<Block>>,
}

impl Default for Page {
    fn default() -> Page {
        // A4, 2 cm margins.
        Page {
            width: 11906,
            height: 16838,
            margin: [1134; 4],
            header_distance: 567,
            footer_distance: 567,
        }
    }
}

impl Page {
    pub fn content_width(&self) -> i32 {
        (self.width - self.margin[1] - self.margin[3]).max(720)
    }

    pub fn content_height(&self) -> i32 {
        (self.height - self.margin[0] - self.margin[2]).max(720)
    }
}

#[derive(Debug, Clone)]
// Paragraphs are the common case: boxing them would cost an allocation each.
#[allow(clippy::large_enum_variant)]
pub enum Block {
    Paragraph(Paragraph),
    Table(Table),
}

#[derive(Debug, Clone, Default)]
pub struct Paragraph {
    pub props: ParagraphProps,
    pub content: Vec<Inline>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Justification {
    #[default]
    Left,
    Center,
    Right,
    Both,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LineSpacing {
    /// A multiple of the font's natural line height, in 240ths.
    Auto(i32),
    Exact(i32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BorderKind {
    Single,
    Dashed,
    Dotted,
    Double,
    Groove,
    Ridge,
    Inset,
    Outset,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BorderLine {
    pub kind: BorderKind,
    /// Eighths of a point.
    pub size: u32,
    pub color: Rgba,
    /// Distance from the text, in points (paragraph borders only).
    pub space: u32,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ParagraphProps {
    pub style: Option<Arc<str>>,
    /// The nesting depth of a paragraph inside a table of contents.
    pub toc_level: Option<u8>,
    pub keep_next: bool,
    pub keep_lines: bool,
    pub page_break_before: bool,
    /// Word may leave one line of the paragraph alone on a page.
    pub allow_widows: bool,
    pub hyphenate: bool,
    /// (numbering instance, level).
    pub numbering: Option<(u32, u8)>,
    /// Top, right, bottom, left.
    pub borders: [Option<BorderLine>; 4],
    pub shading: Option<Rgba>,
    pub spacing_before: i32,
    pub spacing_after: i32,
    pub line: Option<LineSpacing>,
    pub indent_left: i32,
    pub indent_right: i32,
    /// Positive for a first-line indent, negative for a hanging one.
    pub indent_first: i32,
    pub align: Justification,
    /// Right-aligned tab stops.
    pub right_tabs: Vec<TabStop>,
    pub outline_level: Option<u8>,
    pub rtl: bool,
    /// The run properties of the paragraph mark, which size an empty paragraph.
    pub mark: RunProps,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TabStop {
    /// Twips from the text column's left edge.
    pub position: i32,
    /// What fills the space before the stop.
    pub leader: Leader,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Leader {
    #[default]
    None,
    Dot,
    Underscore,
}

#[derive(Debug, Clone)]
pub enum Inline {
    Run(Run),
    Break(RunProps),
    Tab(RunProps),
    Image(Drawing),
    Link {
        target: LinkTarget,
        content: Vec<Inline>,
    },
    /// A field Word computes, with the result shown until it does.
    Field {
        field: Field,
        result: String,
        props: RunProps,
    },
    /// A cross-reference whose target may come later in the document: the builder replaces it
    /// once the whole document is built, so the writer never sees it.
    Reference {
        reference: Box<Reference>,
        props: RunProps,
    },
    /// A field that spans paragraphs, such as a table of contents: its instruction, up to the
    /// matching [`Inline::FieldEnd`].
    FieldStart(Box<str>),
    FieldEnd,
    /// Every paragraph closes the bookmarks it opens.
    BookmarkStart(Bookmark),
    BookmarkEnd(u32),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Bookmark {
    /// A valid and unique Word bookmark name.
    pub name: Arc<str>,
    pub id: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Field {
    Page,
    PageCount,
    /// The page of a bookmark.
    PageReference(Arc<str>),
    /// The text of a bookmark.
    TextReference(Arc<str>),
    /// The text of the nearest paragraph of a style, the first or the last one of the page.
    StyleReference {
        style: Arc<str>,
        last: bool,
    },
}

/// `target-counter()` or `target-text()`.
#[derive(Debug, Clone, PartialEq)]
pub struct Reference {
    /// The HTML id referred to; empty when the reference is not a fragment of the document.
    pub target: String,
    pub kind: ReferenceKind,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ReferenceKind {
    Page,
    Counter { name: String, style: String },
    Text(TargetText),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetText {
    Content,
    Before,
    After,
    FirstLetter,
}

#[derive(Debug, Clone)]
pub enum LinkTarget {
    /// Index into [`Document::links`].
    External(u32),
    Bookmark(String),
}

#[derive(Debug, Clone)]
pub struct Run {
    pub text: String,
    pub props: RunProps,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Underline {
    #[default]
    None,
    Single,
    Double,
    Dotted,
    Dashed,
    Wavy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VerticalPosition {
    #[default]
    Baseline,
    Superscript,
    Subscript,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct RunProps {
    pub font: Option<Arc<str>>,
    /// The font of Chinese, Japanese and Korean characters, when the run holds some.
    pub east_asia: Option<EastAsia>,
    /// Half-points.
    pub size: u32,
    pub bold: bool,
    pub italic: bool,
    pub underline: Underline,
    pub underline_color: Option<Rgba>,
    pub strike: bool,
    pub caps: bool,
    pub small_caps: bool,
    pub color: Option<Rgba>,
    pub shading: Option<Rgba>,
    pub vertical: VerticalPosition,
    /// Raise or lower, in half-points.
    pub position: i32,
    /// Letter spacing, in twips.
    pub spacing: i32,
    pub rtl: bool,
}

#[derive(Debug, Clone)]
pub struct Drawing {
    /// Index into [`Document::images`]: the raster picture, or the fallback of a vector one.
    pub image: u32,
    /// Index into [`Document::images`] of the SVG Word 2016 and later draw instead.
    pub vector: Option<u32>,
    /// EMU.
    pub width: i64,
    pub height: i64,
    pub description: String,
    pub float: Option<FloatSide>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FloatSide {
    Left,
    Right,
}

#[derive(Debug, Clone)]
pub struct Image {
    pub bytes: Arc<[u8]>,
    pub extension: &'static str,
    pub content_type: &'static str,
}

#[derive(Debug, Clone, Default)]
pub struct Table {
    pub props: TableProps,
    /// Column widths.
    pub grid: Vec<i32>,
    pub rows: Vec<Row>,
}

#[derive(Debug, Clone, Default)]
pub struct TableProps {
    pub width: i32,
    pub indent: i32,
    pub align: Justification,
    pub cell_spacing: i32,
    /// Default cell margins: top, right, bottom, left.
    pub cell_margin: [i32; 4],
    pub keep_together: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Row {
    pub cells: Vec<Cell>,
    pub header: bool,
    pub cant_split: bool,
    /// Minimum height.
    pub height: Option<i32>,
    /// The height is the exact one, whatever the content.
    pub exact_height: bool,
}

/// The script of East Asian text, which picks the font Word draws it with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EastAsia {
    Japanese,
    Korean,
    Chinese,
}

impl EastAsia {
    pub fn font(self) -> &'static str {
        match self {
            EastAsia::Japanese => "MS Mincho",
            EastAsia::Korean => "Malgun Gothic",
            EastAsia::Chinese => "SimSun",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VerticalMerge {
    #[default]
    None,
    Restart,
    Continue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CellAlign {
    #[default]
    Top,
    Center,
    Bottom,
}

#[derive(Debug, Clone, Default)]
pub struct Cell {
    pub width: i32,
    pub span: u32,
    pub merge: VerticalMerge,
    /// Top, right, bottom, left.
    pub borders: [Option<BorderLine>; 4],
    pub shading: Option<Rgba>,
    /// Top, right, bottom, left.
    pub margin: [i32; 4],
    pub align: CellAlign,
    pub no_wrap: bool,
    pub blocks: Vec<Block>,
}

#[derive(Debug, Clone)]
pub struct List {
    pub levels: Vec<ListLevel>,
    pub start: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ListLevel {
    /// `bullet`, `decimal`, `lowerLetter` …
    pub format: &'static str,
    /// `%1.` or the bullet character.
    pub text: String,
    pub indent_left: i32,
    pub hanging: i32,
    pub props: RunProps,
}
