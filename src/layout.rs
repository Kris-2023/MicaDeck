//! The painter, pointer hit tests and keyboard navigation share device-pixel rectangles.
use windows_sys::Win32::Foundation::{POINT, RECT};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    None,
    Search,
    Edit,
    Pin,
    Settings,
    Close,
    Cell(usize),
    GlobalPage(usize),
    Page(usize),
    Scene,
    Lock,
    Prev,
    Next,
    Undo,
}

pub(crate) const TOOLS: [Hit; 5] = [Hit::Search, Hit::Edit, Hit::Pin, Hit::Settings, Hit::Close];

#[derive(Clone, Copy, Debug)]
pub struct Layout {
    pub width: i32,
    pub height: i32,
    pub dpi: u32,
    pub(crate) compact: bool,
    pub(crate) labels: bool,
    // Dimensions below are in DIPs. Round edges (not widths) at fractional monitor scales.
    width_dip: i32,
    row: i32,
    divider: i32,
}

impl Layout {
    pub fn new(dpi: u32, compact: bool, labels: bool) -> Self {
        let row = if compact { 71 } else { 82 } - if labels { 0 } else { 18 };
        let mut layout = Self {
            width: 0,
            height: 0,
            dpi: dpi.clamp(1, 960),
            compact,
            labels,
            width_dip: if compact { 352 } else { 394 },
            row,
            divider: 81 + 2 * row,
        };
        layout.width = layout.px(layout.width_dip);
        layout.height = layout.px(157 + 4 * row);
        layout
    }

    pub fn fit(self, work: RECT) -> Self {
        let max_dpi = |pixels: i32, dip: i32| (pixels.max(1) as u64 * 96 / dip as u64) as u32;
        let dpi = self
            .dpi
            .min(max_dpi(work.right - work.left, self.width_dip))
            .min(max_dpi(work.bottom - work.top, 157 + 4 * self.row));
        Self::new(dpi, self.compact, self.labels)
    }

    pub(crate) fn px(&self, dip: i32) -> i32 {
        (dip * self.dpi as i32 + 48) / 96
    }

    pub(crate) fn divider(&self) -> i32 {
        self.px(self.divider)
    }

    pub fn lower(&self, y: i32) -> bool {
        y >= self.divider()
    }

    fn rect(&self, x: i32, y: i32, w: i32, h: i32) -> RECT {
        RECT {
            left: self.px(x),
            top: self.px(y),
            right: self.px(x + w),
            bottom: self.px(y + h),
        }
    }

    pub(crate) fn area(&self, hit: Hit) -> RECT {
        let w = self.width_dip;
        let y = self.divider + 10;
        match hit {
            Hit::Search | Hit::Edit | Hit::Pin | Hit::Settings | Hit::Close => {
                let index = TOOLS.iter().position(|&t| t == hit).unwrap() as i32;
                self.rect(w - 174 + 32 * index, 16, 31, 31)
            }
            // Undo temporarily replaces the title. It never covers a live cell.
            Hit::Undo => self.rect(15, 14, w - 195, 35),
            Hit::Scene => self.rect(16, y, 121, 28),
            Hit::Lock => self.rect(140, y + 1, 25, 26),
            Hit::Prev => self.rect(w - 70, y + 1, 25, 26),
            Hit::Next => self.rect(w - 44, y + 1, 25, 26),
            Hit::Cell(i) if i < 16 => {
                let row = (i % 8 / 4) as i32;
                let col = (i % 4) as i32;
                let x = |n| 14 + ((w - 24) * n + 2) / 4;
                let top = if i < 8 { 57 } else { self.divider + 44 };
                self.rect(
                    x(col),
                    top + (self.row + 2) * row,
                    x(col + 1) - x(col) - 4,
                    self.row,
                )
            }
            Hit::Page(i) | Hit::GlobalPage(i) if i < 2 => {
                let top = if matches!(hit, Hit::GlobalPage(_)) {
                    57
                } else {
                    self.divider + 44
                };
                self.rect(w / 2 - 15 + 15 * i as i32, top + 2 * self.row + 2, 15, 19)
            }
            _ => self.rect(0, 0, 0, 0),
        }
    }

    pub fn center(&self, hit: Hit) -> (i32, i32) {
        if hit == Hit::None {
            return (self.width / 2, self.px(self.divider + 24));
        }
        let r = self.area(hit);
        ((r.left + r.right) / 2, (r.top + r.bottom) / 2)
    }

    pub fn hit(&self, x: i32, y: i32) -> Hit {
        use Hit::*;
        TOOLS
            .into_iter()
            .chain([Undo, Scene, Lock, Prev, Next])
            .chain((0..2).map(GlobalPage))
            .chain((0..2).map(Page))
            .chain((0..16).map(Cell))
            .find(|&h| {
                let r = self.area(h);
                x >= r.left && x < r.right && y >= r.top && y < r.bottom
            })
            .unwrap_or(None)
    }
}

/// Center on the neutral strip whenever possible, including on negative-origin monitors.
pub fn position(anchor: POINT, work: RECT, layout: &Layout) -> (i32, i32) {
    let (x, y) = layout.center(Hit::None);
    (
        (anchor.x - x).clamp(work.left, (work.right - layout.width).max(work.left)),
        (anchor.y - y).clamp(work.top, (work.bottom - layout.height).max(work.top)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_and_navigation_share_hit_rectangles() {
        use Hit::*;
        for dpi in [96, 120, 144, 168, 192, 240, 288] {
            for compact in [true, false] {
                for labels in [true, false] {
                    let l = Layout::new(dpi, compact, labels);
                    for t in TOOLS
                        .into_iter()
                        .chain([
                            Undo,
                            Scene,
                            Lock,
                            Prev,
                            Next,
                            GlobalPage(0),
                            GlobalPage(1),
                            Page(0),
                            Page(1),
                            None,
                        ])
                        .chain((0..16).map(Cell))
                    {
                        let (x, y) = l.center(t);
                        assert!((0..l.width).contains(&x) && (0..l.height).contains(&y));
                        assert_eq!(l.hit(x, y), t);
                    }
                    assert!(!l.lower(l.center(Cell(7)).1));
                    assert!(l.lower(l.center(Cell(8)).1));
                    let r = l.area(Cell(0));
                    assert_eq!(l.hit(r.right, r.top), None);
                    assert_eq!(l.hit(-1, r.top), None);
                }
            }
        }
    }

    #[test]
    fn neutral_origin_and_prototype_dimensions() {
        let l = Layout::new(96, false, true);
        assert_eq!((l.width, l.height), (394, 485));
        assert_eq!(l.center(Hit::None), (197, 269));
        let work = RECT {
            left: -1920,
            top: -500,
            right: 0,
            bottom: 700,
        };
        assert_eq!(position(POINT { x: -700, y: 100 }, work, &l), (-897, -169));
    }

    #[test]
    fn fits_negative_and_small_work_areas() {
        for (left, top, w, h) in [
            (-1920, -800, 1920, 1040),
            (20, 50, 1230, 672),
            (0, 0, 300, 375),
        ] {
            let work = RECT {
                left,
                top,
                right: left + w,
                bottom: top + h,
            };
            for dpi in [96, 120, 144, 192, 240] {
                let l = Layout::new(dpi, false, true).fit(work);
                for (x, y) in [
                    (left, top),
                    (left + w, top + h),
                    (left + w, top),
                    (left, top + h),
                ] {
                    let (a, b) = position(POINT { x, y }, work, &l);
                    assert!(
                        a >= left
                            && b >= top
                            && a + l.width <= work.right
                            && b + l.height <= work.bottom
                    );
                }
            }
        }
    }
}
