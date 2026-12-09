//! `ooxide render <input.html> -o <output.docx>` renders one file;
//! `ooxide worker` serves renders over stdin/stdout for a long-lived client (see [`worker`]).

mod worker;

use std::process::ExitCode;

const USAGE: &str = "usage:\n  ooxide render <input.html> -o <output.docx> [--base <directory>] [--stylesheet <file.css>]… [--strict] [--word-paragraphs]\n  ooxide worker\n  ooxide --version";

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();

    let result = match arguments.first().map(String::as_str) {
        Some("render") => render(&arguments[1..]),
        Some("worker") => worker::serve(std::io::stdin().lock(), std::io::stdout().lock())
            .map_err(|error| error.to_string()),
        Some("--version" | "-V") => {
            println!("ooxide {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        _ => Err(USAGE.to_string()),
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

fn render(arguments: &[String]) -> Result<(), String> {
    let mut input = None;
    let mut output = None;
    let mut options = ooxide::Options::default();
    let mut index = 0;
    while index < arguments.len() {
        match arguments[index].as_str() {
            "-o" => {
                index += 1;
                output = arguments.get(index);
            }
            "--strict" => options.strict = true,
            "--word-paragraphs" => options.word_paragraphs = true,
            "--base" => {
                index += 1;
                options.base_directory = arguments.get(index).map(Into::into);
            }
            "--stylesheet" => {
                index += 1;
                let path = arguments.get(index).ok_or(USAGE)?;
                options.stylesheets.push(
                    std::fs::read_to_string(path).map_err(|error| format!("{path}: {error}"))?,
                );
            }
            other if input.is_none() && !other.starts_with('-') => input = Some(&arguments[index]),
            _ => return Err(USAGE.to_string()),
        }
        index += 1;
    }
    let (Some(input), Some(output)) = (input, output) else {
        return Err(USAGE.to_string());
    };

    let html = std::fs::read_to_string(input).map_err(|error| format!("{input}: {error}"))?;
    if options.base_directory.is_none() {
        // Relative images and stylesheets are next to the input file.
        options.base_directory = std::path::Path::new(input).parent().map(|parent| {
            if parent.as_os_str().is_empty() {
                ".".into()
            } else {
                parent.to_path_buf()
            }
        });
    }
    let rendered = ooxide::render(&html, &options).map_err(|error| error.to_string())?;
    for diagnostic in &rendered.diagnostics {
        let level = match diagnostic.level {
            ooxide::Level::Info => "info",
            ooxide::Level::Warning => "warning",
        };
        eprintln!("{level}: {} ({})", diagnostic.message, diagnostic.code);
    }

    std::fs::write(output, rendered.bytes).map_err(|error| format!("{output}: {error}"))
}
