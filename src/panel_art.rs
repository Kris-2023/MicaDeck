//! Resolution independent action icons. Paths use a common 24 × 24 unit canvas.
use super::*;

struct Shape {
    path: *mut GpPath,
    x: f32,
    y: f32,
    scale: f32,
}

impl Drop for Shape {
    fn drop(&mut self) {
        unsafe {
            GdipDeletePath(self.path);
        }
    }
}

impl Shape {
    fn new(x: f32, y: f32, scale: f32) -> Option<Self> {
        let mut path = null_mut();
        if unsafe { GdipCreatePath(FillModeAlternate, &mut path) } != 0 {
            return None;
        }
        Some(Self { path, x, y, scale })
    }

    fn panel(r: RECT, radius: f32) -> Option<Self> {
        let s = Self::new(r.left as f32, r.top as f32, 1.)?;
        s.boxed(
            0.,
            0.,
            (r.right - r.left) as f32,
            (r.bottom - r.top) as f32,
            radius,
        );
        Some(s)
    }

    fn boxed(&self, x: f32, y: f32, w: f32, h: f32, r: f32) {
        let d = (2. * r).min(w).min(h);
        if d <= 0. {
            unsafe {
                GdipAddPathRectangle(
                    self.path,
                    self.x + x * self.scale,
                    self.y + y * self.scale,
                    w * self.scale,
                    h * self.scale,
                );
            }
            return;
        }
        unsafe {
            GdipStartPathFigure(self.path);
        }
        for (left, top, start) in [
            (x, y, 180.),
            (x + w - d, y, 270.),
            (x + w - d, y + h - d, 0.),
            (x, y + h - d, 90.),
        ] {
            self.arc(left, top, d, d, start, 90.);
        }
        unsafe {
            GdipClosePathFigure(self.path);
        }
    }

    fn arc(&self, x: f32, y: f32, w: f32, h: f32, start: f32, sweep: f32) {
        let s = self.scale;
        unsafe {
            GdipAddPathArc(
                self.path,
                self.x + x * s,
                self.y + y * s,
                w * s,
                h * s,
                start,
                sweep,
            );
        }
    }

    fn circle(&self, cx: f32, cy: f32, r: f32) {
        let s = self.scale;
        unsafe {
            GdipAddPathEllipse(
                self.path,
                self.x + (cx - r) * s,
                self.y + (cy - r) * s,
                r * 2. * s,
                r * 2. * s,
            );
        }
    }

    fn line<const N: usize>(&self, points: [(i32, i32); N]) {
        let points = points.map(|(x, y)| PointF {
            X: self.x + x as f32 * self.scale,
            Y: self.y + y as f32 * self.scale,
        });
        unsafe {
            GdipStartPathFigure(self.path);
            GdipAddPathLine2(self.path, points.as_ptr(), N as i32);
        }
    }

    fn fill(&self, g: *mut GpGraphics, color: u32) {
        let mut brush = null_mut();
        unsafe {
            if GdipCreateSolidFill(color, &mut brush) == 0 {
                GdipFillPath(g, brush.cast(), self.path);
                GdipDeleteBrush(brush.cast());
            }
        }
    }

    fn shade(&self, g: *mut GpGraphics, r: RECT, a: u32, b: u32, angle: f32) {
        let bounds = RectF {
            X: r.left as f32,
            Y: r.top as f32,
            Width: (r.right - r.left) as f32,
            Height: (r.bottom - r.top) as f32,
        };
        let mut brush = null_mut();
        unsafe {
            if GdipCreateLineBrushFromRectWithAngle(
                &bounds,
                a,
                b,
                angle,
                0,
                WrapModeTileFlipXY,
                &mut brush,
            ) == 0
            {
                GdipFillPath(g, brush.cast(), self.path);
                GdipDeleteBrush(brush.cast());
            } else {
                self.fill(g, a);
            }
        }
    }

    fn stroke(&self, g: *mut GpGraphics, color: u32, width: f32, dashed: bool) {
        let mut pen = null_mut();
        unsafe {
            if GdipCreatePen1(color, width, UnitPixel, &mut pen) == 0 {
                GdipSetPenLineCap197819(pen, LineCapRound, LineCapRound, DashCapRound);
                GdipSetPenLineJoin(pen, LineJoinRound);
                if dashed {
                    GdipSetPenDashStyle(pen, DashStyleDash);
                }
                GdipDrawPath(g, pen, self.path);
                GdipDeletePen(pen);
            }
        }
    }
}

