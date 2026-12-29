//! Double-buffered Win32 panel. Native HICONs for programs, vector art for local actions.
use crate::config::{local_target, Config, Kind, Scene};
use crate::layout::{Hit, Layout, TOOLS};
use crate::wide;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr::{null, null_mut};
use windows_sys::Win32::{
    Foundation::{HWND, RECT},
    Graphics::{Gdi::*, GdiPlus::*},
    UI::WindowsAndMessaging::*,
};

#[path = "panel_art.rs"]
mod art;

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

// Keep the native handle for tray and dialogs. Extract the alpha channel once
// so GDI+ can resample it along with the color when hovering or changing DPI.
pub struct Icon(pub HICON, Option<(i32, Vec<u32>)>, Cell<*mut GpBitmap>);
impl Drop for Icon {
    fn drop(&mut self) {
        unsafe {
            // Dispose the cached bitmap before the pixel buffer it wraps.
            let bitmap = self.2.get();
            if !bitmap.is_null() {
                GdipDisposeImage(bitmap.cast());
            }
            if !self.0.is_null() {
                DestroyIcon(self.0);
            }
        }
    }
}

impl Icon {
    pub fn brand(size: i32) -> Self {
        unsafe {
            let module = windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(null());
            Self(
                LoadImageW(module, 1usize as _, IMAGE_ICON, size, size, 0),
                None,
                Cell::new(null_mut()),
            )
        }
    }

    pub fn load(path: &Path, size: i32) -> Self {
        let mut h = null_mut();
        // Respect local shortcut checks and never ask the shell to follow an
        // arbitrary shortcut icon location (which could point at a network share).
        if let Some(path) = local_target(path) {
            let file: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
            unsafe {
                if PrivateExtractIconsW(file.as_ptr(), 0, size, size, &mut h, null_mut(), 1, 0) != 1
                {
                    h = null_mut();
                }
            }
        }
        Self(h, unsafe { Self::pixels(h) }, Cell::new(null_mut()))
    }

    unsafe fn pixels(h: HICON) -> Option<(i32, Vec<u32>)> {
        let mut info: ICONINFO = std::mem::zeroed();
        if h.is_null() || GetIconInfo(h, &mut info) == 0 {
            return None;
        }
        DeleteObject(info.hbmMask);
        let color = info.hbmColor;
        if color.is_null() {
            return None;
        }
        let mut bm: BITMAP = std::mem::zeroed();
        let mut out = None;
        if GetObjectW(
            color,
            std::mem::size_of::<BITMAP>() as _,
            (&mut bm as *mut BITMAP).cast(),
        ) != 0
            && bm.bmBitsPixel == 32
            && bm.bmWidth == bm.bmHeight
            && (1..=512).contains(&bm.bmWidth)
        {
            let n = bm.bmWidth;
            let mut data = vec![0u32; (n * n) as usize];
            let mut dib: BITMAPINFO = std::mem::zeroed();
            dib.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            dib.bmiHeader.biWidth = n;
            dib.bmiHeader.biHeight = -n;
            dib.bmiHeader.biPlanes = 1;
            dib.bmiHeader.biBitCount = 32;
            let dc = GetDC(null_mut());
            if !dc.is_null() {
                let rows = GetDIBits(
                    dc,
                    color,
                    0,
                    n as u32,
                    data.as_mut_ptr().cast(),
                    &mut dib,
                    DIB_RGB_COLORS,
                );
                ReleaseDC(null_mut(), dc);
                if rows == n && data.iter().any(|p| p >> 24 != 0) {
                    out = Some((n, data));
                }
            }
        }
        DeleteObject(color);
        out
    }

    pub fn handle(&self) -> HICON {
        self.0
    }

