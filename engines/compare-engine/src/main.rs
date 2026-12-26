use jettyterm_compare_engine::local;

use jettyterm_compare_core::{
    folder::{FolderDifferenceKind, FolderScanOptions, compare_folders},
    text::Comparison,
};
use std::{
    ffi::OsString,
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

const USAGE: &str = "Usage:
  jettyterm-compare-engine text [--] LEFT RIGHT
  jettyterm-compare-engine directory [--ignore GLOBS] [--] LEFT RIGHT
  jettyterm-compare-engine --help | --version

Text compares UTF-8 (optional BOM), treating CRLF, CR and LF alike. The final newline
is significant. Limits per file: 2 MiB and 50,000 lines. Changed blocks use one-based
inclusive aligned row numbers. Each row shows both source line numbers and escaped text.

Directory compares entries and file bytes. --ignore accepts comma- or newline-separated
relative globs. Directory scans are bounded. Directory links are not traversed.

Exit codes: 0 equal, 1 different, 2 invalid input, I/O error or incomplete scan.";

enum Command {
    Help,
    Version,
    Text([PathBuf; 2]),
    Directory([PathBuf; 2], FolderScanOptions),
}

fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Command, String> {
    let mut args = args.into_iter();
    let verb = args.next();
    let directory = match verb.as_deref().and_then(|s| s.to_str()) {
        Some("--help" | "-h") if args.next().is_none() => return Ok(Command::Help),
        Some("--version" | "-V") if args.next().is_none() => return Ok(Command::Version),
        Some("text") => false,
        Some("directory") => true,
        _ => return Err("expected text or directory command (see --help)".into()),
    };
    let mut paths = Vec::new();
    let mut ignore = None;
    let mut options = true;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--") if options => options = false,
            Some("--ignore") if options && directory && ignore.is_none() => {
                let value = args.next().and_then(|value| value.into_string().ok());
                ignore = Some(value.ok_or("expected UTF-8 globs after --ignore")?);
            }
            _ if options && arg.as_encoded_bytes().starts_with(b"-") => {
                return Err(format!(
                    "unexpected option {arg:?} (use -- before paths beginning with '-')"
                ));
            }
            _ => paths.push(PathBuf::from(arg)),
        }
    }
    let paths = paths.try_into().map_err(|_| "expected exactly two paths")?;
    if directory {
        Ok(Command::Directory(
            paths,
            FolderScanOptions::new(ignore.as_deref().unwrap_or(""))?,
        ))
    } else {
        Ok(Command::Text(paths))
    }
}

fn run(command: Command, out: &mut impl Write) -> Result<u8, Box<dyn std::error::Error>> {
    match command {
        Command::Help => writeln!(out, "{USAGE}")?,
        Command::Version => writeln!(
            out,
            "jettyterm-compare-engine {}",
            env!("CARGO_PKG_VERSION")
        )?,
        Command::Text([left, right]) => {
            let load = |path: &Path| local::text(path).map_err(|err| input_error(path, err));
            let diff = Comparison::try_new(load(&left)?, load(&right)?)?;
            if diff.changes().is_empty() {
                writeln!(out, "equal")?;
                return Ok(0);
            }
            for block in diff.changes() {
                writeln!(out, "block\t{}\t{}", block.start + 1, block.end)?;
                for row in &diff.rows()[block.clone()] {
                    let side = |side: usize, index: Option<usize>| match index {
                        Some(index) => {
                            format!("{}\t{:?}", index + 1, diff.side(side).unwrap().line(index))
                        }
                        None => "-\t-".into(),
                    };
                    writeln!(out, "row\t{}\t{}", side(0, row.local), side(1, row.remote))?;
                }
            }
            return Ok(1);
        }
        Command::Directory([left, right], options) => {
            let left =
                local::folder(&left, options.clone()).map_err(|err| input_error(&left, err))?;
            let right = local::folder(&right, options).map_err(|err| input_error(&right, err))?;
            let result = compare_folders(left, right);
            for row in &result.rows {
                let kind = match row.kind {
                    FolderDifferenceKind::LeftOnly => "left-only",
                    FolderDifferenceKind::RightOnly => "right-only",
                    FolderDifferenceKind::Content => "content",
                    FolderDifferenceKind::Type => "type",
                    FolderDifferenceKind::Unverified => "unverified",
                };
                writeln!(out, "{kind}\t{:?}", row.path)?;
            }
            if result.incomplete {
                return Err(
                    "directory comparison incomplete (scan limit or unverified entries)".into(),
                );
            }
            if !result.rows.is_empty() {
                return Ok(1);
            }
            writeln!(out, "equal")?;
        }
    }
    Ok(0)
}

fn input_error(path: &Path, error: impl std::fmt::Display) -> String {
    format!("{path:?}: {error}")
}

fn main() -> ExitCode {
    let result = parse(std::env::args_os().skip(1))
        .map_err(Into::into)
        .and_then(|command| {
            let mut out = io::BufWriter::new(io::stdout().lock());
            let outcome = run(command, &mut out);
            out.flush()?;
            outcome
        });
    match result {
        Ok(status) => ExitCode::from(status),
        Err(error) => {
            eprintln!("jettyterm-compare-engine: {error}");
            ExitCode::from(2)
        }
    }
}
