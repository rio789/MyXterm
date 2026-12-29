//! The remote picture as GPU tiles: the framebuffer is cut into [`TILE`]-pixel squares; only damaged tiles are
//! re-uploaded, and they are painted letterboxed into the pane ([`Fit`]).

use gpui::{Bounds, Corners, Pixels, RenderImage, Window, point, px};
use jettyterm_remote_display::{Damage, Fit, Framebuffer, Rect};
use std::sync::Arc;

/// Tile side in remote pixels.
pub const TILE: u16 = 256;

/// One uploaded tile.
pub struct Tile {
    pub rect: Rect,
    pub image: Arc<RenderImage>,
}

/// The tiles of a `w` x `h` desktop: [`TILE`]-sized squares in rows, the last row and column cut to the edge.
pub fn tiles_for(w: u16, h: u16) -> Vec<Rect> {
    let mut out = Vec::new();
    let mut y = 0;
    while y < h {
        let th = TILE.min(h - y);
        let mut x = 0;
        while x < w {
            let tw = TILE.min(w - x);
            out.push(Rect { x, y, w: tw, h: th });
            x += tw;
        }
        y += th;
    }
    out
}

/// The indices of the tiles whose sampled pixels changed.
#[cfg(test)]
pub fn stale(tiles: &[Rect], damage: &Damage, w: u16, h: u16) -> Vec<usize> {
    (0..tiles.len())
        .filter(|&i| is_stale(tiles[i], damage, w, h))
        .collect()
}

fn sampled_rect(tile: Rect, w: u16, h: u16) -> Rect {
    let x = tile.x.saturating_sub(1);
    let y = tile.y.saturating_sub(1);
    Rect {
        x,
        y,
        w: (tile.right() + 1).min(u32::from(w)) as u16 - x,
        h: (tile.bottom() + 1).min(u32::from(h)) as u16 - y,
    }
}

fn is_stale(tile: Rect, damage: &Damage, w: u16, h: u16) -> bool {
    let sampled = sampled_rect(tile, w, h);
    damage.is_full() || damage.rects().iter().any(|r| r.intersects(&sampled))
}

/// A tile plus one sampling pixel on each edge, with the desktop's outer edges repeated.
pub fn tile_image(fb: &Framebuffer, r: Rect) -> Option<Arc<RenderImage>> {
    let (w, h) = (fb.width(), fb.height());
    if r.is_empty() || r.right() > u32::from(w) || r.bottom() > u32::from(h) {
        return None;
    }

    let sampled = sampled_rect(r, w, h);
    let width = usize::from(r.w) + 2;
    let height = usize::from(r.h) + 2;
    let mut buf = vec![0u8; width * height * 4];
    let left_pad = usize::from(r.x == 0) * 4;
    let right = left_pad + usize::from(sampled.w) * 4;
    let src_x = usize::from(sampled.x) * 4;
    for (y, row) in buf.chunks_exact_mut(width * 4).enumerate() {
        let src_y = (usize::from(r.y) + y)
            .saturating_sub(1)
            .min(usize::from(h) - 1);
        let start = src_y * fb.stride() + src_x;
        row[left_pad..right].copy_from_slice(&fb.data()[start..start + right - left_pad]);
        if left_pad != 0 {
            row.copy_within(4..8, 0);
        }
        if right < row.len() {
            row.copy_within(right - 4..right, right);
        }
    }
    // The helper's alpha byte is irrelevant to the opaque remote desktop.
    for px in buf.as_chunks_mut::<4>().0 {
        px[3] = 0xFF;
    }
    let img = image::RgbaImage::from_raw(width as u32, height as u32, buf)?;
    Some(Arc::new(RenderImage::new([image::Frame::new(img)])))
}

/// Re-uploads what changed: every tile after a size change (`generation` moved, or no tiles yet), else only the
/// damaged ones. Replaced images go to `retired` (the caller drops them from the window's atlas).
pub fn upload(
    fb: &mut Framebuffer,
    tiles: &mut Vec<Tile>,
    retired: &mut Vec<Arc<RenderImage>>,
    generation: &mut u64,
) {
    let (w, h) = (fb.width(), fb.height());
    if w == 0 || h == 0 {
        return;
    }
    let damage = fb.take_damage();
    if fb.generation() != *generation || tiles.is_empty() {
        *generation = fb.generation();
        retired.extend(tiles.drain(..).map(|t| t.image));
        for rect in tiles_for(w, h) {
            if let Some(image) = tile_image(fb, rect) {
                tiles.push(Tile { rect, image });
            }
        }
        return;
    }
    if damage.is_empty() {
        return;
    }
    for t in tiles.iter_mut() {
        if is_stale(t.rect, &damage, w, h)
            && let Some(image) = tile_image(fb, t.rect)
        {
            retired.push(std::mem::replace(&mut t.image, image));
        }
    }
}

