#![windows_subsystem = "windows"]

mod config;
mod desktop;
mod input;
mod layout;
mod paint;

use config::{config_path, Config, Entry};
use desktop::{cursor, error, placement, popup, tray, TRAY_EVENT};
use input::{Hook, WM_DISMISS_PANEL, WM_SHOW_PANEL};
use layout::{controls, hit, Box2, Target};
use paint::{Frame, GdiSession, Icon, View};
use std::cell::RefCell;
use std::fs::OpenOptions;
use std::io::Write;
use std::mem::{size_of, zeroed};
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Dwm::*, Gdi::*},
    System::{Com::*, LibraryLoader::GetModuleHandleW, Threading::CreateMutexW},
    UI::{
        Controls::WM_MOUSELEAVE,
        Input::KeyboardAndMouse::*,
        Shell::{NIM_ADD, NIM_DELETE, NIM_MODIFY},
        WindowsAndMessaging::*,
    },
};

const TITLE: &str = "Kris Quick Panel";
const CLASS: &str = "KrisQuickPanel.Main.1";
const QUIT: u32 = WM_APP + 12;
const REOPEN: u32 = WM_APP + 13;
const DISMISS_HOTKEY: i32 = 41;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

struct App {
    cfg: Config,
    path: PathBuf,
    hook: Hook,
    icons: [Icon; 16],
    mark: Icon,
    small: Icon,
    view: View,
    scale: f64,
    visible: bool,
    modal: bool,
    taskbar_created: u32,
}

// The UI thread is the sole owner. Release all dynamic borrows before any
// function that can dispatch nested messages (dialogs, popups, activation).
thread_local! {
    static STATE: RefCell<Option<App>>=const {RefCell::new(None)};
}
fn app<R>(f: impl FnOnce(&mut App) -> R) -> R {
    STATE.with(|s| f(s.borrow_mut().as_mut().expect("UI state not installed")))
}

impl App {
    fn log(&self, event: &'static str) {
        if !self.cfg.diagnostics {
            return;
        }
        let path = self.path.with_file_name("diagnostics.log");
        let full = path.metadata().is_ok_and(|m| m.len() > 256 * 1024);
        if let Ok(mut f) = OpenOptions::new()
            .create(true)
            .write(true)
            .append(!full)
            .truncate(full)
            .open(path)
        {
            let time = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            let _ = writeln!(f, "{time} {event}");
        }
    }
    fn set_hook(&self) {
        self.hook
            .configure(self.cfg.enabled, self.cfg.hold_ms, self.cfg.tolerance);
    }
    fn busy(&self) {
        self.hook.set_busy(self.modal || self.visible);
    }
    fn point(&self, lp: LPARAM) -> Option<Target> {
        let x = lp as i16 as f64;
        let y = (lp >> 16) as i16 as f64;
        hit(
            self.view.settings,
            (x / self.scale).floor() as i32,
            (y / self.scale).floor() as i32,
        )
    }
}

unsafe fn repaint(hwnd: HWND) {
    InvalidateRect(hwnd, null(), 0);
}

unsafe fn configure(hwnd: HWND, change: impl FnOnce(&mut Config)) {
    let result = app(|a| {
        let mut next = a.cfg.clone();
        change(&mut next);
        if next == a.cfg {
            return Ok(());
        }
        next.save(&a.path)?;
        for i in 0..16 {
            if next.slots[i] != a.cfg.slots[i] {
                a.icons[i] = Icon::load(next.slots[i].as_ref());
            }
        }
        a.cfg = next;
        a.set_hook();
        a.log("settings_saved");
        Ok::<_, String>(())
    });
    if let Err(msg) = result {
        dialog(hwnd, || error(hwnd, &msg));
    }
    let (icon, enabled) = app(|a| (a.small.0, a.cfg.enabled));
    tray(hwnd, icon, NIM_MODIFY, enabled);
    repaint(hwnd);
}

unsafe fn show(hwnd: HWND, pt: POINT, settings: bool) {
    if app(|a| a.modal) {
        return;
    }
    let p = placement(pt);
    let Box2(x, y, w, h) = p.bounds;
    app(|a| {
        a.view = View {
            settings,
            ..View::default()
        };
        a.scale = p.scale;
        a.visible = true;
        a.busy();
    });
    SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, SWP_SHOWWINDOW);
    SetForegroundWindow(hwnd);
    if GetForegroundWindow() == hwnd {
        SetFocus(hwnd);
    } else {
        // Windows sometimes keeps the original window active after a hold.
        // In that case reserve Esc only while this popup is actually visible.
        RegisterHotKey(hwnd, DISMISS_HOTKEY, MOD_NOREPEAT, VK_ESCAPE.into());
    }
    repaint(hwnd);
    UpdateWindow(hwnd);
}

