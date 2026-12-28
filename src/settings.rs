//! Native preferences panel. Stage changes until the user closes the panel.
use crate::{config::Config, desktop, paint::Icon, wide};
use std::{
    mem::zeroed,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Gdi::*, GdiPlus::*},
    System::LibraryLoader::GetModuleHandleW,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

struct Box2(i32, i32, i32, i32);
enum Style {
    Symbol,
    Title,
    Bold,
    Left,
    Center,
    Right,
}
struct Canvas {
    dc: HDC,
    scale: f64,
}
impl Canvas {
    fn px(&self, v: i32) -> i32 {
        (self.scale * v as f64).round() as i32
    }
    fn rect(&self, b: Box2) -> RECT {
        RECT {
            left: self.px(b.0),
            top: self.px(b.1),
            right: self.px(b.0 + b.2),
            bottom: self.px(b.1 + b.3),
        }
    }
    fn color(rgb: u32) -> u32 {
        rgb.swap_bytes() >> 8
    }

    fn fill(&self, b: Box2, color: u32) {
        unsafe {
            let brush = CreateSolidBrush(Self::color(color));
            FillRect(self.dc, &self.rect(b), brush);
            DeleteObject(brush);
        }
    }
    fn round(&self, b: Box2, r: i32, color: u32) {
        let rect = self.rect(b);
        let x = rect.left;
        let y = rect.top;
        let d = self
            .px(2 * r)
            .min(rect.right - x)
            .min(rect.bottom - y)
            .max(1);
        let right = rect.right - d;
        let bottom = rect.bottom - d;
        unsafe {
            let mut g = null_mut();
            let mut path = null_mut();
            let mut brush = null_mut();
            if GdipCreateFromHDC(self.dc, &mut g) != 0 {
                return;
            }
            GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
            if GdipCreatePath(FillModeAlternate, &mut path) == 0 {
                for (left, top, angle) in [
                    (x, y, 180.),
                    (right, y, 270.),
                    (right, bottom, 0.),
                    (x, bottom, 90.),
                ] {
                    GdipAddPathArcI(path, left, top, d, d, angle, 90.);
                }
                GdipClosePathFigure(path);
                if GdipCreateSolidFill(0xff000000 | color, &mut brush) == 0 {
                    GdipFillPath(g, brush.cast(), path);
                    GdipDeleteBrush(brush.cast());
                }
                GdipDeletePath(path);
            }
            GdipDeleteGraphics(g);
        }
    }
    fn label(&self, text: &str, b: Box2, size: i32, color: u32, style: Style) {
        let (face, weight, align) = match style {
            Style::Symbol => ("Segoe MDL2 Assets", 400, DT_CENTER),
            Style::Title => ("Segoe UI Semibold", 600, DT_LEFT),
            Style::Bold => ("Microsoft YaHei UI", 600, DT_LEFT),
            Style::Left => ("Microsoft YaHei UI", 400, DT_LEFT),
            Style::Center => ("Microsoft YaHei UI", 400, DT_CENTER),
            Style::Right => ("Microsoft YaHei UI", 400, DT_RIGHT),
        };
        unsafe {
            let font = CreateFontW(
                -self.px(size),
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                DEFAULT_CHARSET as _,
                0,
                0,
                CLEARTYPE_QUALITY as _,
                0,
                wide(face).as_ptr(),
            );
            let old = SelectObject(self.dc, font);
            SetTextColor(self.dc, Self::color(color));
            DrawTextW(
                self.dc,
                wide(text).as_ptr(),
                -1,
                &mut self.rect(b),
                DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS | align,
            );
            SelectObject(self.dc, old);
            DeleteObject(font);
        }
    }

    fn icon(&self, h: HICON, x: i32, y: i32, size: i32) {
        unsafe {
            DrawIconEx(
                self.dc,
                self.px(x),
                self.px(y),
                h,
                self.px(size),
                self.px(size),
                0,
                null_mut(),
                DI_NORMAL,
            );
        }
    }
}