fn tile_bounds(
    r: Rect,
    x: impl Fn(f32) -> Pixels,
    y: impl Fn(f32) -> Pixels,
) -> (Bounds<Pixels>, Bounds<Pixels>) {
    // Both tiles at a seam transform the same remote edge to the same device pixel.
    let core = Bounds::from_corners(
        point(x(f32::from(r.x)), y(f32::from(r.y))),
        point(x(r.right() as f32), y(r.bottom() as f32)),
    );
    // GPUI crops the atlas coordinates to the core. Linear filtering at the crop
    // can then use the surrounding texels without drawing a larger quad.
    let dx = core.size.width / f32::from(r.w);
    let dy = core.size.height / f32::from(r.h);
    let image = Bounds::from_corners(
        point(core.left() - dx, core.top() - dy),
        point(core.right() + dx, core.bottom() + dy),
    );
    (core, image)
}

/// Paints the tiles using the same viewport geometry as pointer input.
pub fn paint(
    bounds: Bounds<Pixels>,
    fit: Fit,
    tiles: Vec<(Rect, Arc<RenderImage>)>,
    window: &mut Window,
) {
    if fit.remote_w == 0 || fit.remote_h == 0 {
        return;
    }
    let scale = fit.w / f32::from(fit.remote_w);
    for (r, img) in tiles {
        let (core, image) = tile_bounds(
            r,
            |edge| window.pixel_snap(bounds.origin.x + px(fit.x + edge * scale)),
            |edge| window.pixel_snap(bounds.origin.y + px(fit.y + edge * scale)),
        );
        let _ = window.paint_image(core, image, Corners::default(), img, 0, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fractional_scales_join_tile_bounds_and_crop_one_sampling_pixel() {
        let tiles = tiles_for(515, 259);
        for zoom in [None, Some(75), Some(100), Some(125)] {
            let fit = Fit::zoomed(391.0, 271.0, 515, 259, zoom);
            let scale = fit.w / 515.0;
            for device_scale in [1.0, 1.25, 2.0] {
                let snap = |v: f32| px((v * device_scale).round() / device_scale);
                let bounds: Vec<_> = tiles
                    .iter()
                    .map(|&r| {
                        tile_bounds(
                            r,
                            |edge| snap(19.3 + fit.x + edge * scale),
                            |edge| snap(2.7 + fit.y + edge * scale),
                        )
                    })
                    .collect();
                let as_device_pixel = |v: Pixels| (f32::from(v) * device_scale).round();
                for row in bounds.chunks_exact(3) {
                    for pair in row.windows(2) {
                        assert_eq!(
                            as_device_pixel(pair[0].0.right()),
                            as_device_pixel(pair[1].0.left())
                        );
                    }
                }
                for (top, bottom) in bounds[..3].iter().zip(&bounds[3..]) {
                    assert_eq!(
                        as_device_pixel(top.0.bottom()),
                        as_device_pixel(bottom.0.top())
                    );
                }
                for (r, (core, image)) in tiles.iter().zip(bounds) {
                    // These ratios are the source crop computed by GPUI's paint_image.
                    let pixels = f32::from(r.w) + 2.0;
                    let start = (core.left() - image.left()) / image.size.width * pixels;
                    let width = core.size.width / image.size.width * pixels;
                    assert_eq!(start.round(), 1.0);
                    assert_eq!(width.round(), f32::from(r.w));
                    let pixels = f32::from(r.h) + 2.0;
                    let start = (core.top() - image.top()) / image.size.height * pixels;
                    let height = core.size.height / image.size.height * pixels;
                    assert_eq!(start.round(), 1.0);
                    assert_eq!(height.round(), f32::from(r.h));
                }
            }
        }
    }

    #[test]
    fn a_corner_pixel_update_refreshes_each_sampling_tile() {
        let mut fb = Framebuffer::default();
        fb.resize(513, 257).unwrap();
        let mut tiles = Vec::new();
        let mut retired = Vec::new();
        let mut generation = 0;
        upload(&mut fb, &mut tiles, &mut retired, &mut generation);
        let originals: Vec<_> = tiles.iter().map(|tile| tile.image.clone()).collect();

        let pixel = [12, 34, 56, 255];
        fb.write_rect(
            Rect {
                x: 255,
                y: 255,
                w: 1,
                h: 1,
            },
            &pixel,
        )
        .unwrap();
        upload(&mut fb, &mut tiles, &mut retired, &mut generation);

        assert_eq!(retired.len(), 4);
        for (index, (tile, original)) in tiles.iter().zip(&originals).enumerate() {
            if index == 2 || index == 5 {
                assert!(Arc::ptr_eq(&tile.image, original));
                continue;
            }
            assert!(!Arc::ptr_eq(&tile.image, original));
            let x = 256 - usize::from(tile.rect.x);
            let y = 256 - usize::from(tile.rect.y);
            let offset = (y * (usize::from(tile.rect.w) + 2) + x) * 4;
            assert_eq!(&tile.image.as_bytes(0).unwrap()[offset..offset + 4], &pixel);
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requires a Metal device"]
    fn tile_seams_match_a_single_texture_on_metal() {
        use gpui::{
            App, Context, HeadlessAppContext, NoopTextSystem, Render, canvas, prelude::*, size,
        };

        struct Desktop {
            tiles: Vec<(Rect, Arc<RenderImage>)>,
            zoom: Option<u16>,
        }

        impl Render for Desktop {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let tiles = self.tiles.clone();
                let zoom = self.zoom;
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        let fit = Fit::zoomed(
                            f32::from(bounds.size.width),
                            f32::from(bounds.size.height),
                            W,
                            H,
                            zoom,
                        );
                        paint(bounds, fit, tiles, window);
                    },
                )
                .size_full()
            }
        }

        const W: u16 = 514;
        const H: u16 = 258;
        let full = Rect {
            x: 0,
            y: 0,
            w: W,
            h: H,
        };
        let mut fb = Framebuffer::default();
        fb.resize(W, H).unwrap();
        let mut cx = HeadlessAppContext::with_platform(
            Arc::new(NoopTextSystem),
            Arc::new(()),
            gpui_platform::current_headless_renderer,
        );
        let window = cx
            .open_window(size(px(660.0), px(340.0)), |_, app: &mut App| {
                app.new(|_| Desktop {
                    tiles: Vec::new(),
                    zoom: None,
                })
            })
            .unwrap();

        // Fit a solid frame at a fractional scale. At explicit integer-device scales,
        // use a gradient with color variation across both tile boundaries.
        for (zoom, device_scale) in [(None, 2.0), (Some(100), 1.0), (Some(125), 2.0)] {
            cx.simulate_window_scale_factor_change(window.into(), device_scale);
            let mut pixels = Vec::new();
            for y in 0..H {
                for x in 0..W {
                    let gray = zoom.map_or(120, |_| ((x + y) % 220 + 16) as u8);
                    pixels.extend_from_slice(&[gray, gray, gray, 255]);
                }
            }
            fb.write_rect(full, &pixels).unwrap();
            let mut render = |rects: Vec<Rect>| {
                let tiles = rects
                    .into_iter()
                    .map(|r| (r, tile_image(&fb, r).unwrap()))
                    .collect();
                cx.update(|app| {
                    window
                        .update(app, |view, _, cx| {
                            view.tiles = tiles;
                            view.zoom = zoom;
                            cx.notify();
                        })
                        .unwrap();
                });
                cx.run_until_parked();
                cx.capture_screenshot(window.into()).unwrap()
            };
            let tiled = render(tiles_for(W, H));
            let single = render(vec![full]);
            assert_eq!(tiled.dimensions(), single.dimensions());
            assert_eq!(tiled.width(), (660.0 * device_scale) as u32);
            let center = tiled.get_pixel(tiled.width() / 2, tiled.height() / 2);
            assert_eq!(center[3], 255);
            assert!(center[0] >= 16);
            assert!(
                tiled
                    .pixels()
                    .zip(single.pixels())
                    .all(|(a, b)| { a.0.iter().zip(b.0).all(|(a, b)| a.abs_diff(b) <= 1) }),
                "tile seams at {zoom:?} and {device_scale}×"
            );
        }
    }
}