unsafe fn hide(hwnd: HWND) {
    let hide_now = app(|a| {
        if !a.visible || a.modal {
            return false;
        }
        a.visible = false;
        a.view = View::default();
        a.busy();
        true
    });
    if hide_now {
        UnregisterHotKey(hwnd, DISMISS_HOTKEY);
        if GetCapture() == hwnd {
            ReleaseCapture();
        }
        ShowWindow(hwnd, SW_HIDE);
    }
}

fn dialog<R>(_hwnd: HWND, run: impl FnOnce() -> R) -> R {
    let was = app(|a| {
        let previous = a.modal;
        a.modal = true;
        a.busy();
        a.view.pressed = None;
        a.view.hot = None;
        previous
    });
    let res = run();
    app(|a| {
        a.modal = was;
        a.busy();
    });
    res
}

unsafe fn edit(hwnd: HWND, i: usize, command: i32) {
    let result = dialog(hwnd, || match command {
        1 => desktop::pick(hwnd),
        2 => {
            let Some(mut item) = app(|a| a.cfg.slots[i].clone()) else {
                return Ok(None);
            };
            desktop::rename(hwnd, &item.name).map(|name| {
                name.map(|new| {
                    item.name = new;
                    item
                })
            })
        }
        _ => Ok(None),
    });
    match result {
        Ok(Some(entry)) => configure(hwnd, |cfg| cfg.slots[i] = Some(entry)),
        Ok(None) if command == 3 => configure(hwnd, |cfg| cfg.slots[i] = None),
        Err(msg) => dialog(hwnd, || error(hwnd, &msg)),
        _ => {}
    }
    repaint(hwnd);
}

unsafe fn cell_menu(hwnd: HWND, i: usize, point: POINT) {
    let occupied = app(|a| a.cfg.slots[i].is_some());
    let choice = dialog(hwnd, || {
        if occupied {
            popup(
                hwnd,
                point,
                &[
                    (2, "重命名\tF2"),
                    (1, "替换应用…"),
                    (0, ""),
                    (3, "从面板移除"),
                ],
            )
        } else {
            popup(hwnd, point, &[(1, "添加应用…")])
        }
    });
    if choice != 0 {
        edit(hwnd, i, choice);
    } else {
        repaint(hwnd);
    }
}

unsafe fn activate(hwnd: HWND, t: Target) {
    use Target::*;
    match t {
        Cell(i) => {
            let item: Option<Entry> = app(|a| a.cfg.slots[i].clone());
            if let Some(entry) = item {
                hide(hwnd);
                if let Err(msg) = desktop::launch(&entry) {
                    app(|a| a.log("launch_failed"));
                    dialog(hwnd, || error(hwnd, &msg));
                    show(hwnd, cursor(), false);
                }
            } else {
                edit(hwnd, i, 1);
            }
        }
        Gear | Back => {
            app(|a| {
                a.view = View {
                    settings: t == Gear,
                    ..View::default()
                }
            });
            repaint(hwnd);
        }
        Close => hide(hwnd),
        _ => configure(hwnd, |cfg| match t {
            Enable => cfg.enabled = !cfg.enabled,
            Faster => cfg.hold_ms = (cfg.hold_ms - 50).max(200),
            Slower => cfg.hold_ms = (cfg.hold_ms + 50).min(1000),
            Less => cfg.tolerance = (cfg.tolerance - 1).max(2),
            More => cfg.tolerance = (cfg.tolerance + 1).min(32),
            Logs => cfg.diagnostics = !cfg.diagnostics,
            _ => unreachable!(),
        }),
    }
}

unsafe fn tray_menu(hwnd: HWND) {
    hide(hwnd);
    let toggle = if app(|a| a.cfg.enabled) {
        "暂停长按右键"
    } else {
        "启用长按右键"
    };
    let choice = dialog(hwnd, || {
        popup(
            hwnd,
            cursor(),
            &[
                (1, "打开面板"),
                (2, "面板设置"),
                (3, toggle),
                (0, ""),
                (4, "退出 Kris Quick Panel"),
            ],
        )
    });
    match choice {
        1 | 2 => show(hwnd, cursor(), choice == 2),
        3 => configure(hwnd, |cfg| cfg.enabled = !cfg.enabled),
        4 => {
            PostMessageW(hwnd, QUIT, 0, 0);
        }
        _ => (),
    }
}