const TABS: [&str; 3] = ["鼠标与键盘", "界面外观", "场景与布局"];
const ROWS: [[(&str, &str); 5]; 3] = [
    [
        ("长按右键", "在光标附近呼出面板"),
        ("移动容差", "超出范围时保留右键拖动"),
        ("松手执行", "面板出现后滑到图标，松开右键执行"),
        ("右键呼出", "关闭时仍可从系统托盘打开面板"),
        ("本地诊断", "仅记录时间和事件类型"),
    ],
    [
        ("深色模式", "切换面板与设置的配色"),
        ("显示名称", "在图标下方显示应用和动作名称"),
        ("紧凑布局", "缩小间距，适合较小的屏幕"),
        ("搜索动作", "输入应用名、动作名或英文关键词"),
        ("收起面板", "钉住时也可用键盘关闭"),
    ],
    [
        ("跟随前台程序", "自动切换浏览器、Excel 和文件管理器场景"),
        ("锁定场景", "在主面板点击小锁，保持当前场景"),
        ("整理面板", "点击顶部加号，拖动换位或添加应用"),
        ("重命名", "先选中一个图标"),
        ("撤销编辑", "恢复上次换位、改名、替换或移除"),
    ],
];
struct Settings {
    cfg: Config,
    scale: f64,
    tab: usize,
    focus: usize,
    drag: Option<usize>,
    mark: Icon,
}
impl Settings {
    fn rows(&self) -> usize {
        [5, 3, 1][self.tab]
    }
    fn change(&mut self, row: usize, x: Option<i32>, dir: i32) {
        let c = &mut self.cfg;
        let adjusted = |n: i32, lo: i32, hi: i32, step: i32| {
            if let Some(x) = x {
                lo + (((x - 465).clamp(0, 111) * ((hi - lo) / step) + 55) / 111) * step
            } else {
                (n + dir * step).clamp(lo, hi)
            }
        };
        match (self.tab, row) {
            (0, 0) => c.hold_ms = adjusted(c.hold_ms as i32, 200, 1000, 50) as u32,
            (0, 1) => c.tolerance = adjusted(c.tolerance, 2, 32, 1),
            (0, 2) => c.slide = !c.slide,
            (0, 3) => c.enabled = !c.enabled,
            (0, 4) => c.diagnostics = !c.diagnostics,
            (1, 0) => c.dark = !c.dark,
            (1, 1) => c.labels = !c.labels,
            (1, 2) => c.compact = !c.compact,
            (2, 0) => {
                c.follow = !c.follow;
                c.locked = None;
            }
            _ => {}
        }
    }
    fn hit(&self, x: i32, y: i32) -> Option<usize> {
        if (622..669).contains(&x) && (15..60).contains(&y) {
            return Some(8);
        }
        if (12..176).contains(&x) && (73..210).contains(&y) {
            return Some(((y - 73) / 46) as usize);
        }
        (0..self.rows())
            .find(|i| {
                let y0 = 75 + *i as i32 * 74 + if *i >= 3 { 16 } else { 0 };
                (214..658).contains(&x)
                    && (y0..y0 + 74).contains(&y)
                    && (self.tab != 0 || *i >= 2 || (448..596).contains(&x))
            })
            .map(|i| i + 3)
    }
    unsafe fn draw(&self, hwnd: HWND, dest: HDC) {
        let dc = CreateCompatibleDC(dest);
        let c = Canvas {
            dc,
            scale: self.scale,
        };
        let (w, h) = (c.px(686), c.px(488));
        let bmp = CreateCompatibleBitmap(dest, w, h);
        let old = SelectObject(dc, bmp);
        SetBkMode(dc, TRANSPARENT as _);
        let (bg, side, surface, text, muted, tint, accent, line, off) = if self.cfg.dark {
            (
                0x192430, 0x18202b, 0x24313f, 0xf6fafd, 0xb0bfd2, 0x244943, 0x71dfc4, 0x364453,
                0x526478,
            )
        } else {
            (
                0xe8f2f8, 0xe1eaee, 0xf8fbfd, 0x142232, 0x516579, 0xc4e4df, 0x007767, 0xd9e4e9,
                0x8896a7,
            )
        };
        c.fill(Box2(0, 0, 686, 488), bg);
        c.fill(Box2(0, 0, 188, 488), side);
        c.fill(Box2(187, 0, 1, 488), line);
        c.icon(self.mark.handle(), 20, 25, 25);
        c.label("MicaDeck", Box2(55, 18, 124, 38), 17, text, Style::Title);
        c.label(
            TABS[self.tab],
            Box2(214, 18, 330, 38),
            18,
            text,
            Style::Bold,
        );
        for (i, label) in TABS.iter().enumerate() {
            let y = 73 + i as i32 * 46;
            let active = self.tab == i;
            if active {
                c.round(Box2(12, y, 164, 41), 10, tint);
            }
            let col = if active { accent } else { text };
            c.label(
                ["\u{e962}", "\u{e7f4}", "\u{e80a}"][i],
                Box2(19, y, 30, 41),
                16,
                col,
                Style::Symbol,
            );
            c.label(
                label,
                Box2(54, y, 116, 41),
                14,
                col,
                if active { Style::Bold } else { Style::Left },
            );
        }
        c.label(
            "v0.2.0  ·  Windows",
            Box2(23, 438, 162, 36),
            12,
            muted,
            Style::Left,
        );
        c.label("\u{e711}", Box2(623, 17, 42, 42), 14, muted, Style::Symbol);
        for (y, h) in [(75, 222), (313, 136)] {
            c.round(Box2(213, y - 1, 446, h + 2), 17, line);
            c.round(Box2(214, y, 444, h), 16, surface);
        }
        for (i, (name, desc)) in ROWS[self.tab].iter().enumerate() {
            let y = 75 + i as i32 * 74 + if i >= 3 { 16 } else { 0 };
            if i != 0 && i != 3 {
                c.fill(Box2(230, y, 412, 1), line);
            }
            if i == self.focus {
                c.round(Box2(216, y + 20, 3, 32), 1, accent);
            }
            c.label(name, Box2(230, y + 13, 302, 24), 14, text, Style::Bold);
            c.label(desc, Box2(230, y + 37, 330, 22), 12, muted, Style::Left);
            if self.tab == 0 && i <= 1 {
                let (value, bar) = if i == 0 {
                    (
                        format!("{} ms", self.cfg.hold_ms),
                        (self.cfg.hold_ms as i32 - 200) * 111 / 800,
                    )
                } else {
                    (
                        format!("{} px", self.cfg.tolerance),
                        (self.cfg.tolerance - 2) * 111 / 30,
                    )
                };
                c.round(Box2(465, y + 34, 111, 7), 4, line);
                if bar > 0 {
                    c.round(Box2(465, y + 34, bar, 7), 4, accent);
                }
                c.round(Box2(457 + bar, y + 30, 16, 16), 8, accent);
                c.label(&value, Box2(580, y + 13, 62, 48), 13, accent, Style::Right);
            } else if i < self.rows() {
                let on = match self.tab {
                    0 => [self.cfg.slide, self.cfg.enabled, self.cfg.diagnostics][i - 2],
                    1 => [self.cfg.dark, self.cfg.labels, self.cfg.compact][i],
                    _ => self.cfg.follow,
                };
                c.round(Box2(600, y + 24, 42, 24), 12, if on { accent } else { off });
                c.round(
                    Box2(if on { 621 } else { 603 }, y + 27, 18, 18),
                    9,
                    if on && self.cfg.dark { bg } else { 0xffffff },
                );
            } else {
                let tag = match (self.tab, i) {
                    (1, 3) => "Ctrl + K",
                    (1, 4) => "Esc",
                    (2, 1) => "锁定",
                    (2, 2) => "+",
                    (2, 3) => "F2",
                    _ => "Ctrl + Z",
                };
                c.round(Box2(574, y + 22, 68, 27), 7, bg);
                c.label(tag, Box2(574, y + 22, 68, 27), 12, text, Style::Center);
            }
        }
        c.label(
            "关闭时保存   ·   Esc 取消",
            Box2(214, 454, 442, 28),
            12,
            muted,
            Style::Right,
        );
        BitBlt(dest, 0, 0, w, h, dc, 0, 0, SRCCOPY);
        SelectObject(dc, old);
        DeleteObject(bmp);
        DeleteDC(dc);
        let _ = hwnd;
    }
}

