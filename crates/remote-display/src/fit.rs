//! Where a remote desktop is drawn inside its pane, and pane points → remote pixels.

/// Where the remote desktop is drawn inside the pane: fitted, aspect kept, centred. Pane units (logical px).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fit {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub remote_w: u16,
    pub remote_h: u16,
}

impl Fit {
    /// Fits `remote` into `pane`. A desktop that already matches the pane is drawn 1:1 at the origin.
    pub fn new(pane_w: f32, pane_h: f32, remote_w: u16, remote_h: u16) -> Fit {
        Self::zoomed(pane_w, pane_h, remote_w, remote_h, None)
    }

    /// Uses the aspect-fit scale or an explicit percentage of the native desktop size.
    pub fn zoomed(
        pane_w: f32,
        pane_h: f32,
        remote_w: u16,
        remote_h: u16,
        zoom: Option<u16>,
    ) -> Fit {
        let (rw, rh) = (f32::from(remote_w.max(1)), f32::from(remote_h.max(1)));
        let scale = zoom.map_or_else(
            || (pane_w / rw).min(pane_h / rh).max(0.0),
            |percent| f32::from(percent) / 100.0,
        );
        let (w, h) = (rw * scale, rh * scale);
        Fit {
            x: ((pane_w - w) / 2.0).floor(),
            y: ((pane_h - h) / 2.0).floor(),
            w,
            h,
            remote_w,
            remote_h,
        }
    }

    /// A pane-local point → remote pixel, clamped to the desktop (a drag that leaves keeps its edge).
    pub fn to_remote(&self, px: f32, py: f32) -> (u16, u16) {
        let map = |v: f32, origin: f32, len: f32, max: u16| -> u16 {
            if len <= 0.0 || max == 0 {
                return 0;
            }
            let r = ((v - origin) / len * f32::from(max)).floor();
            r.clamp(0.0, f32::from(max - 1)) as u16
        };
        (
            map(px, self.x, self.w, self.remote_w),
            map(py, self.y, self.h, self.remote_h),
        )
    }

    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && py >= self.y && px < self.x + self.w && py < self.y + self.h
    }
}

#[cfg(test)]
mod tests {
    use super::Fit;

    #[test]
    fn local_zoom_keeps_remote_size_and_maps_the_centre() {
        let fit = Fit::new(100.0, 100.0, 200, 100);
        let zoomed = Fit::zoomed(100.0, 100.0, 200, 100, Some(100));

        assert_eq!(fit, Fit::zoomed(100.0, 100.0, 200, 100, None));
        assert_eq!((zoomed.remote_w, zoomed.remote_h), (200, 100));
        assert_eq!(
            (zoomed.x, zoomed.y, zoomed.w, zoomed.h),
            (-50.0, 0.0, 200.0, 100.0)
        );
        assert_eq!(zoomed.to_remote(50.0, 50.0), (100, 50));
        assert_eq!(fit.to_remote(25.0, 50.0), (50, 50));
        assert_eq!(zoomed.to_remote(25.0, 50.0), (75, 50));
    }
}