impl Canvas<'_> {
    pub(super) fn background(&self) {
        let r = rect(0, 0, self.layout.width, self.layout.height);
        let [left, right, base] = self.p.tint;
        if let Some(s) = Shape::panel(r, 0.) {
            s.shade(self.g, r, left, right, 0.);
            let lower = RECT {
                top: r.bottom * 2 / 5,
                ..r
            };
            if let Some(bottom) = Shape::panel(lower, 0.) {
                bottom.shade(self.g, lower, base & 0xffffff, base, 90.);
            }
        }
        if let Some(edge) = Shape::panel(r, self.px(25) as f32) {
            edge.stroke(self.g, self.p.edge, 2., false);
        }
    }

    pub(super) fn round(&self, r: RECT, radius: i32, color: u32) {
        if let Some(s) = Shape::panel(r, self.px(radius) as f32) {
            s.fill(self.g, color);
        }
    }

    pub(super) fn outline(&self, r: RECT, radius: i32, color: u32) {
        if let Some(s) = Shape::panel(r, self.px(radius) as f32) {
            s.stroke(self.g, color, self.px(1).max(1) as f32, true);
        }
    }

    pub(super) fn tile(&self, r: RECT, id: &str) {
        let (top, base) = match id {
            "restore" | "unit" | "filter" | "new" | "history" => (0xff10bdac, 0xff02887e),
            "find" | "chart" | "rename" | "notepad" => (0xffa183ff, 0xff7048e6),
            "screen" | "excel_new" | "task" => (0xffff7e9b, 0xffe63966),
            "save" | "price" | "excel_find" | "up" | "amazon" => (0xffffbb49, 0xfff58420),
            "tabs" | "format" | "preview" | "desktop" => (0xff36b9fb, 0xff1380dc),
            "downloads" | "sum" | "files_new" | "shopify" => (0xff57c37f, 0xff169858),
            "calc" | "properties" | "settings" | "app" => (0xff8995ac, 0xff515f75),
            "refresh" | "recent" | "excel_print" => (0xff7c8cff, 0xff4a53d2),
            _ => (0xff508fff, 0xff2261e4),
        };
        let size = r.right - r.left;
        let radius = size as f32 * 0.28;
        let Some(shape) = Shape::panel(r, radius) else {
            return;
        };
        // Several translucent rings give the tiles a soft contact shadow.
        let y = self.px(2);
        let shadow = RECT {
            top: r.top + y,
            bottom: r.bottom + y,
            ..r
        };
        for d in [0, 1, 2, 3] {
            let spread = self.px(d);
            if let Some(s) = Shape::panel(inset(shadow, -spread), radius + spread as f32) {
                s.fill(self.g, base & 0x09ffffff);
            }
        }
        shape.shade(self.g, r, top, base, 62.);
        shape.stroke(self.g, 0x25ffffff, self.px(1).max(1) as f32, false);
        self.glyph(id, inset(r, (size + 2) / 5), 0xffffffff);
    }

    pub(super) fn glyph(&self, id: &str, r: RECT, color: u32) {
        let scale = (r.right - r.left) as f32 / 24.;
        let Some(s) = Shape::new(r.left as f32, r.top as f32, scale) else {
            return;
        };
        icon_path(&s, id);
        s.stroke(self.g, color, (1.85 * scale).max(1.), false);
    }
}