pub unsafe fn open(owner: HWND, cfg: Config) -> Result<Option<Config>, String> {
    let mut s = Settings {
        cfg,
        scale: 1.,
        tab: 0,
        focus: usize::MAX,
        drag: None,
        mark: Icon::brand(48),
    };
    match DialogBoxParamW(
        GetModuleHandleW(null()),
        102usize as _,
        owner,
        Some(proc),
        (&mut s as *mut Settings) as isize,
    ) {
        1 => Result::Ok(Some(s.cfg)),
        -1 => Err("无法显示设置".into()),
        _ => Result::Ok(None),
    }
}
unsafe extern "system" fn proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> isize {
    if msg == WM_INITDIALOG {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, l);
        SetWindowTextW(hwnd, wide("MicaDeck 设置").as_ptr());
        let mut rect = zeroed();
        GetWindowRect(GetParent(hwnd), &mut rect);
        let mid = POINT {
            x: (rect.left + rect.right) / 2,
            y: (rect.top + rect.bottom) / 2,
        };
        let (work, dpi) = desktop::placement(mid);
        let scale = (dpi as f64 / 96.)
            .min((work.right - work.left) as f64 / 686.)
            .min((work.bottom - work.top) as f64 / 488.);
        (*(l as *mut Settings)).scale = scale;
        let (width, height) = ((686. * scale).round() as i32, (488. * scale).round() as i32);
        let x = (mid.x - width / 2).clamp(work.left, work.right - width);
        let y = (mid.y - height / 2).clamp(work.top, work.bottom - height);
        SetWindowPos(hwnd, HWND_TOPMOST, x, y, width, height, 0);
        desktop::rounded(hwnd, width, height, (44. * scale) as i32);
        return 1;
    }
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Settings;
    if ptr.is_null() {
        return 0;
    }
    let s = &mut *ptr;
    match msg {
        WM_PAINT => {
            let mut ps = zeroed();
            let dest = BeginPaint(hwnd, &mut ps);
            s.draw(hwnd, dest);
            EndPaint(hwnd, &ps);
        }
        WM_PRINTCLIENT if w != 0 => s.draw(hwnd, w as HDC),
        WM_ERASEBKGND => return 1,
        WM_CLOSE | WM_COMMAND if msg == WM_CLOSE || matches!(w & 0xffff, 1 | 2) => {
            EndDialog(
                hwnd,
                if msg == WM_COMMAND && w & 0xffff == 2 {
                    0
                } else {
                    1
                },
            );
        }
        WM_LBUTTONDOWN | WM_MOUSEMOVE => {
            let x = (l as i16 as f64 / s.scale) as i32;
            let y = ((l >> 16) as i16 as f64 / s.scale) as i32;
            if msg == WM_MOUSEMOVE {
                if let Some(i) = s.drag {
                    s.change(i, Some(x), 0);
                } else {
                    SetCursor(LoadCursorW(
                        null_mut(),
                        if s.hit(x, y).is_some() {
                            IDC_HAND
                        } else {
                            IDC_ARROW
                        },
                    ));
                    return 0;
                }
            } else {
                match s.hit(x, y) {
                    Some(8) => {
                        EndDialog(hwnd, 1);
                        return 1;
                    }
                    Some(i) if i < 3 => {
                        s.tab = i;
                        s.focus = usize::MAX;
                    }
                    Some(i) => {
                        s.focus = i - 3;
                        s.change(i - 3, Some(x), 1);
                        if s.tab == 0 && i < 5 {
                            s.drag = Some(i - 3);
                            SetCapture(hwnd);
                        }
                    }
                    None if y < 65 => {
                        SendMessageW(hwnd, WM_NCLBUTTONDOWN, HTCAPTION as usize, 0);
                        return 1;
                    }
                    _ => return 0,
                }
            }
            InvalidateRect(hwnd, null(), 0);
        }
        WM_CAPTURECHANGED | WM_LBUTTONUP => {
            s.drag = None;
            if GetCapture() == hwnd {
                ReleaseCapture();
            }
        }
        WM_KEYDOWN => {
            match w as u16 {
                VK_LEFT | VK_RIGHT => {
                    s.tab = (s.tab + if w == VK_LEFT as usize { 2 } else { 1 }) % 3;
                    s.focus = 0;
                }
                VK_UP | VK_DOWN => {
                    s.focus = if s.focus == usize::MAX {
                        0
                    } else {
                        (s.focus + if w == VK_UP as usize { s.rows() - 1 } else { 1 }) % s.rows()
                    };
                }
                VK_SPACE | VK_OEM_PLUS | VK_OEM_MINUS if s.focus < s.rows() => s.change(
                    s.focus,
                    None,
                    if w == VK_OEM_MINUS as usize { -1 } else { 1 },
                ),
                _ => return 0,
            }
            InvalidateRect(hwnd, null(), 0);
        }
        _ => return 0,
    }
    1
}
