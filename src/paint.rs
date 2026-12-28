//! Double-buffered native panel. App icons are read from the user's own EXEs.
use crate::config::{validate_path, Config, Entry};
use crate::layout::{px, Box2, Target, HEIGHT, SETTINGS_Y, WIDTH};
use crate::wide;
use std::os::windows::ffi::OsStrExt;
use std::ptr::{null, null_mut};
use windows_sys::Win32::{
    Foundation::{HWND, RECT},
    Graphics::{Gdi::*, GdiPlus::*},
    UI::WindowsAndMessaging::*,
};

const INK: u32 = 0x192c2a;
const TEXT: u32 = 0x263937;
const MUTED: u32 = 0x596d6b;
const ACCENT: u32 = 0x087564;
const SOFT: u32 = 0xe2f4ed;
const BG: u32 = 0xf6f8f8;
const LINE: u32 = 0xdfe7e6;
const WHITE: u32 = 0xffffff;

pub struct GdiSession(usize);
impl GdiSession {
    pub fn start() -> Result<Self, String> {
        unsafe {
            let mut input: GdiplusStartupInput = std::mem::zeroed();
            input.GdiplusVersion = 1;
            let mut token = 0;
            if GdiplusStartup(&mut token, &input, null_mut()) != 0 {
                return Err("无法初始化图形组件".into());
            }
            Result::Ok(Self(token))
        }
    }
}
impl Drop for GdiSession {
    fn drop(&mut self) {
        unsafe { GdiplusShutdown(self.0) }
    }
}

pub struct Icon(pub HICON);
impl Drop for Icon {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                DestroyIcon(self.0);
            }
        }
    }
}

impl Icon {
    pub fn brand(size: i32) -> Self {
        unsafe {
            let module = windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(null());
            Self(LoadImageW(module, 1usize as _, IMAGE_ICON, size, size, 0))
        }
    }

    pub fn load(entry: Option<&Entry>) -> Self {
        let mut h = null_mut();
        if let Some(e) = entry.filter(|e| validate_path(&e.path)) {
            let file: Vec<u16> = e.path.as_os_str().encode_wide().chain(Some(0)).collect();
            unsafe {
                if PrivateExtractIconsW(file.as_ptr(), 0, 64, 64, &mut h, null_mut(), 1, 0) != 1 {
                    h = null_mut();
                }
            }
        }
        Self(h)
    }
}

#[derive(Default)]
pub struct View {
    pub settings: bool,
    pub hot: Option<Target>,
    pub pressed: Option<Target>,
    pub focus: Option<Target>,
}

impl View {
    fn active(&self, target: Target) -> bool {
        self.hot == Some(target) || self.focus == Some(target)
    }
}