unsafe fn key(hwnd: HWND, k: u16) {
    let (focus, settings) = app(|a| (a.view.focus.or(a.view.hot), a.view.settings));
    match k {
        VK_ESCAPE => hide(hwnd),
        VK_BACK if settings => activate(hwnd, Target::Back),
        VK_RETURN | VK_SPACE => {
            if let Some(t) = focus {
                activate(hwnd, t)
            }
        }
        VK_F2 | VK_APPS => {
            if let Some(Target::Cell(i)) = focus {
                if k == VK_F2 {
                    edit(hwnd, i, 2);
                } else {
                    let Box2(x, y, w, h) = Target::Cell(i).area();
                    let scale = app(|a| a.scale);
                    let mut pt = POINT {
                        x: layout::px(scale, x + w / 2),
                        y: layout::px(scale, y + h / 2),
                    };
                    ClientToScreen(hwnd, &mut pt);
                    cell_menu(hwnd, i, pt);
                }
            }
        }
        VK_UP | VK_DOWN | VK_LEFT | VK_RIGHT | VK_TAB => {
            let items = controls(settings);
            let step = match k {
                VK_TAB if GetKeyState(VK_SHIFT as i32) < 0 => -1,
                VK_UP if !settings => -4,
                VK_DOWN if !settings => 4,
                VK_LEFT | VK_UP => -1,
                _ => 1,
            };
            let index = if let Some(i) = focus.and_then(|t| items.iter().position(|v| *v == t)) {
                let n = if !settings && i < 16 && k != VK_TAB {
                    16
                } else {
                    items.len()
                };
                (i as i32 + step).rem_euclid(n as i32) as usize
            } else if step < 0 {
                items.len() - 1
            } else {
                0
            };
            app(|a| {
                a.view.hot = None;
                a.view.focus = Some(items[index]);
            });
            repaint(hwnd);
        }
        _ => {}
    }
}

unsafe fn draw(hwnd: HWND, dc: HDC) {
    app(|a| {
        Frame {
            view: &a.view,
            cfg: &a.cfg,
            icons: &a.icons,
            mark: a.mark.0,
            scale: a.scale,
        }
        .draw(hwnd, dc)
    });
}

unsafe extern "system" fn window(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let state = STATE.with(|cell| {
        cell.try_borrow()
            .ok()
            .and_then(|s| s.as_ref().map(|a| (a.modal, a.taskbar_created, a.visible)))
    });
    let Some((modal, taskbar_created, visible)) = state else {
        return DefWindowProcW(hwnd, msg, w, l);
    };
    if msg == taskbar_created && msg != 0 {
        let (icon, enabled) = app(|a| (a.small.0, a.cfg.enabled));
        tray(hwnd, icon, NIM_ADD, enabled);
        return 0;
    }
    match msg {
        WM_PAINT => {
            let mut ps = zeroed();
            let dc = BeginPaint(hwnd, &mut ps);
            draw(hwnd, dc);
            EndPaint(hwnd, &ps);
        }
        WM_PRINTCLIENT if w != 0 => draw(hwnd, w as HDC),
        WM_ERASEBKGND => return 1,
        WM_DESTROY => {
            PostQuitMessage(0);
        }
        WM_DPICHANGED => {
            repaint(hwnd);
        }
        WM_DISPLAYCHANGE if visible && !modal => hide(hwnd),
        WM_CLOSE | WM_DISMISS_PANEL => hide(hwnd),
        WM_ACTIVATE if w & 0xffff == WA_INACTIVE as usize => hide(hwnd),
        WM_ACTIVATE => {
            UnregisterHotKey(hwnd, DISMISS_HOTKEY);
            return DefWindowProcW(hwnd, msg, w, l);
        }
        WM_HOTKEY if w == DISMISS_HOTKEY as usize => hide(hwnd),
        _ if modal => return DefWindowProcW(hwnd, msg, w, l),
        QUIT => {
            PostQuitMessage(0);
        }
        REOPEN => show(hwnd, cursor(), false),
        WM_SHOW_PANEL => show(
            hwnd,
            POINT {
                x: w as i32,
                y: l as i32,
            },
            false,
        ),
        TRAY_EVENT => match l as u32 {
            WM_LBUTTONUP => show(hwnd, cursor(), false),
            WM_RBUTTONUP => tray_menu(hwnd),
            _ => {}
        },
        _ if !visible => return DefWindowProcW(hwnd, msg, w, l),
        WM_MOUSEMOVE => {
            let mut tracker = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as _,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            TrackMouseEvent(&mut tracker);
            let (changed, active) = app(|a| {
                let hit = a.point(l);
                let change = a.view.hot != hit || a.view.focus.is_some();
                a.view.hot = hit;
                a.view.focus = None;
                (change, hit.is_some())
            });
            SetCursor(LoadCursorW(
                null_mut(),
                if active { IDC_HAND } else { IDC_ARROW },
            ));
            if changed {
                repaint(hwnd);
            }
        }
        WM_MOUSELEAVE => {
            app(|a| a.view.hot = None);
            repaint(hwnd);
        }
        WM_LBUTTONDOWN => {
            app(|a| {
                a.view.pressed = a.point(l);
                a.view.hot = a.view.pressed;
                a.view.focus = None;
            });
            SetCapture(hwnd);
            repaint(hwnd);
        }
        WM_CAPTURECHANGED => {
            app(|a| a.view.pressed = None);
            repaint(hwnd);
        }
        WM_LBUTTONUP => {
            let clicked = app(|a| a.view.pressed.take().filter(|t| Some(*t) == a.point(l)));
            if GetCapture() == hwnd {
                ReleaseCapture();
            }
            if let Some(t) = clicked {
                activate(hwnd, t);
            }
            repaint(hwnd);
        }
        WM_RBUTTONUP => {
            if let Some(Target::Cell(i)) = app(|a| a.point(l)) {
                cell_menu(hwnd, i, cursor());
            }
        }
        WM_KEYDOWN => key(hwnd, w as u16),
        _ => return DefWindowProcW(hwnd, msg, w, l),
    }
    0
}

