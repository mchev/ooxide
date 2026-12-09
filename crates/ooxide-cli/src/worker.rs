//! The worker protocol: the client keeps one `ooxide worker` process and sends it any
//! number of documents, so no process starts per document.
//!
//! Every integer is a little-endian `u32`. A request is
//! `[options length][options JSON][html length][html UTF-8]`.
//! A response is `[status: u8][meta length][meta JSON][body length][body]`, where status 0
//! carries the DOCX bytes as body and meta `{"timings":{"render_us":…},"diagnostics":[…]}`,
//! and status 1 an empty body and meta `{"error":"…","diagnostics":[…]}`. The worker exits
//! when stdin closes.
//!
//! Options: `base_directory` (string), `resources` (object of base64 strings by the `src` or
//! `href` that refers to them), `stylesheets` (array of CSS strings), `strict` (bool),
//! `word_paragraphs` (bool) and `title` (string).

use base64::Engine;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

/// Requests above this size are refused rather than allocated (256 MiB).
const MAX_FRAME: u32 = 256 * 1024 * 1024;

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct RequestOptions {
    base_directory: Option<PathBuf>,
    resources: HashMap<String, String>,
    stylesheets: Vec<String>,
    strict: bool,
    word_paragraphs: bool,
    title: Option<String>,
}

impl RequestOptions {
    fn into_options(self) -> Result<ooxide::Options, String> {
        let mut resources = HashMap::with_capacity(self.resources.len());
        for (name, encoded) in self.resources {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(encoded.as_bytes())
                .map_err(|error| format!("resource {name} is not base64: {error}"))?;
            resources.insert(name, Arc::from(bytes));
        }
        Ok(ooxide::Options {
            base_directory: self.base_directory,
            resources,
            stylesheets: self.stylesheets,
            strict: self.strict,
            word_paragraphs: self.word_paragraphs,
            title: self.title,
        })
    }
}

#[derive(Serialize)]
struct Success {
    timings: Timings,
    diagnostics: Vec<ooxide::Diagnostic>,
}

#[derive(Serialize)]
struct Timings {
    render_us: u128,
}

#[derive(Serialize)]
struct Failure {
    error: String,
    diagnostics: Vec<ooxide::Diagnostic>,
}

pub fn serve(input: impl Read, output: impl Write) -> io::Result<()> {
    let mut input = BufReader::new(input);
    let mut output = BufWriter::new(output);

    loop {
        let options = match read_frame(&mut input)? {
            Some(frame) => frame,
            None => return Ok(()),
        };
        let html = read_frame(&mut input)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "request without HTML"))?;

        match handle(&options, &html) {
            Ok((bytes, meta)) => write_response(&mut output, 0, &meta, &bytes)?,
            Err(failure) => {
                let meta = serde_json::to_vec(&failure).unwrap_or_default();
                write_response(&mut output, 1, &meta, &[])?;
            }
        }
    }
}

fn handle(options: &[u8], html: &[u8]) -> Result<(Vec<u8>, Vec<u8>), Failure> {
    let failure = |error: String| Failure {
        error,
        diagnostics: Vec::new(),
    };
    let options: RequestOptions = if options.is_empty() {
        RequestOptions::default()
    } else {
        serde_json::from_slice(options)
            .map_err(|error| failure(format!("invalid options: {error}")))?
    };
    let options = options.into_options().map_err(failure)?;
    let html = std::str::from_utf8(html)
        .map_err(|error| failure(format!("HTML is not UTF-8: {error}")))?;

    let started = Instant::now();
    // A bug in one document must not take the worker, and the documents after it, down.
    let rendered = catch_unwind(AssertUnwindSafe(|| ooxide::render(html, &options)))
        .map_err(|_| failure("the renderer panicked on this document".to_string()))?
        .map_err(|error| match error {
            ooxide::Error::Strict(diagnostics) => Failure {
                error: error_message(&diagnostics),
                diagnostics,
            },
            other => failure(other.to_string()),
        })?;
    let timings = Timings {
        render_us: started.elapsed().as_micros(),
    };

    let meta = serde_json::to_vec(&Success {
        timings,
        diagnostics: rendered.diagnostics,
    })
    .map_err(|error| failure(error.to_string()))?;

    Ok((rendered.bytes, meta))
}

fn error_message(diagnostics: &[ooxide::Diagnostic]) -> String {
    ooxide::Error::Strict(diagnostics.to_vec()).to_string()
}

/// Reads one length-prefixed frame, or `None` at a clean end of input.
fn read_frame(input: &mut impl Read) -> io::Result<Option<Vec<u8>>> {
    let mut length = [0u8; 4];
    match input.read_exact(&mut length) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error),
    }

    let length = u32::from_le_bytes(length);
    if length > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "frame too large",
        ));
    }

    let mut frame = vec![0u8; length as usize];
    input.read_exact(&mut frame)?;

    Ok(Some(frame))
}

fn write_response(output: &mut impl Write, status: u8, meta: &[u8], body: &[u8]) -> io::Result<()> {
    output.write_all(&[status])?;
    for part in [meta, body] {
        output.write_all(&(part.len() as u32).to_le_bytes())?;
        output.write_all(part)?;
    }
    output.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(bytes: &[u8]) -> Vec<u8> {
        let mut out = (bytes.len() as u32).to_le_bytes().to_vec();
        out.extend_from_slice(bytes);
        out
    }

    fn read_response(bytes: &mut &[u8]) -> (u8, Vec<u8>, Vec<u8>) {
        let mut status = [0u8; 1];
        bytes.read_exact(&mut status).unwrap();
        let meta = read_frame(bytes).unwrap().unwrap();
        let body = read_frame(bytes).unwrap().unwrap();
        (status[0], meta, body)
    }

    #[test]
    fn serves_several_documents_and_reports_errors_without_stopping() {
        let mut input = Vec::new();
        input.extend(frame(b""));
        input.extend(frame(b"<p>Un</p>"));
        input.extend(frame(br#"{"unknown":true}"#));
        input.extend(frame(b"<p>Deux</p>"));
        input.extend(frame(b""));
        input.extend(frame(b"<p>Trois</p>"));
        let mut output = Vec::new();

        serve(input.as_slice(), &mut output).unwrap();

        let mut responses = output.as_slice();
        let (status, _, body) = read_response(&mut responses);
        assert_eq!((status, &body[..2]), (0, &b"PK"[..]));
        let (status, meta, body) = read_response(&mut responses);
        assert_eq!(status, 1);
        assert!(String::from_utf8(meta).unwrap().contains("invalid options"));
        assert!(body.is_empty());
        let (status, _, body) = read_response(&mut responses);
        assert_eq!((status, &body[..2]), (0, &b"PK"[..]));
        assert!(responses.is_empty());
    }
}