    /// Cached GDI+ bitmap wrapping the extracted pixels; created once per
    /// icon instead of on every frame. The pixel buffer lives in `self`,
    /// and `Drop` disposes the bitmap before that buffer goes away.
    fn bitmap(&self) -> *mut GpBitmap {
        let cached = self.2.get();
        if !cached.is_null() {
            return cached;
        }
        let Some((size, pixels)) = &self.1 else {
            return null_mut();
        };
        let mut bitmap = null_mut();
        // PixelFormat32bppARGB from GdiplusPixelFormats.h.
        const ARGB: i32 = 0x26200a;
        let ok = unsafe {
            GdipCreateBitmapFromScan0(
                *size,
                *size,
                size * 4,
                ARGB,
                pixels.as_ptr().cast(),
                &mut bitmap,
            ) == 0
        };
        if ok {
            self.2.set(bitmap);
            bitmap
        } else {
            null_mut()
        }
    }
}

thread_local! {
    /// Brand icons by pixel size; the header used to LoadImageW every frame.
    static BRAND: RefCell<HashMap<i32, &'static Icon>> = RefCell::new(HashMap::new());
    /// Fonts by (pixel height, bold, ascii face). A handful of variants in
    /// practice; cleared if DPI hopping ever grows it past the cap.
    static FONTS: RefCell<HashMap<(i32, bool, bool), HFONT>> = RefCell::new(HashMap::new());
}

fn brand_icon(size: i32) -> &'static Icon {
    BRAND.with(|cache| {
        let mut cache = cache.borrow_mut();
        // Leaked on purpose: a few DPI sizes for the process lifetime, and
        // callers need a plain reference while painting.
        *cache
            .entry(size)
            .or_insert_with(|| Box::leak(Box::new(Icon::brand(size))))
    })
}

fn cached_font(height: i32, bold: bool, ascii: bool) -> HFONT {
    FONTS.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(font) = cache.get(&(height, bold, ascii)) {
            return *font;
        }
        if cache.len() >= 32 {
            for font in cache.drain().map(|(_, f)| f) {
                unsafe { DeleteObject(font) };
            }
        }
        let face = match (ascii, bold) {
            (true, true) => "Segoe UI Semibold",
            (true, false) => "Segoe UI",
            _ => "Microsoft YaHei UI",
        };
        let font = unsafe {
            CreateFontW(
                -height.max(1),
                0,
                0,
                0,
                if bold { 600 } else { 400 },
                0,
                0,
                0,
                DEFAULT_CHARSET as _,
                0,
                0,
                CLEARTYPE_QUALITY as _,
                0,
                wide(face).as_ptr(),
            )
        };
        if !font.is_null() {
            cache.insert((height, bold, ascii), font);
        }
        font
    })
}

pub struct View<'a> {
    pub config: &'a Config,
    pub scene: Scene,
    pub context: &'a str,
    pub context_icon: Option<&'a Icon>,
    pub icons: &'a HashMap<u64, Icon>,
    pub hover: Hit,
    pub dragging: Option<usize>,
    pub pinned: bool,
    pub editing: bool,
    pub toast: Option<&'a str>,
}

struct Palette {
    ink: u32,
    muted: u32,
    accent: u32,
    line: u32,
    active: u32,
    edge: u32,
    wash: u32,
    hot: u32,
    danger: u32,
    // The tint belongs to the panel. No desktop capture or wallpaper sampling.
    tint: [u32; 3],
}

const DAY: Palette = Palette {
    ink: 0xff142232,
    muted: 0xff506073,
    accent: 0xff007767,
    line: 0x1d173044,
    active: 0x20048171,
    edge: 0xdfffffff,
    wash: 0x11283f5a,
    hot: 0x95ffffff,
    danger: 0xffba3542,
    tint: [0xfffbf5ee, 0xffe9f3fc, 0xffd5f1f1],
};
const NIGHT: Palette = Palette {
    ink: 0xfff6fafd,
    muted: 0xffc2cfdb,
    accent: 0xff71dfc4,
    line: 0x22d0e0ff,
    active: 0x226bdfbf,
    edge: 0x38e4f4ff,
    wash: 0x19e3eeff,
    hot: 0x1de3f1ff,
    danger: 0xffff898d,
    tint: [0xff292e35, 0xff212939, 0xff172936],
};

fn rect(left: i32, top: i32, width: i32, height: i32) -> RECT {
    RECT {
        left,
        top,
        right: left + width,
        bottom: top + height,
    }
}

