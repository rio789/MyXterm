//! MyXterm developer tasks: `cargo xtask <command>`.
//!
//! Cross-platform by design (no shell scripts), so Windows contributors run exactly the same commands.

#![forbid(unsafe_code)]

mod bundle;
mod fixtures;
mod release_notes;
mod status;
mod update_meta;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "\
Usage: cargo xtask <command>

Commands:
  status            Validate docs/features.toml + docs/bugs.toml and regenerate the numbers in docs/PROJECT_STATUS.md
  status --check    Validate and fail (exit 1) if PROJECT_STATUS.md is out of date (for CI)
  bundle-macos      Build target/release/JettyTerm.app (shipping build: fat LTO, slow)
  bundle-macos --fast
                    Build target/fast/JettyTerm.app (everyday build: seconds after a change)
  bundle-editor-macos [--fast]
                    Build the standalone JettyEditor.app
  bundle-compare-macos [--fast]
                    Build the standalone JettyCompare.app
  run               bundle-macos --fast, then open the app
  ssh-fixtures keys|up|down|status
                    Manage the test-only SSH servers in test-infrastructure/ssh (needs ssh-keygen + docker)
  update-metadata --dist <dir> --version <v> --tag <t> [--channel stable|preview] [--changelog <CHANGELOG.md>]
                  [--notes-file <f>] [--date <unix>] --out <file>
                    Write latest.json for a release from its artifacts (unsigned; signing is a separate step). Notes:
                    the version's CHANGELOG section, else a multi-line --notes-file, else the Unreleased section,
                    else the --notes-file, else a pointer to the release page
  flatpak-symbols   Check that a build without the update checker contains none of its symbols (needs nm)
  help              Show this help
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["status"] => run(status::Mode::Write),
        ["status", "--check"] => run(status::Mode::Check),
        ["ssh-fixtures", action] => report(fixtures::run(&repo_root(), action)),
        ["update-metadata", rest @ ..] => report(update_meta::run(rest)),
        ["flatpak-symbols"] => report(update_meta::flatpak_symbols(&repo_root())),
        ["bundle-macos"] => report(bundle::macos(&repo_root(), "release")),
        ["bundle-macos", "--fast"] => report(bundle::macos(&repo_root(), "fast")),
        ["bundle-editor-macos"] => report(bundle::editor_macos(&repo_root(), "release")),
        ["bundle-editor-macos", "--fast"] => report(bundle::editor_macos(&repo_root(), "fast")),
        ["bundle-compare-macos"] => report(bundle::compare_macos(&repo_root(), "release")),
        ["bundle-compare-macos", "--fast"] => report(bundle::compare_macos(&repo_root(), "fast")),
        ["run"] => report(bundle::macos(&repo_root(), "fast").and_then(|msg| {
            let app = repo_root()
                .join("target/fast")
                .join(jettyterm_update::target::MAC_APP_BUNDLE);
            std::process::Command::new("open")
                .arg(&app)
                .status()
                .map_err(|e| format!("open: {e}"))
                .map(|_| format!("{msg}\nopened {}", app.display()))
        })),
        [] | ["help"] | ["--help"] | ["-h"] => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        other => {
            eprintln!("error: unknown command: {}\n\n{USAGE}", other.join(" "));
            ExitCode::from(2)
        }
    }
}

fn run(mode: status::Mode) -> ExitCode {
    report(status::run(&repo_root(), mode))
}

fn report(outcome: Result<String, String>) -> ExitCode {
    match outcome {
        Ok(message) => {
            println!("{message}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

/// The repository root is the parent of the `xtask` crate directory. `cargo run` sets `CARGO_MANIFEST_DIR` for the
/// process, so the checkout that runs the command wins over the path baked in at compile time (a binary shared
/// between worktrees through one target directory once read another worktree's files).
fn repo_root() -> PathBuf {
    let manifest = std::env::var_os("CARGO_MANIFEST_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")));
    Path::new(&manifest)
        .parent()
        .expect("xtask lives inside the repository")
        .to_path_buf()
}
