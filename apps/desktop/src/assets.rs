//! Embedded assets (the original MyXterm icon set in assets/icons, Apache-2.0). Compiled into the binary:
//! no file access or network at runtime.

use gpui::{AssetSource, Result, SharedString};
use std::borrow::Cow;

macro_rules! icons {
    ($($name:literal),* $(,)?) => {
        const ICONS: &[(&str, &[u8])] = &[$((concat!("icons/", $name, ".svg"), include_bytes!(concat!("../assets/icons/", $name, ".svg")))),*];
    };
}

/// JetBrains Mono 2.304 (OFL-1.1, assets/fonts/JetBrainsMono-OFL.txt): Regular, Medium, Bold. Registered at startup.
pub fn fonts() -> Vec<Cow<'static, [u8]>> {
    vec![
        Cow::Borrowed(include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../assets/fonts/JetBrainsMono-Medium.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../assets/fonts/JetBrainsMono-Bold.ttf").as_slice()),
    ]
}

icons!(
    "arrow-down",
    "arrow-right",
    "arrow-up",
    "bolt",
    "check",
    "chevron-down",
    "chevron-left",
    "chevron-right",
    "chevron-up",
    "clock",
    "clipboard",
    "columns",
    "contrast",
    "close",
    "copy",
    "desktop",
    "disconnected",
    "download",
    "edit",
    "eye",
    "eye-off",
    "file",
    "folder",
    "folder-plus",
    "gear",
    "globe",
    "grid",
    "home",
    "import",
    "info",
    "key",
    "keyboard",
    "link",
    "maximize",
    "list",
    "lock",
    "menu",
    "minus",
    "monitor",
    "moon",
    "multi-input",
    "panel-right",
    "capture-camera",
    "cursor",
    "fullscreen",
    "more-horizontal",
    "exit-session",
    "grip",
    "pin",
    "plug",
    "plus",
    "refresh",
    "search",
    "server",
    "sidebar",
    "split-down",
    "split-right",
    "star",
    "status-error",
    "status-ok",
    "sun",
    "theme",
    "trash",
    "terminal",
    "upload",
    "warning",
    // Connection-type glyphs: their own family, 16 × 16 grid, stroke 1.5 (SESSION_TREE_R1 §3).
    "kind-ftp",
    "kind-local",
    "kind-mosh",
    "kind-other",
    "kind-rdp",
    "kind-serial",
    "kind-sftp",
    "kind-ssh",
    "kind-telnet",
    "kind-vnc",
    // Tree folders (ENV_COLOUR_R1 §7.2): 16 × 16, filled (kind glyphs are stroked: filled vs stroked is the
    // separation). The open variant is only the drop target. GPUI draws an SVG as an alpha mask tinted by the
    // text colour, so a filled path tints like a stroked one.
    "tree-folder",
    "tree-folder-open",
);

/// The app icon ("Trail", APP-102) for the About page: the 256 px tile rendered by packaging/icon/build.sh, which is
/// the one source of the icon (docs/design/APP_ICON.md). Shown at 56 logical px, so 256 stays sharp on 2x and 3x.
/// Only the bytes are embedded; GPUI decodes the PNG off the UI thread the first time About is drawn.
pub const APP_ICON: &str = "images/app-icon.png";
const APP_ICON_PNG: &[u8] = include_bytes!("../../../packaging/icon/png/tile-256.png");

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if path == APP_ICON {
            return Ok(Some(Cow::Borrowed(APP_ICON_PNG)));
        }
        if let Some((_, bytes)) = ICONS.iter().find(|(p, _)| *p == path) {
            return Ok(Some(Cow::Borrowed(*bytes)));
        }
        Ok(gpui_kit_assets::Assets.load(path).ok().flatten())
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(ICONS
            .iter()
            .filter(|(p, _)| p.starts_with(path))
            .map(|(p, _)| SharedString::from(*p))
            .collect())
    }
}

/// A themed icon: tinted by the given colour, sized in logical pixels.
pub fn icon(name: &'static str, size: f32, color: u32) -> gpui::Svg {
    use gpui::{Styled, px, svg};
    svg()
        .path(SharedString::from(format!("icons/{name}.svg")))
        .size(px(size))
        .flex_none()
        .text_color(crate::theme::c(color))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_is_embedded_and_valid_svg() {
        for (path, bytes) in ICONS {
            let text = std::str::from_utf8(bytes).expect("utf8");
            assert!(
                text.starts_with("<svg") && text.trim_end().ends_with("</svg>"),
                "{path}"
            );
            assert!(Assets.load(path).expect("load").is_some());
        }
        assert!(Assets.load("icons/nope.svg").expect("load").is_none());
        assert_eq!(Assets.list("icons/").expect("list").len(), ICONS.len());
    }

    #[test]
    fn app_icon_is_an_embedded_256_px_png() {
        let bytes = Assets.load(APP_ICON).expect("load").expect("embedded");
        assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"), "PNG signature");
        // IHDR: width and height, big-endian, at bytes 16..24.
        assert_eq!(&bytes[16..24], &[0, 0, 1, 0, 0, 0, 1, 0], "256 x 256");
    }
}