fn square((x, y): (i32, i32), size: i32) -> RECT {
    rect(x - size / 2, y - size / 2, size, size)
}

fn inset(r: RECT, d: i32) -> RECT {
    RECT {
        left: r.left + d,
        top: r.top + d,
        right: r.right - d,
        bottom: r.bottom - d,
    }
}

struct Canvas<'a> {
    layout: &'a Layout,
    dc: HDC,
    g: *mut GpGraphics,
    p: &'static Palette,
}

impl Drop for Canvas<'_> {
    fn drop(&mut self) {
        unsafe {
            GdipDeleteGraphics(self.g);
        }
    }
}

impl Canvas<'_> {
    fn px(&self, v: i32) -> i32 {
        self.layout.px(v)
    }

    fn label(&self, text: &str, mut r: RECT, size: i32, color: u32, align: u32, bold: bool) {
        unsafe {
            let font = cached_font(self.px(size), bold, text.is_ascii());
            if font.is_null() {
                return;
            }
            GdipFlush(self.g, FlushIntentionSync);
            let old = SelectObject(self.dc, font);
            SetTextColor(self.dc, color.swap_bytes() >> 8);
            DrawTextW(
                self.dc,
                wide(text).as_ptr(),
                -1,
                &mut r,
                DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS | align,
            );
            SelectObject(self.dc, old);
        }
    }

    fn icon(&self, icon: Option<&Icon>, r: RECT) -> bool {
        let Some(icon) = icon.filter(|i| !i.handle().is_null()) else {
            return false;
        };
        unsafe {
            let bitmap = icon.bitmap();
            if !bitmap.is_null()
                && GdipDrawImageRectI(
                    self.g,
                    bitmap.cast(),
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                ) == 0
            {
                return true;
            }
            GdipFlush(self.g, FlushIntentionSync);
            DrawIconEx(
                self.dc,
                r.left,
                r.top,
                icon.handle(),
                r.right - r.left,
                r.bottom - r.top,
                0,
                null_mut(),
                DI_NORMAL,
            ) != 0
        }
    }

    fn header(&self, v: &View<'_>) {
        let title = self.layout.area(Hit::Undo);
        let cy = self.layout.center(Hit::Undo).1;
        if let Some(msg) = v.toast {
            let active = v.hover == Hit::Undo;
            self.round(title, 12, if active { 0xff185449 } else { 0xff1e303f });
            let x = title.right - self.px(57);
            self.label(
                msg,
                RECT {
                    left: title.left + self.px(10),
                    right: x - self.px(5),
                    ..title
                },
                12,
                0xffffffff,
                DT_LEFT,
                false,
            );
            self.glyph(
                "undo",
                square((x + self.px(8), cy), self.px(15)),
                0xff94f6de,
            );
            self.label(
                "撤销",
                RECT {
                    left: x + self.px(20),
                    ..title
                },
                12,
                0xff94f6de,
                DT_LEFT,
                true,
            );
        } else {
            let size = self.px(26);
            self.icon(Some(brand_icon(size)), square((self.px(33), cy), size));
            self.label(
                if v.editing {
                    "编辑面板"
                } else {
                    "MicaDeck"
                },
                RECT {
                    left: self.px(54),
                    ..title
                },
                16,
                self.p.ink,
                DT_LEFT,
                true,
            );
        }
        for hit in TOOLS {
            let (glyph, size) = match hit {
                Hit::Search => ("search", 17),
                Hit::Edit if v.editing => ("check", 19),
                Hit::Edit => ("plus", 19),
                Hit::Pin => ("pin", 17),
                Hit::Settings => ("settings", 17),
                _ => ("close", 18),
            };
            self.tool(v, hit, glyph, size);
        }
    }

    fn tool(&self, v: &View<'_>, hit: Hit, glyph: &str, size: i32) {
        let r = self.layout.area(hit);
        let active = match hit {
            Hit::Edit => v.editing,
            Hit::Pin => v.pinned,
            Hit::Lock => v.config.locked.is_some(),
            _ => false,
        };
        let color = if active {
            self.round(r, 8, self.p.active);
            self.p.accent
        } else if v.hover == hit && hit == Hit::Close {
            self.round(r, 8, 0x19fa3f48);
            self.p.danger
        } else if v.hover == hit {
            self.round(r, 8, self.p.wash);
            self.p.ink
        } else {
            self.p.muted
        };
        self.glyph(glyph, square(self.layout.center(hit), self.px(size)), color);
    }

    fn context(&self, v: &View<'_>, page: usize) {
        let l = self.layout;
        let r = l.area(Hit::Scene);
        let (_, cy) = l.center(Hit::Scene);
        let x = self.px(19);
        self.round(
            rect(x, l.divider(), l.width - 2 * x, self.px(1).max(1)),
            0,
            self.p.line,
        );
        if v.hover == Hit::Scene {
            self.round(r, 8, self.p.wash);
        }
        let icon = square((self.px(31), cy), self.px(17));
        if !self.icon(v.context_icon, icon) {
            self.glyph(
                match v.scene {
                    Scene::Chrome => "globe",
                    Scene::Excel => "sheet",
                    Scene::Files => "folder",
                    Scene::General => "grid",
                },
                icon,
                self.p.accent,
            );
        }
        let context = if v.context.is_empty() {
            v.scene.name()
        } else {
            v.context
        };
        self.label(
            context,
            RECT {
                left: self.px(46),
                right: r.right - self.px(18),
                ..r
            },
            13,
            self.p.ink,
            DT_LEFT,
            true,
        );
        self.glyph(
            "down",
            square((r.right - self.px(10), cy), self.px(13)),
            self.p.muted,
        );
        self.tool(
            v,
            Hit::Lock,
            if v.config.locked.is_some() {
                "lock"
            } else {
                "unlock"
            },
            14,
        );
        self.label(
            v.scene.page_name(page),
            RECT {
                left: l.width / 2,
                right: l.area(Hit::Prev).left - self.px(4),
                ..r
            },
            12,
            self.p.muted,
            DT_RIGHT,
            false,
        );
        self.tool(v, Hit::Prev, "left", 14);
        self.tool(v, Hit::Next, "right", 14);
    }

    fn dots(&self, v: &View<'_>, lower: bool, page: usize) {
        for i in 0..2 {
            let hit = if lower {
                Hit::Page(i)
            } else {
                Hit::GlobalPage(i)
            };
            let (cx, cy) = self.layout.center(hit);
            let width = self.px(if i == page { 12 } else { 5 });
            let height = self.px(5);
            self.round(
                rect(cx - width / 2, cy - height / 2, width, height),
                4,
                if page == i || v.hover == hit {
                    self.p.accent
                } else {
                    self.p.muted & 0x59ffffff
                },
            );
        }
    }

    fn grid(&self, v: &View<'_>, lower: bool, page: usize) {
        let l = self.layout;
        let slots = v.config.slots(lower.then_some(v.scene));
        for (j, entry) in slots[page * 8..page * 8 + 8].iter().enumerate() {
            let i = j + if lower { 8 } else { 0 };
            let hit = Hit::Cell(i);
            let hot = v.hover == hit;
            let source = v.dragging == Some(i);
            let target = v.dragging.is_some() && hot && !source;
            if entry.is_none() && !v.editing && !hot {
                continue;
            }
            let r = l.area(hit);
            let (cx, cy) = l.center(hit);
            if target {
                self.round(r, 15, self.p.accent);
                self.round(
                    inset(r, self.px(2)),
                    13,
                    if v.config.dark {
                        0xff24494a
                    } else {
                        0xffdaf5ee
                    },
                );
            } else if hot && !source {
                self.round(r, 15, self.p.edge);
                self.round(inset(r, self.px(1)), 14, self.p.hot);
            } else if v.editing || source {
                self.round(r, 15, self.p.wash);
            }
            let size = if l.compact { 34 } else { 40 };
            let center_y = cy - if l.labels { self.px(12) } else { 0 };
            let label_y = cy + self.px(if l.compact { 21 } else { 24 });
            let name = if let Some(item) = entry {
                let raised = hot && !source;
                let icon = square(
                    (cx, center_y - i32::from(raised) * self.px(1)),
                    self.px(size + 2 * i32::from(raised)),
                );
                if !self.icon(v.icons.get(&item.id), icon) {
                    self.tile(
                        icon,
                        match &item.kind {
                            Kind::Builtin(id) => id.as_str(),
                            Kind::App(_) => "app",
                        },
                    );
                }
                &item.name
            } else {
                self.outline(inset(r, self.px(1)), 14, self.p.accent & 0x88ffffff);
                self.glyph("plus", square((cx, center_y), self.px(24)), self.p.accent);
                "添加动作"
            };
            if l.labels {
                let h = self.px(20);
                self.label(
                    name,
                    rect(r.left, label_y - h / 2, r.right - r.left, h),
                    13,
                    if entry.is_some() {
                        self.p.ink
                    } else {
                        self.p.accent
                    },
                    DT_CENTER,
                    false,
                );
            }
            if source {
                self.round(
                    r,
                    15,
                    if v.config.dark {
                        0xaa212939
                    } else {
                        0xaaeef6f9
                    },
                );
            }
        }
        self.dots(v, lower, page);
    }

    fn panel(&self, v: &View<'_>) {
        let page = v.config.pages[v.scene.index()].min(1);
        self.background();
        self.header(v);
        self.grid(v, false, v.config.global_page.min(1));
        self.context(v, page);
        self.grid(v, true, page);
    }
}