unsafe fn run() -> Result<(), String> {
    let class = wide(CLASS);
    let mutex_name = wide(r"Local\KrisQuickPanel.1");
    let mutex = CreateMutexW(null(), 0, mutex_name.as_ptr());
    if mutex.is_null() {
        return Err("无法创建单实例锁".into());
    }
    if GetLastError() == ERROR_ALREADY_EXISTS {
        let existing = FindWindowW(class.as_ptr(), wide(TITLE).as_ptr());
        if !existing.is_null() {
            let mut pid = 0;
            GetWindowThreadProcessId(existing, &mut pid);
            AllowSetForegroundWindow(pid);
            PostMessageW(existing, REOPEN, 0, 0);
        }
        CloseHandle(mutex);
        return Ok(());
    }
    let path = config_path();
    let cfg = Config::load(&path).map_err(|msg| {
        format!(
            "{msg}\n\n原配置已保留。请修复或备份后移走文件，再重新启动。\n{}",
            path.display()
        )
    })?;
    if !path.exists() {
        cfg.save(&path)?;
    }
    let _gdi = GdiSession::start()?;
    let module = GetModuleHandleW(null());
    let mark = Icon::brand(48);
    let small = Icon::brand(24);
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as _,
        style: CS_DROPSHADOW,
        lpfnWndProc: Some(window),
        hInstance: module,
        lpszClassName: class.as_ptr(),
        hIcon: mark.0,
        hIconSm: small.0,
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        ..zeroed()
    };
    if RegisterClassExW(&wc) == 0 {
        return Err("无法注册面板窗口".into());
    }
    let hwnd = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
        class.as_ptr(),
        wide(TITLE).as_ptr(),
        WS_POPUP,
        0,
        0,
        layout::WIDTH,
        layout::HEIGHT,
        null_mut(),
        null_mut(),
        module,
        null(),
    );
    if hwnd.is_null() {
        return Err("无法创建面板窗口".into());
    }
    let radius = DWMWCP_ROUND;
    DwmSetWindowAttribute(
        hwnd,
        DWMWA_WINDOW_CORNER_PREFERENCE as _,
        (&radius as *const i32).cast(),
        4,
    );
    let hook = Hook::start(hwnd).map_err(|e| format!("无法启用鼠标监听\n{e}"))?;
    let icons = std::array::from_fn(|i| Icon::load(cfg.slots[i].as_ref()));
    let taskbar_created = RegisterWindowMessageW(wide("TaskbarCreated").as_ptr());
    let a = App {
        cfg,
        path,
        hook,
        icons,
        mark,
        small,
        view: View::default(),
        scale: 1.0,
        visible: false,
        modal: false,
        taskbar_created,
    };
    if !tray(hwnd, a.small.0, NIM_ADD, a.cfg.enabled) {
        return Err("无法添加托盘图标，请在 Windows 桌面就绪后重试。".into());
    }
    a.log("started");
    a.set_hook();
    STATE.with(|s| *s.borrow_mut() = Some(a));
    show(hwnd, cursor(), false);
    let mut msg: MSG = zeroed();
    while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    app(|a| a.log("stopped"));
    tray(hwnd, null_mut(), NIM_DELETE, false);
    DestroyWindow(hwnd);
    UnregisterClassW(class.as_ptr(), module);
    STATE.with(|s| s.borrow_mut().take());
    CloseHandle(mutex);
    Ok(())
}

fn main() {
    unsafe {
        let com = CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
        if let Err(msg) = run() {
            error(null_mut(), &msg);
        }
        if com >= 0 {
            CoUninitialize();
        }
    }
}
