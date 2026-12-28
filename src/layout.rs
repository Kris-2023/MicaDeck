//! All hit testing and drawing use the same logical pixel coordinates.
pub const WIDTH: i32 = 384;
pub const HEIGHT: i32 = 444;
pub const GRID_Y: i32 = 62;
const PAD: i32 = 14;
const STEP: i32 = 90;
pub const ROW: i32 = 84;
pub const SETTINGS_Y: i32 = 68;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Box2(pub i32, pub i32, pub i32, pub i32);

impl Box2 {
    pub fn contains(self, x: i32, y: i32) -> bool {
        x >= self.0 && x < self.0 + self.2 && y >= self.1 && y < self.1 + self.3
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Cell(usize),
    Gear,
    Close,
    Enable,
    Faster,
    Slower,
    Less,
    More,
    Logs,
    Back,
}

impl Target {
    pub fn area(self) -> Box2 {
        use Target::*;
        match self {
            Cell(i) => Box2(
                PAD + (i % 4) as i32 * STEP,
                GRID_Y + (i / 4) as i32 * ROW,
                86,
                80,
            ),
            Gear => Box2(294, 13, 34, 34),
            Close => Box2(334, 13, 34, 34),
            Enable => Box2(16, SETTINGS_Y, 352, 70),
            Faster => Box2(222, SETTINGS_Y + 100, 34, 34),
            Slower => Box2(320, SETTINGS_Y + 100, 34, 34),
            Less => Box2(222, SETTINGS_Y + 180, 34, 34),
            More => Box2(320, SETTINGS_Y + 180, 34, 34),
            Logs => Box2(16, SETTINGS_Y + 240, 352, 70),
            Back => Box2(16, 13, 34, 34),
        }
    }
}

pub fn controls(settings: bool) -> Vec<Target> {
    use Target::*;
    if settings {
        vec![Enable, Faster, Slower, Less, More, Logs, Back, Close]
    } else {
        (0..16).map(Cell).chain([Gear, Close]).collect()
    }
}

pub fn hit(settings: bool, x: i32, y: i32) -> Option<Target> {
    controls(settings)
        .into_iter()
        .find(|a| a.area().contains(x, y))
}

#[derive(Clone, Copy, Debug)]
pub struct Placement {
    pub bounds: Box2,
    pub scale: f64,
}

pub fn px(scale: f64, v: i32) -> i32 {
    (v as f64 * scale).round() as i32
}

/// Work areas may have negative origins and taskbars on any side.
pub fn place(work: Box2, at: (i32, i32), dpi: u32) -> Placement {
    let Box2(x, y, w, h) = work;
    let scale = (dpi.max(1) as f64 / 96.0)
        .min(w.max(1) as f64 / WIDTH as f64)
        .min(h.max(1) as f64 / HEIGHT as f64);
    let width = px(scale, WIDTH);
    let height = px(scale, HEIGHT);
    let left = (at.0 - width / 2).clamp(x, (x + w - width).max(x));
    let top = (at.1 - height / 2).clamp(y, (y + h - height).max(y));
    Placement {
        bounds: Box2(left, top, width, height),
        scale,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_cell_center_is_clickable() {
        for settings in [false, true] {
            for c in controls(settings) {
                let Box2(x, y, w, h) = c.area();
                assert_eq!(hit(settings, x + w / 2, y + h / 2), Some(c));
                assert!(x >= 0 && x + w <= WIDTH && y >= 0 && y + h <= HEIGHT);
            }
        }
        assert_eq!(hit(false, 102, 100), None);
        assert_eq!(hit(false, -1, 100), None);
    }

    #[test]
    fn never_crosses_work_area() {
        for Box2(x, y, w, h) in [
            Box2(-1920, -800, 1920, 1040),
            Box2(20, 50, 1230, 672),
            Box2(0, 0, 300, 375),
        ] {
            for dpi in [96, 120, 144, 168, 192, 240] {
                for at in [
                    (x, y),
                    (x + w, y + h),
                    (x + w, y),
                    (x, y + h),
                    (x + w / 2, y + h / 2),
                ] {
                    let Box2(l, t, cx, cy) = place(Box2(x, y, w, h), at, dpi).bounds;
                    assert!(l >= x && t >= y && l + cx <= x + w && t + cy <= y + h);
                    assert!(cx > 0 && cy > 0);
                }
            }
        }
    }

    #[test]
    fn scales_and_centers_on_pointer() {
        assert_eq!(
            place(Box2(-1920, -500, 1920, 1200), (-700, 100), 144).bounds,
            Box2(-988, -233, 576, 666)
        );
    }
}