/// Draws one frame, including WM_PRINTCLIENT snapshots, without retaining caller handles.
/// # Safety
/// `dest` is a writable HDC on the UI thread with GDI+ initialized.
pub unsafe fn draw(dest: HDC, layout: &Layout, view: &View<'_>) {
    draw_clipped(dest, layout, view, None)
}

unsafe fn draw_clipped(dest: HDC, layout: &Layout, view: &View<'_>, clip: Option<RECT>) {
    if dest.is_null() {
        return;
    }
    let dc = CreateCompatibleDC(dest);
    if dc.is_null() {
        return;
    }
    let bitmap = CreateCompatibleBitmap(dest, layout.width, layout.height);
    if bitmap.is_null() {
        DeleteDC(dc);
        return;
    }
    let old = SelectObject(dc, bitmap);
    SetBkMode(dc, TRANSPARENT as i32);
    // Hover repaints invalidate only the old/new hit areas; clip raster work
    // (gradient, shadows, labels) to that region instead of the full panel.
    let clip = clip.filter(|r| r.right > r.left && r.bottom > r.top);
    if let Some(r) = clip {
        let region = CreateRectRgn(r.left, r.top, r.right, r.bottom);
        if !region.is_null() {
            SelectClipRgn(dc, region);
            DeleteObject(region);
        }
    }
    let mut g = null_mut();
    if GdipCreateFromHDC(dc, &mut g) == 0 {
        GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
        GdipSetPixelOffsetMode(g, PixelOffsetModeHalf);
        GdipSetInterpolationMode(g, InterpolationModeHighQualityBicubic);
        if let Some(r) = clip {
            GdipSetClipRectI(
                g,
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                CombineModeReplace,
            );
        }
        {
            let canvas = Canvas {
                layout,
                dc,
                g,
                p: if view.config.dark { &NIGHT } else { &DAY },
            };
            canvas.panel(view);
        }
        let (x, y, w, h) = match clip {
            Some(r) => (r.left, r.top, r.right - r.left, r.bottom - r.top),
            None => (0, 0, layout.width, layout.height),
        };
        BitBlt(dest, x, y, w, h, dc, x, y, SRCCOPY);
    }
    SelectObject(dc, old);
    DeleteObject(bitmap);
    DeleteDC(dc);
}

/// # Safety
/// Call only from WM_PAINT for the live panel window on its UI thread.
pub unsafe fn paint(hwnd: HWND, layout: &Layout, view: &View<'_>) {
    let mut ps = std::mem::zeroed();
    let dc = BeginPaint(hwnd, &mut ps);
    draw_clipped(dc, layout, view, Some(ps.rcPaint));
    EndPaint(hwnd, &ps);
}
