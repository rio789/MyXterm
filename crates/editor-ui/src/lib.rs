//! Shared editing view, syntax configuration, and local document utilities.
#![forbid(unsafe_code)]

use gpui::{App, Context, Entity, Styled, Window, px, relative};
use gpui_component::input::{Editor, EditorState};

pub mod local_file;

pub const EDITOR_MAX_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ending {
    Lf,
    Crlf,
    Cr,
    Mixed,
}

pub fn init(cx: &mut App) {
    gpui_component::init(cx);
    register_config_grammars();
}

pub fn new_state(
    language: &str,
    window: &mut Window,
    cx: &mut Context<EditorState>,
) -> EditorState {
    EditorState::new(window, cx)
        .language(language.to_owned())
        .line_number(true)
        .folding(true)
        .searchable(true)
        .replaceable(true)
        .soft_wrap(false)
}

pub fn editor(state: &Entity<EditorState>, font_size: f32, read_only: bool) -> Editor {
    Editor::new(state)
        .appearance(false)
        .bordered(false)
        .h(relative(1.))
        .text_size(px(font_size))
        .readonly(read_only)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Format {
    pub bom: bool,
    pub ending: Ending,
}

impl Format {
    pub const UNSUPPORTED_ENCODING: &str = "Unsupported text encoding";
    pub const BINARY_FILE: &str = "Binary file";

    pub fn decode(bytes: &[u8]) -> Result<(String, Self), &'static str> {
        let raw = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
        let text = std::str::from_utf8(raw).map_err(|_| Self::UNSUPPORTED_ENCODING)?;
        if text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\t' | '\r' | '\n' | '\u{c}'))
        {
            return Err(Self::BINARY_FILE);
        }
        let crlf = text.matches("\r\n").count();
        let lf = text.bytes().filter(|&b| b == b'\n').count() - crlf;
        let cr = text.bytes().filter(|&b| b == b'\r').count() - crlf;
        let ending = match (crlf > 0, lf > 0, cr > 0) {
            (true, false, false) => Ending::Crlf,
            (false, false, true) => Ending::Cr,
            (false, _, false) => Ending::Lf,
            _ => Ending::Mixed,
        };
        Ok((
            text.replace("\r\n", "\n").replace('\r', "\n"),
            Self {
                bom: raw.len() != bytes.len(),
                ending,
            },
        ))
    }

    pub fn encode(self, text: &str) -> Vec<u8> {
        let mut bytes = Vec::new();
        if self.bom {
            bytes.extend_from_slice(b"\xef\xbb\xbf");
        }
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        match self.ending {
            Ending::Crlf => bytes.extend_from_slice(normalized.replace('\n', "\r\n").as_bytes()),
            Ending::Cr => bytes.extend_from_slice(normalized.replace('\n', "\r").as_bytes()),
            _ => bytes.extend_from_slice(normalized.as_bytes()),
        }
        bytes
    }
}

pub fn register_config_grammars() {
    use gpui_component::highlighter::{GrammarConfig, LanguageRegistry};
    for (key, name, grammar, highlights) in [
        (
            "dockerfile",
            "Dockerfile",
            tree_sitter_dockerfile_updated::language(),
            include_str!("dockerfile.scm"),
        ),
        (
            "nginx",
            "Nginx",
            tree_sitter_nginx::LANGUAGE.into(),
            include_str!("nginx.scm"),
        ),
        (
            "ini",
            "INI",
            tree_sitter_ini::LANGUAGE.into(),
            include_str!("ini.scm"),
        ),
        (
            "dotenv",
            "Dotenv",
            tree_sitter_dotenv::LANGUAGE.into(),
            include_str!("dotenv.scm"),
        ),
    ] {
        LanguageRegistry::singleton().register(
            key,
            &GrammarConfig::new(name, grammar, vec![], highlights, "", ""),
        );
    }
}

pub fn language(dir: &str, name: &str) -> &'static str {
    let name = name.to_ascii_lowercase();
    if name == ".env" || name.starts_with(".env.") || name.ends_with(".env") {
        return "dotenv";
    }
    if name == "nginx.conf" || name.ends_with(".nginx") || name.ends_with(".nginx.conf") {
        return "nginx";
    }
    // Generic .conf files need path context because the extension is shared by many services.
    let mut components = dir.split('/').filter(|part| !part.is_empty());
    if components.any(|part| part.eq_ignore_ascii_case("nginx")) {
        let site_dir = components.any(|part| matches!(part, "sites-enabled" | "sites-available"));
        if name.ends_with(".conf")
            || matches!(
                name.as_str(),
                "mime.types" | "fastcgi_params" | "proxy_params" | "scgi_params" | "uwsgi_params"
            )
            || (site_dir && !name.contains('.'))
        {
            return "nginx";
        }
    }
    if name == "dockerfile"
        || name.starts_with("dockerfile.")
        || name.ends_with(".dockerfile")
        || name == "containerfile"
        || name.starts_with("containerfile.")
    {
        return "dockerfile";
    }
    match name.as_str() {
        ".bashrc" | ".bash_profile" | ".bash_aliases" | ".profile" | ".zshrc" | ".zprofile" => {
            return "bash";
        }
        _ => {}
    }
    match name.rsplit_once('.').map(|(_, extension)| extension) {
        Some("yaml" | "yml") => "yaml",
        Some("json" | "jsonc") => "json",
        Some("sh" | "bash" | "zsh") => "bash",
        Some("ini") => "ini",
        Some("toml") => "toml",
        Some("py" | "pyw") => "python",
        Some("rs") => "rust",
        Some("go") => "go",
        Some("java") => "java",
        Some("c" | "h") => "c",
        Some("cpp" | "cc" | "cxx" | "hpp") => "cpp",
        Some("js" | "mjs" | "cjs" | "jsx") => "javascript",
        Some("ts" | "mts" | "cts") => "typescript",
        Some("md" | "markdown") => "markdown",
        Some("php") => "php",
        Some("lua") => "lua",
        Some("sql") => "sql",
        _ => "text",
    }
}