fn icon_path(s: &Shape, id: &str) {
    match id {
        "search" | "find" | "excel_find" => {
            s.circle(10.5, 10.5, 7.5);
            s.line([(16, 16), (21, 21)]);
        }
        "check" => s.line([(4, 12), (9, 17), (20, 6)]),
        "plus" => {
            s.line([(5, 12), (19, 12)]);
            s.line([(12, 5), (12, 19)]);
        }
        "close" => {
            s.line([(6, 6), (18, 18)]);
            s.line([(6, 18), (18, 6)]);
        }
        "pin" => {
            s.line([
                (15, 3),
                (21, 9),
                (19, 10),
                (15, 14),
                (14, 19),
                (5, 10),
                (10, 9),
                (14, 5),
                (15, 3),
            ]);
            s.line([(10, 14), (3, 21)]);
        }
        "left" => s.line([(15, 5), (8, 12), (15, 19)]),
        "right" => s.line([(9, 5), (16, 12), (9, 19)]),
        "down" => s.line([(6, 9), (12, 15), (18, 9)]),
        "undo" => {
            s.line([(9, 5), (3, 11), (9, 17)]);
            s.line([(3, 11), (13, 11)]);
            s.arc(5., 11., 16., 16., 270., 90.);
        }
        "lock" | "unlock" => {
            s.boxed(5., 10., 14., 11., 2.5);
            s.line([(8, 10), (8, 7)]);
            s.arc(8., 3., 8., 8., 180., 180.);
            if id == "lock" {
                s.line([(16, 7), (16, 10)]);
            }
            s.line([(12, 14), (12, 17)]);
        }
        "settings" => {
            s.line([(3, 7), (6, 7)]);
            s.line([(12, 7), (21, 7)]);
            s.line([(3, 17), (12, 17)]);
            s.line([(18, 17), (21, 17)]);
            s.circle(9., 7., 3.);
            s.circle(15., 17., 3.);
        }
        "globe" => {
            s.circle(12., 12., 9.);
            s.line([(3, 12), (21, 12)]);
            unsafe {
                GdipStartPathFigure(s.path);
            }
            s.arc(8., 3., 8., 18., 0., 360.);
        }
        "clean" | "path" => {
            s.line([(10, 14), (14, 10)]);
            s.line([(10, 7), (13, 4)]);
            s.arc(11.5, 2.5, 10., 10., 225., 180.);
            s.line([(20, 11), (17, 14)]);
            s.line([(14, 17), (11, 20)]);
            s.arc(2.5, 11.5, 10., 10., 45., 180.);
            s.line([(4, 13), (7, 10)]);
        }
        "restore" | "refresh" => {
            s.arc(3.5, 3.5, 17., 17., 201., 302.);
            s.line([(4, 3), (4, 9), (10, 9)]);
            if id == "restore" {
                s.line([(12, 9), (12, 13), (15, 15)]);
            } else {
                s.line([(20, 21), (20, 15), (14, 15)]);
            }
        }
        "screen" => {
            s.line([(8, 3), (3, 3), (3, 8)]);
            s.line([(3, 16), (3, 21), (8, 21)]);
            s.line([(16, 3), (21, 3), (21, 8)]);
            s.line([(21, 16), (21, 21), (16, 21)]);
            s.boxed(6.5, 8., 11., 8., 1.5);
        }
        "tabs" => {
            s.boxed(3., 4., 18., 13., 2.);
            s.line([(6, 20), (15, 20)]);
            s.circle(13., 10.5, 3.5);
            s.line([(16, 13), (20, 18)]);
        }
        "downloads" => {
            s.line([(12, 3), (12, 15)]);
            s.line([(7, 10), (12, 15), (17, 10)]);
            s.line([(3, 15), (3, 20), (21, 20), (21, 15)]);
        }
        "save" => s.line([(5, 4), (19, 4), (19, 21), (12, 17), (5, 21), (5, 4)]),

        "shopify" => {
            s.line([(5, 8), (19, 8), (21, 21), (3, 21), (5, 8)]);
            s.line([(8, 11), (8, 7)]);
            s.arc(8., 3., 8., 8., 180., 180.);
            s.line([(16, 7), (16, 11)]);
        }
        "amazon" => {
            s.line([
                (3, 8),
                (12, 3),
                (21, 8),
                (21, 17),
                (12, 22),
                (3, 17),
                (3, 8),
                (12, 13),
                (21, 8),
            ]);
            s.line([(12, 13), (12, 22)]);
            s.line([(7, 6), (16, 11)]);
        }
        "price" => {
            s.line([(3, 4), (13, 4), (22, 13), (13, 22), (3, 12), (3, 4)]);
            s.circle(8., 8., 1.3);
        }
        "calc" => {
            s.boxed(4., 2., 16., 20., 3.);
            s.line([(8, 7), (16, 7)]);
            s.line([(16, 14), (16, 18)]);
            for (x, y) in [
                (8, 11),
                (12, 11),
                (16, 11),
                (8, 14),
                (12, 14),
                (8, 18),
                (12, 18),
            ] {
                s.circle(x as f32, y as f32, 0.2);
            }
        }
        "unit" => {
            s.line([(2, 15), (15, 2), (22, 9), (9, 22), (2, 15)]);
            s.line([(6, 11), (9, 14)]);
            s.line([(10, 7), (13, 10)]);
            s.line([(14, 3), (17, 6)]);
        }
        "notepad" | "properties" => {
            s.line([(5, 3), (14, 3), (19, 8), (19, 21), (5, 21), (5, 3)]);
            s.line([(14, 3), (14, 8), (19, 8)]);
            s.line([(9, 12), (15, 12)]);
            s.line([(9, 16), (15, 16)]);
        }
        "special" => {
            s.boxed(8., 8., 13., 13., 2.5);
            s.line([(5, 16), (3, 16), (3, 3), (16, 3), (16, 5)]);
        }
        "filter" => s.line([
            (3, 4),
            (21, 4),
            (14, 12),
            (14, 18),
            (10, 20),
            (10, 12),
            (3, 4),
        ]),
        "sum" => s.line([
            (18, 7),
            (18, 4),
            (6, 4),
            (13, 12),
            (6, 20),
            (18, 20),
            (18, 17),
        ]),
        "format" | "sheet" => {
            s.boxed(3., 4., 18., 16., 2.);
            s.line([(3, 9), (21, 9)]);
            s.line([(3, 14), (21, 14)]);
            s.line([(9, 4), (9, 20)]);
        }
        "chart" => {
            s.line([(4, 4), (4, 20), (21, 20)]);
            s.line([(8, 15), (8, 10)]);
            s.line([(13, 15), (13, 5)]);
            s.line([(18, 15), (18, 8)]);
        }
        "excel_new" => {
            s.boxed(4., 3., 16., 18., 2.);
            s.line([(8, 12), (16, 12)]);
            s.line([(12, 8), (12, 16)]);
        }
        "excel_print" => {
            s.line([(6, 7), (6, 3), (18, 3), (18, 7)]);
            s.line([(7, 17), (3, 17), (3, 8), (21, 8), (21, 17), (17, 17)]);
            s.boxed(7., 14., 10., 7., 1.);
            s.line([(16, 11), (17, 11)]);
        }
        "rename" => {
            s.line([(5, 15), (17, 3), (21, 7), (9, 19), (4, 20), (5, 15)]);
            s.line([(14, 6), (18, 10)]);
        }
        "up" => {
            s.line([(5, 11), (12, 4), (19, 11)]);
            s.line([(12, 4), (12, 20), (20, 20)]);
        }
        "new" | "folder" => {
            s.line([(3, 4), (10, 4), (13, 7), (21, 7), (21, 20), (3, 20), (3, 4)]);
            if id == "new" {
                s.line([(9, 13), (15, 13)]);
                s.line([(12, 10), (12, 16)]);
            } else {
                s.line([(3, 10), (21, 10)]);
            }
        }
        "preview" => {
            s.boxed(3., 4., 18., 16., 2.);
            s.line([(14, 4), (14, 20)]);
            s.line([(6, 8), (10, 8)]);
            s.line([(6, 12), (10, 12)]);
        }
        "recent" => {
            s.circle(12., 12., 9.);
            s.line([(12, 6), (12, 12), (16, 14)]);
        }
        "files_new" => {
            s.boxed(3., 4., 18., 16., 2.);
            s.line([(3, 8), (21, 8)]);
            s.line([(9, 14), (15, 14)]);
            s.line([(12, 11), (12, 17)]);
        }
        "history" => {
            s.boxed(5., 4., 14., 17., 2.);
            s.boxed(9., 2., 6., 4., 1.);
            s.line([(9, 11), (15, 11)]);
            s.line([(9, 15), (13, 15)]);
        }
        "desktop" => {
            s.boxed(2.5, 4., 19., 13., 2.5);
            s.line([(12, 17), (12, 20)]);
            s.line([(8, 20), (16, 20)]);
        }
        "task" => {
            s.boxed(3., 4., 18., 16., 2.);
            s.line([(3, 13), (7, 13), (10, 8), (14, 16), (16, 12), (21, 12)]);
        }
        _ => {
            for x in [3., 14.] {
                for y in [3., 14.] {
                    s.boxed(x, y, 7., 7., 2.);
                }
            }
        }
    }
}
