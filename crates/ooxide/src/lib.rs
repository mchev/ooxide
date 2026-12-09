//! Editable DOCX from modern HTML and CSS.
//!
//! The pipeline: HTML is parsed into a DOM, every element gets its computed style from a real
//! cascade ([`css`], `cascade`, `computed`), the styled tree is converted into a document model
//! in Word's terms (`build`, `model`), and the model is written as OOXML into a zip archive
//! (`ooxml`). Word lays the document out when it opens it, so ooxide never lays text out itself:
//! it decides how each CSS construct is best expressed with what Word can edit.

mod build;
mod cascade;
mod computed;
mod css;
pub mod diagnostics;
mod model;
mod ooxml;
mod values;

pub use diagnostics::{Diagnostic, Level};
use std::collections::HashMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

/// Options of one render.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Directory relative `src` and `href` values are read from. Without it, ooxide reads no
    /// file at all; with it, never outside of it.
    pub base_directory: Option<PathBuf>,
    /// Files given by the caller, by the `src` or `href` that refers to them.
    pub resources: HashMap<String, Arc<[u8]>>,
    /// Stylesheets applied after the document's own, as author styles.
    pub stylesheets: Vec<String>,
    /// Fail with [`Error::Strict`] when something cannot be represented faithfully.
    pub strict: bool,
    /// The document title, when the HTML has no `<title>`.
    pub title: Option<String>,
    /// Paragraphs as a word processor sees them rather than as a browser lays them out:
    /// margins are not collapsed (`margin-top` is the space before the paragraph,
    /// `margin-bottom` the space after it), a unitless `line-height` is a multiple of single
    /// spacing, and spacing, indents and alignment are always written, so that the
    /// paragraphs keep their form when they are inserted into a document whose default
    /// paragraph style differs.
    pub word_paragraphs: bool,
}

/// A rendered document.
#[derive(Debug)]
pub struct Output {
    /// The bytes of the `.docx` file.
    pub bytes: Vec<u8>,
    /// What could not be represented exactly.
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug)]
pub enum Error {
    /// The archive could not be written.
    Archive(String),
    /// Strict mode, and the document has warnings.
    Strict(Vec<Diagnostic>),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Archive(message) => write!(f, "could not write the archive: {message}"),
            Error::Strict(diagnostics) => {
                let messages: Vec<&str> = diagnostics
                    .iter()
                    .filter(|diagnostic| diagnostic.level == Level::Warning)
                    .map(|diagnostic| diagnostic.message.as_str())
                    .collect();
                write!(
                    f,
                    "the document cannot be represented faithfully: {}",
                    messages.join("; ")
                )
            }
        }
    }
}

impl std::error::Error for Error {}

/// Stack for one render: the builder recurses along the DOM, and HTML can nest deeply.
const STACK_SIZE: usize = 64 * 1024 * 1024;

/// Renders an HTML document to DOCX.
pub fn render(html: &str, options: &Options) -> Result<Output, Error> {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("ooxide-render".into())
            .stack_size(STACK_SIZE)
            .spawn_scoped(scope, || render_on_this_thread(html, options))
            .map_err(|error| Error::Archive(error.to_string()))?
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    })
}

fn render_on_this_thread(html: &str, options: &Options) -> Result<Output, Error> {
    let mut diagnostics = diagnostics::Diagnostics::default();
    let document = build::build(html, options, &mut diagnostics);

    if options.strict && diagnostics.has_warnings() {
        return Err(Error::Strict(diagnostics.into_vec()));
    }

    let bytes = ooxml::write(&document)?;

    Ok(Output {
        bytes,
        diagnostics: diagnostics.into_vec(),
    })
}