struct Canvas {
    dc: HDC,
    scale: f64,
}
impl Canvas {
    fn px(&self, v: i32) -> i32 {
        px(self.scale, v)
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
    fn tool(&self, view: &View, t: Target, symbol: &str, size: i32) {
        let b = t.area();
        if view.active(t) {
            self.round(b, 9, 0xdceae7);
        }
        self.label(
            symbol,
            b,
            size,
            if view.active(t) { ACCENT } else { MUTED },
            Style::Symbol,
        );
    }

    fn grid(&self, v: &View, cfg: &Config, icons: &[Icon; 16]) {
        let empty = cfg.slots.iter().position(Option::is_none);
        for (index, entry) in cfg.slots.iter().enumerate() {
            let target = Target::Cell(index);
            let b = target.area();
            let Box2(x, y, _, _) = b;
            let hot = v.active(target);
            let bg = if v.pressed == Some(target) {
                0xcceae1
            } else if hot {
                SOFT
            } else if entry.is_some() {
                WHITE
            } else {
                0xeff3f2
            };
            if v.focus == Some(target) {
                self.round(b, 14, ACCENT);
                self.round(Box2(x + 2, y + 2, 82, 76), 12, bg);
            } else {
                self.round(b, 14, bg);
            }
            if let Some(item) = entry {
                let h = icons[index].0;
                if !h.is_null() {
                    self.icon(h, x + 25, y + 10, 36);
                } else {
                    self.round(Box2(x + 25, y + 10, 36, 36), 9, 0xe0ecea);
                    self.label(
                        "\u{e71d}",
                        Box2(x + 25, y + 10, 36, 36),
                        19,
                        ACCENT,
                        Style::Symbol,
                    );
                }
                self.label(
                    &item.name,
                    Box2(x + 4, y + 50, 78, 22),
                    13,
                    if hot { ACCENT } else { TEXT },
                    Style::Center,
                );
            } else {
                let hint = empty == Some(index) || hot;
                self.label(
                    "\u{e710}",
                    Box2(x, y + if hint { 9 } else { 20 }, 86, 40),
                    18,
                    if hint { ACCENT } else { 0x91a7a3 },
                    Style::Symbol,
                );
                if hint {
                    self.label(
                        "添加应用",
                        Box2(x, y + 50, 86, 22),
                        13,
                        ACCENT,
                        Style::Center,
                    );
                }
            }
        }
        self.fill(Box2(18, 405, 348, 1), LINE);
        self.round(
            Box2(22, 421, 8, 8),
            4,
            if cfg.enabled { 0x139678 } else { 0x889593 },
        );
        let state = if cfg.enabled {
            format!("长按右键  {} ms", cfg.hold_ms)
        } else {
            "长按已暂停".into()
        };
        self.label(&state, Box2(38, 408, 170, 32), 12, MUTED, Style::Left);
        self.label(
            "右键编辑应用",
            Box2(215, 408, 147, 32),
            12,
            MUTED,
            Style::Right,
        );
    }

    fn settings(&self, v: &View, cfg: &Config) {
        use Target::*;
        for (i, (title, desc, button)) in [
            ("长按右键", "暂停后可从托盘打开面板", Enable),
            ("触发时间", "按住多少毫秒后打开", Faster),
            ("移动容差", "超过此距离取消长按", Less),
            ("本地诊断", "只记录运行状态和错误类型", Logs),
        ]
        .iter()
        .enumerate()
        {
            let y = SETTINGS_Y + 80 * i as i32;
            let switch = matches!(button, Enable | Logs);
            self.round(
                Box2(16, y, 352, 70),
                14,
                if switch && v.active(*button) {
                    SOFT
                } else {
                    WHITE
                },
            );
            self.label(title, Box2(32, y + 10, 182, 24), 15, INK, Style::Bold);
            self.label(desc, Box2(32, y + 35, 194, 24), 12, MUTED, Style::Left);
            if switch {
                let on = if i == 0 { cfg.enabled } else { cfg.diagnostics };
                self.round(
                    Box2(303, y + 23, 46, 24),
                    12,
                    if on { ACCENT } else { 0x98a7a5 },
                );
                self.round(Box2(if on { 328 } else { 306 }, y + 26, 18, 18), 9, WHITE);
            } else {
                let (up, value) = if i == 1 {
                    (Slower, format!("{} ms", cfg.hold_ms))
                } else {
                    (More, format!("{} px", cfg.tolerance))
                };
                for (t, s) in [(*button, "\u{e738}"), (up, "\u{e710}")] {
                    self.round(t.area(), 9, BG);
                    self.tool(v, t, s, 13);
                }
                self.label(&value, Box2(256, y + 20, 64, 34), 13, TEXT, Style::Center);
            }
        }
        self.fill(Box2(18, 405, 348, 1), LINE);
        self.label(
            "更改自动保存至本机",
            Box2(22, 408, 250, 32),
            12,
            MUTED,
            Style::Left,
        );
        self.label("v0.1.0", Box2(274, 408, 88, 32), 12, MUTED, Style::Right);
    }
}
enum Style {
    Symbol,
    Title,
    Bold,
    Left,
    Center,
    Right,
}

pub struct Frame<'a> {
    pub view: &'a View,
    pub cfg: &'a Config,
    pub icons: &'a [Icon; 16],
    pub mark: HICON,
    pub scale: f64,
}

impl Frame<'_> {
    /// Destination is either a BeginPaint DC or the caller-provided print DC.
    pub unsafe fn draw(&self, hwnd: HWND, dest: HDC) {
        let mut r = std::mem::zeroed();
        GetClientRect(hwnd, &mut r);
        if r.right <= 0 || r.bottom <= 0 {
            return;
        }
        let dc = CreateCompatibleDC(dest);
        let bitmap = CreateCompatibleBitmap(dest, r.right, r.bottom);
        if dc.is_null() || bitmap.is_null() {
            if !dc.is_null() {
                DeleteDC(dc);
            }
            if !bitmap.is_null() {
                DeleteObject(bitmap);
            }
            return;
        }
        let old = SelectObject(dc, bitmap);
        SetBkMode(dc, TRANSPARENT as i32);
        let c = Canvas {
            dc,
            scale: self.scale,
        };
        c.fill(Box2(0, 0, WIDTH, HEIGHT), BG);
        if self.view.settings {
            c.tool(self.view, Target::Back, "\u{e72b}", 16);
            c.label("面板设置", Box2(60, 10, 190, 40), 17, INK, Style::Bold);
            c.settings(self.view, self.cfg);
        } else {
            c.icon(self.mark, 20, 17, 26);
            c.label(
                "Kris Quick Panel",
                Box2(56, 10, 225, 40),
                18,
                INK,
                Style::Title,
            );
            c.tool(self.view, Target::Gear, "\u{e713}", 17);
            c.grid(self.view, self.cfg, self.icons);
        }
        c.tool(self.view, Target::Close, "\u{e711}", 14);
        BitBlt(dest, 0, 0, r.right, r.bottom, dc, 0, 0, SRCCOPY);
        SelectObject(dc, old);
        DeleteObject(bitmap);
        DeleteDC(dc);
    }
}
