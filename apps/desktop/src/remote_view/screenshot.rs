//! Save a captured remote framebuffer without including desktop overlays.

use gpui::{AppContext, Context};
use std::path::PathBuf;

fn screenshot_name(host: &str, stamp: &str) -> String {
    // Keep IPv6 addresses and other host labels portable across filesystems.
    let host = jettyterm_sessionlog::sanitize_piece(host.trim(), jettyterm_sessionlog::Os::Windows);
    let host = match host.as_str() {
        "" | "." | ".." => "remote-desktop",
        name => name,
    };
    format!("{host}_{stamp}.png")
}

/// Opens the save dialog and encodes immutable framebuffer pixels on a background thread.
pub fn save_pixels<T: 'static>(
    cx: &mut Context<T>,
    width: u16,
    height: u16,
    pixels: Vec<u8>,
    host: &str,
    on_saved: impl Fn(&mut T, Result<PathBuf, String>, &mut Context<T>) + 'static,
) {
    let directory = crate::platform::home_dir()
        .map(|home| home.join("Downloads"))
        .unwrap_or_else(std::env::temp_dir);
    let stamp = jiff::ZonedDateTime::now()
        .strftime("%Y-%m-%d_%H%M%S")
        .to_string();
    let suggested_name = screenshot_name(host, &stamp);
    let receiver = cx.prompt_for_new_path(&directory, Some(&suggested_name));

    cx.spawn(async move |this, cx| {
        let path = match receiver.await {
            Ok(Ok(Some(path))) => path,
            Ok(Err(error)) => {
                let _ = this.update(cx, |view, cx| {
                    on_saved(
                        view,
                        Err(format!("Couldn't open the save dialog: {error}")),
                        cx,
                    )
                });
                return;
            }
            _ => return,
        };

        let result = cx
            .background_spawn(async move {
                let png = encode_png(width, height, pixels)?;
                std::fs::write(&path, png)
                    .map_err(|error| format!("Couldn't save the screenshot: {error}"))?;
                Ok(path)
            })
            .await;
        let _ = this.update(cx, |view, cx| on_saved(view, result, cx));
    })
    .detach();
}

fn encode_png(width: u16, height: u16, mut pixels: Vec<u8>) -> Result<Vec<u8>, String> {
    if width == 0 || height == 0 || pixels.len() != usize::from(width) * usize::from(height) * 4 {
        return Err("The remote framebuffer is incomplete.".into());
    }
    for pixel in pixels.chunks_exact_mut(4) {
        pixel.swap(0, 2);
        pixel[3] = 0xff;
    }
    let image = image::RgbaImage::from_raw(u32::from(width), u32::from(height), pixels)
        .ok_or_else(|| "The remote framebuffer is incomplete.".to_string())?;
    let mut encoded = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut encoded, image::ImageFormat::Png)
        .map_err(|error| format!("Couldn't encode the screenshot: {error}"))?;
    Ok(encoded.into_inner())
}

#[cfg(test)]
mod tests {
    use super::{encode_png, save_pixels};
    use gpui::{AppContext, TestAppContext};

    #[test]
    fn screenshot_png_converts_bgra_and_drops_alpha() {
        let encoded = encode_png(1, 1, vec![10, 20, 30, 0]).unwrap();
        let decoded = image::load_from_memory(&encoded).unwrap().to_rgba8();
        assert_eq!(decoded.get_pixel(0, 0).0, [30, 20, 10, 255]);
    }

    #[test]
    fn screenshot_names_include_host_and_local_timestamp() {
        let stamp = "2026-12-23_195701";
        assert_eq!(
            super::screenshot_name("lab.example", stamp),
            "lab.example_2026-12-23_195701.png"
        );
        assert_eq!(
            super::screenshot_name("192.0.2.1", stamp),
            "192.0.2.1_2026-12-23_195701.png"
        );
        assert_eq!(
            super::screenshot_name("2001:db8::1", stamp),
            "2001_db8__1_2026-12-23_195701.png"
        );
    }

    #[gpui::test]
    fn screenshot_save_uses_selected_path_and_cancel_leaves_no_file(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("chosen.png");
        let view = cx.new(|_| None);
        let prompt = |cx: &mut TestAppContext| {
            view.update(cx, |_, cx| {
                save_pixels(
                    cx,
                    2,
                    1,
                    vec![10, 20, 30, 0, 40, 50, 60, 0],
                    "lab.example",
                    |view, result, _| *view = Some(result),
                );
            });
            assert!(cx.did_prompt_for_new_path());
        };

        prompt(cx);
        cx.simulate_new_path_selection(|dir| {
            if let Some(home) = crate::platform::home_dir() {
                assert_eq!(dir, home.join("Downloads"));
            }
            None
        });
        cx.run_until_parked();
        assert!(cx.read_entity(&view, |result, _| result.is_none()));
        assert_eq!(directory.path().read_dir().unwrap().count(), 0);

        prompt(cx);
        cx.simulate_new_path_selection(|_| Some(path.clone()));
        cx.run_until_parked();
        cx.read_entity(&view, |result, _| {
            assert_eq!(result.as_ref().unwrap().as_ref().unwrap(), &path);
        });
        let frame = image::load_from_memory(&std::fs::read(&path).unwrap())
            .unwrap()
            .to_rgba8();
        assert_eq!(frame.dimensions(), (2, 1));
        assert_eq!(frame.into_raw(), [30, 20, 10, 255, 60, 50, 40, 255]);
    }
}
