#![windows_subsystem = "windows"]

mod actions;
mod config;
mod desktop;
mod input;
mod layout;
mod paint;
mod search;
mod settings;

use actions::Target;
use config::{config_path, Config, Entry, Kind, Scene};
use desktop::{cursor, error, placement, popup, tray, TRAY_EVENT};
use input::{Hook, WM_DISMISS_PANEL, WM_SHOW_PANEL, WM_SLIDE_END};
use layout::{Hit, Layout};
use paint::{GdiSession, Icon, View};
use std::cell::RefCell;
use std::collections::HashMap;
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
        Shell::{DragAcceptFiles, NIM_ADD, NIM_DELETE, NIM_MODIFY},
        WindowsAndMessaging::*,
    },
};

const TITLE: &str = "MicaDeck";
const CLASS: &str = "MicaDeck.Main.2";
const TRACK: usize = 1;
const TOAST: usize = 2;
const LEGACY: usize = 3;
const QUIT: u32 = WM_APP + 12;
const REOPEN: u32 = WM_APP + 13;
const DISMISS_HOTKEY: i32 = 41;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

type Slot = (Option<Scene>, usize);

fn slot(cfg: &Config, scene: Scene, i: usize) -> Slot {
    if i < 8 {
        (None, cfg.global_page * 8 + i)
    } else {
        (Some(scene), cfg.pages[scene.index()] * 8 + i - 8)
    }
}
fn swap(cfg: &mut Config, x: Slot, y: Slot) {
    let first = cfg.slots_mut(x.0)[x.1].take();
    cfg.slots_mut(x.0)[x.1] = std::mem::replace(&mut cfg.slots_mut(y.0)[y.1], first);
}
fn resolve(cfg: &Config, observed: Option<Scene>) -> Scene {
    cfg.locked
        .or(if cfg.follow { observed } else { None })
        .unwrap_or(Scene::General)
}

struct App {
    cfg: Config,
    undo: Option<Config>,
    path: PathBuf,
    hook: Hook,
    icons: HashMap<u64, Icon>,
    small: Icon,
    tips: desktop::Hints,
    layout: Layout,
    visible: bool,
    modal: bool,
    taskbar_created: u32,
    legacy: bool,
    pinned: bool,
    editing: bool,
    scene: Scene,
    context: String,
    context_icon: Option<PathBuf>,
    context_icons: HashMap<PathBuf, Icon>,
    hints: Vec<(i32, i32, i32, i32, String)>,
    target: Option<Target>,
    hover: Hit,
    pressed: Hit,
    dragging: Option<usize>,
    anchor: POINT,
    down: POINT,
    slide: bool,
    toast: Option<&'static str>,
    wheel: [i32; 2],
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
        self.hook.configure(
            self.cfg.enabled && !self.legacy,
            self.cfg.hold_ms,
            self.cfg.tolerance as u32,
        );
    }
    fn hint(&self, hit: Hit) -> String {
        match hit {
            Hit::Cell(i) => {
                return match self.item(i) {
                    Some(e) => match &e.kind {
                        Kind::Builtin(key) => {
                            format!("{}  ·  {}", e.name, actions::description(key))
                        }
                        Kind::App(_) => format!("{}  ·  右键编辑，拖动换位", e.name),
                    },
                    None => "添加应用或动作".into(),
                }
            }
            Hit::Undo if self.toast.is_some() => "撤销上一次编辑  ·  Ctrl + Z",
            Hit::Undo if self.legacy && self.cfg.enabled => "请从托盘退出 v0.1，长按右键将自动启用",
            Hit::Undo => "拖动标题可以移动面板",
            Hit::Edit => "添加与整理  ·  点击图标可编辑",
            Hit::Search => "搜索应用和动作  ·  Ctrl + K",
            Hit::Pin => "钉住或取消钉住面板",
            Hit::Settings => "设置  ·  Ctrl + ,",
            Hit::Close => "收起面板  ·  Esc",
            Hit::Scene => "选择场景",
            Hit::Lock => "锁定场景或恢复自动切换",
            Hit::Prev | Hit::Next => "切换场景页  ·  下方滚轮",
            Hit::Page(p) => self.scene.page_name(p),
            Hit::GlobalPage(0) => "常用应用 · 第 1 页",
            Hit::GlobalPage(_) => "常用应用 · 第 2 页",
            _ => "",
        }
        .into()
    }
    fn update_hints(&mut self) {
        // Rebuilding 27 tooltips on every summon/resize is wasted work when
        // neither layout nor labels changed; refresh only on a real change.
        let list: Vec<(i32, i32, i32, i32, String)> = layout::TOOLS
            .into_iter()
            .chain([Hit::Undo, Hit::Scene, Hit::Lock, Hit::Prev, Hit::Next])
            .chain((0..16).map(Hit::Cell))
            .chain((0..2).map(Hit::GlobalPage))
            .chain((0..2).map(Hit::Page))
            .map(|hit| {
                let r = self.layout.area(hit);
                (r.left, r.top, r.right, r.bottom, self.hint(hit))
            })
            .collect();
        if list == self.hints {
            return;
        }
        self.hints = list.clone();
        self.tips.refresh(
            list.into_iter()
                .map(|(l, t, r, b, text)| {
                    (
                        RECT {
                            left: l,
                            top: t,
                            right: r,
                            bottom: b,
                        },
                        wide(&text),
                    )
                })
                .collect(),
        );
    }
    fn busy(&self) {
        self.hook.set_busy(self.visible || self.modal);
    }
    fn view(&self) -> View<'_> {
        View {
            config: &self.cfg,
            scene: self.scene,
            context: &self.context,
            context_icon: self
                .context_icon
                .as_ref()
                .and_then(|p| self.context_icons.get(p)),
            icons: &self.icons,
            hover: self.hover,
            dragging: self.dragging,
            pinned: self.pinned,
            editing: self.editing,
            toast: self.toast,
        }
    }
    fn item(&self, i: usize) -> Option<&Entry> {
        let (s, p) = slot(&self.cfg, self.scene, i);
        self.cfg.slots(s)[p].as_ref()
    }
    fn point(&self, lp: LPARAM) -> Hit {
        let pt = point(lp);
        match self.layout.hit(pt.x, pt.y) {
            Hit::Undo if self.toast.is_none() => Hit::None,
            h => h,
        }
    }
    fn sync_icons(&mut self) {
        // Lazy extraction: only the two visible pages (16 cells) load icons;
        // the other pages load when first shown. Extracting all 80 slots up
        // front (with COM shortcut parsing) slowed cold start and edits.
        let live: std::collections::HashSet<u64> = self
            .cfg
            .global
            .iter()
            .chain(self.cfg.scenes.iter().flatten())
            .flatten()
            .filter(|e| matches!(e.kind, Kind::App(_)))
            .map(|e| e.id)
            .collect();
        self.icons.retain(|id, _| live.contains(id));
        let visible: Vec<(u64, PathBuf)> = (0..16)
            .filter_map(|i| self.item(i))
            .filter_map(|e| match &e.kind {
                Kind::App(path) => Some((e.id, path.clone())),
                Kind::Builtin(_) => None,
            })
            .collect();
        for (id, path) in visible {
            self.icons
                .entry(id)
                .or_insert_with(|| Icon::load(&path, 64));
        }
    }
    fn set_target(&mut self, target: Option<Target>, manual: Option<Scene>) {
        self.target = target;
        self.scene = manual.unwrap_or_else(|| resolve(&self.cfg, target.map(|t| t.scene)));
        let matched = target.filter(|t| t.scene == self.scene && t.scene != Scene::General);
        // One process query serves both the label and the icon; the icon is
        // cached by exe path so repeat summons in the same app extract nothing.
        let path = matched.and_then(|t| t.path());
        self.context = if matched.is_some() {
            Target::name_of(path.as_deref())
        } else {
            self.scene.name().into()
        };
        if let Some(p) = &path {
            if !self.context_icons.contains_key(p) {
                if self.context_icons.len() >= 16 {
                    self.context_icons.clear();
                }
                self.context_icons.insert(p.clone(), Icon::load(p, 32));
            }
        }
        self.context_icon = path;
        self.hover = Hit::None;
        self.wheel[1] = 0;
    }
}
fn point(l: LPARAM) -> POINT {
    POINT {
        x: l as i16 as i32,
        y: (l >> 16) as i16 as i32,
    }
}
unsafe fn repaint(hwnd: HWND) {
    InvalidateRect(hwnd, null(), 0);
}

/// Invalidate only the given hit areas (hover moves), inflated slightly for
/// shadows/raised icons. Full repaint stays the default everywhere else.
unsafe fn repaint_hits(hwnd: HWND, hits: &[Hit]) {
    app(|a| {
        for hit in hits {
            if *hit == Hit::None {
                continue;
            }
            let mut r = a.layout.area(*hit);
            let d = a.layout.px(4);
            r.left -= d;
            r.top -= d;
            r.right += d;
            r.bottom += d;
            InvalidateRect(hwnd, &r, 0);
        }
    });
}
unsafe fn update_tray(hwnd: HWND, msg: u32) -> bool {
    let (icon, on) = app(|a| (a.small.handle(), a.cfg.enabled && !a.legacy));
    tray(hwnd, icon, msg, on)
}
unsafe fn configure(
    hwnd: HWND,
    edit: Option<&'static str>,
    change: impl FnOnce(&mut Config),
) -> bool {
    let mut next = app(|a| a.cfg.clone());
    change(&mut next);
    if app(|a| a.cfg == next) {
        return false;
    }
    if let Err(msg) = next.save() {
        dialog(|| error(hwnd, &msg));
        return false;
    }
    app(|a| {
        let old = std::mem::replace(&mut a.cfg, next);
        // Also covers page/scene flips revealing lazily-loaded icons.
        a.sync_icons();
        if let Some(label) = edit {
            a.undo = Some(old);
            a.toast = Some(label);
        }
        if let Some(scene) = a.cfg.locked {
            if scene != a.scene {
                a.set_target(a.target, None);
            }
        }
        a.set_hook();
        a.update_hints();
        a.log("settings_saved");
    });
    if edit.is_some() {
        SetTimer(hwnd, TOAST, 4800, None);
    }
    update_tray(hwnd, NIM_MODIFY);
    repaint(hwnd);
    true
}
unsafe fn undo(hwnd: HWND) {
    if let Some(prev) = app(|a| a.undo.clone()) {
        if configure(hwnd, None, |cfg| {
            cfg.global = prev.global;
            cfg.scenes = prev.scenes;
        }) {
            app(|a| {
                a.undo = None;
                a.toast = None;
            });
            KillTimer(hwnd, TOAST);
        }
    }
}
unsafe fn resize(hwnd: HWND, at: POINT) {
    let (work, dpi) = placement(at);
    let layout = app(|a| {
        a.layout = Layout::new(dpi, a.cfg.compact, a.cfg.labels).fit(work);
        a.update_hints();
        a.layout
    });
    let (x, y) = layout::position(at, work, &layout);
    SetWindowPos(
        hwnd,
        HWND_TOPMOST,
        x,
        y,
        layout.width,
        layout.height,
        SWP_NOACTIVATE,
    );
    desktop::rounded(hwnd, layout.width, layout.height, layout.px(50));
    repaint(hwnd);
}
unsafe fn show(hwnd: HWND, pt: POINT, gesture: bool) {
    if app(|a| a.modal) {
        return;
    }
    let fg = GetForegroundWindow();
    let target = if fg == hwnd {
        app(|a| a.target)
    } else {
        actions::capture(fg)
    };
    app(|a| {
        a.set_target(target, None);
        a.sync_icons();
        a.visible = true;
        a.anchor = pt;
        a.slide = gesture && a.cfg.slide;
        a.editing = false;
        a.pressed = Hit::None;
        a.dragging = None;
        a.toast = None;
        a.wheel = [0, 0];
        a.busy();
    });
    resize(hwnd, pt);
    ShowWindow(hwnd, SW_SHOW);
    SetForegroundWindow(hwnd);
    if GetForegroundWindow() == hwnd {
        SetFocus(hwnd);
    } else if !app(|a| a.pinned) {
        RegisterHotKey(hwnd, DISMISS_HOTKEY, MOD_NOREPEAT, VK_ESCAPE.into());
    }
    repaint(hwnd);
    UpdateWindow(hwnd);
}
unsafe fn hide(hwnd: HWND) {
    if !app(|a| {
        if !a.visible || a.modal {
            return false;
        }
        a.visible = false;
        a.pinned = false;
        a.editing = false;
        a.slide = false;
        a.dragging = None;
        a.pressed = Hit::None;
        a.busy();
        true
    }) {
        return;
    }
    UnregisterHotKey(hwnd, DISMISS_HOTKEY);
    KillTimer(hwnd, TRACK);
    if GetCapture() == hwnd {
        ReleaseCapture();
    }
    ShowWindow(hwnd, SW_HIDE);
}
fn dialog<R>(run: impl FnOnce() -> R) -> R {
    let was = app(|a| {
        let previous = a.modal;
        a.modal = true;
        a.busy();
        a.pressed = Hit::None;
        a.hover = Hit::None;
        a.dragging = None;
        a.slide = false;
        previous
    });
    let r = run();
    app(|a| {
        a.modal = was;
        a.busy();
    });
    r
}

unsafe fn execute(hwnd: HWND, kind: Kind) {
    let (target, pinned) = app(|a| (a.target, a.pinned));
    let result = dialog(|| match kind {
        Kind::App(path) => desktop::launch(&path),
        Kind::Builtin(id) => actions::run(hwnd, target, &id),
    });
    if let Err(msg) = result {
        app(|a| a.log("launch_failed"));
        dialog(|| error(hwnd, &msg));
        repaint(hwnd);
    } else if !pinned {
        hide(hwnd);
    }
}
unsafe fn replace(hwnd: HWND, i: usize, name: String, kind: Kind) {
    let scene = app(|a| a.scene);
    configure(hwnd, Some("已更新"), |cfg| {
        let (s, p) = slot(cfg, scene, i);
        let new = cfg.new_entry(name, kind);
        cfg.slots_mut(s)[p] = Some(new);
    });
}
unsafe fn search_items(hwnd: HWND, i: Option<usize>) {
    let cfg = app(|a| a.cfg.clone());
    match dialog(|| search::open(hwnd, &cfg, i.is_some())) {
        Ok(Some((name, kind))) => match i {
            Some(i) => replace(hwnd, i, name, kind),
            None => execute(hwnd, kind),
        },
        Err(e) => dialog(|| error(hwnd, &e)),
        _ => {}
    }
    repaint(hwnd);
}
unsafe fn edit(hwnd: HWND, i: usize, command: i32) {
    let ((s, p), entry) = app(|a| (slot(&a.cfg, a.scene, i), a.item(i).cloned()));
    match command {
        1 => search_items(hwnd, Some(i)),
        2 => {
            if let Some(mut item) = entry {
                match dialog(|| desktop::rename(hwnd, &item.name)) {
                    Ok(Some(name)) => {
                        item.name = name;
                        configure(hwnd, Some("已改名"), |cfg| {
                            cfg.slots_mut(s)[p] = Some(item)
                        });
                    }
                    Err(e) => dialog(|| error(hwnd, &e)),
                    _ => {}
                }
            }
        }
        3 => {
            configure(hwnd, Some("已移除"), |cfg| cfg.slots_mut(s)[p] = None);
        }
        4 => {
            if let Some(item) = entry {
                execute(hwnd, item.kind);
            }
        }
        _ => {}
    }
    repaint(hwnd);
}
unsafe fn cell_menu(hwnd: HWND, i: usize, point: POINT) {
    let occupied = app(|a| a.item(i).is_some());
    let choice = dialog(|| {
        if occupied {
            popup(
                hwnd,
                point,
                &[
                    (4, "运行"),
                    (0, ""),
                    (2, "重命名\tF2"),
                    (1, "替换应用或动作…"),
                    (0, ""),
                    (3, "从面板移除"),
                ],
            )
        } else {
            popup(hwnd, point, &[(1, "添加应用或动作…")])
        }
    });
    edit(hwnd, i, choice);
}
unsafe fn open_settings(hwnd: HWND) {
    let cfg = app(|a| a.cfg.clone());
    match dialog(|| settings::open(hwnd, cfg)) {
        Ok(Some(c)) => {
            let follow_changed = app(|a| a.cfg.follow != c.follow || a.cfg.locked != c.locked);
            if configure(hwnd, None, |cfg| *cfg = c) {
                let at = app(|a| {
                    if follow_changed {
                        a.set_target(a.target, None);
                    }
                    a.anchor
                });
                resize(hwnd, at);
            }
        }
        Err(e) => dialog(|| error(hwnd, &e)),
        _ => {}
    }
    repaint(hwnd);
}
unsafe fn activate(hwnd: HWND, t: Hit) {
    let scene = app(|a| a.scene);
    match t {
        Hit::Cell(i) => {
            let (editing, item) = app(|a| (a.editing, a.item(i).cloned()));
            if editing {
                if item.is_some() {
                    cell_menu(hwnd, i, cursor());
                } else {
                    search_items(hwnd, Some(i));
                }
            } else if let Some(e) = item {
                execute(hwnd, e.kind);
            } else {
                search_items(hwnd, Some(i));
            }
        }
        Hit::Edit => app(|a| a.editing = !a.editing),
        Hit::Search => search_items(hwnd, None),
        Hit::Pin => {
            let pin = app(|a| {
                a.pinned = !a.pinned;
                a.pinned
            });
            if pin {
                UnregisterHotKey(hwnd, DISMISS_HOTKEY);
                SetTimer(hwnd, TRACK, 300, None);
            } else {
                KillTimer(hwnd, TRACK);
            }
        }
        Hit::Close => hide(hwnd),
        Hit::Settings => open_settings(hwnd),
        Hit::Undo => undo(hwnd),
        Hit::GlobalPage(p) => {
            configure(hwnd, None, |c| c.global_page = p);
        }
        Hit::Page(p) => {
            configure(hwnd, None, |c| c.pages[scene.index()] = p);
        }
        Hit::Prev | Hit::Next => {
            configure(hwnd, None, |c| c.pages[scene.index()] ^= 1);
        }
        Hit::Lock => {
            let unlock = app(|a| a.cfg.locked.is_some());
            if configure(hwnd, None, |c| {
                c.locked = if unlock { None } else { Some(scene) }
            }) && unlock
            {
                app(|a| {
                    a.set_target(a.target, None);
                    a.update_hints();
                });
            }
        }
        Hit::Scene => {
            let menu: Vec<_> = Scene::ALL
                .iter()
                .enumerate()
                .map(|(i, s)| (i + 1, s.name()))
                .collect();
            let id = dialog(|| popup(hwnd, cursor(), &menu));
            if id > 0 {
                let next = Scene::ALL[id as usize - 1];
                if app(|a| a.cfg.locked.is_some()) {
                    configure(hwnd, None, |c| c.locked = Some(next));
                } else {
                    app(|a| {
                        a.set_target(a.target, Some(next));
                        a.update_hints();
                    });
                }
            }
        }
        Hit::None => {}
    }
    repaint(hwnd);
}

unsafe fn tray_menu(hwnd: HWND) {
    hide(hwnd);
    let toggle = app(|a| {
        if a.cfg.enabled {
            "暂停长按右键"
        } else {
            "启用长按右键"
        }
    });
    let choice = dialog(|| {
        popup(
            hwnd,
            cursor(),
            &[
                (1, "打开面板"),
                (2, "面板设置"),
                (3, toggle),
                (0, ""),
                (4, "退出 MicaDeck"),
            ],
        )
    });
    match choice {
        1 => show(hwnd, cursor(), false),
        2 => {
            show(hwnd, cursor(), false);
            open_settings(hwnd);
        }
        3 => {
            configure(hwnd, None, |c| c.enabled = !c.enabled);
            if app(|a| a.cfg.enabled && a.legacy) {
                dialog(|| error(hwnd, "请从旧版托盘菜单退出 v0.1，长按右键将自动启用。"));
            }
        }
        4 => {
            PostMessageW(hwnd, QUIT, 0, 0);
        }
        _ => {}
    }
}
unsafe fn key(hwnd: HWND, k: u16) {
    let focus = app(|a| a.hover);
    let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
    match k {
        VK_ESCAPE => hide(hwnd),
        VK_K if ctrl => search_items(hwnd, None),
        VK_Z if ctrl => undo(hwnd),
        VK_OEM_COMMA if ctrl => open_settings(hwnd),
        VK_RETURN | VK_SPACE => activate(hwnd, focus),
        VK_F2 | VK_APPS | VK_DELETE => {
            if let Hit::Cell(i) = focus {
                if k == VK_APPS {
                    let (x, y) = app(|a| a.layout.center(focus));
                    let mut pt = POINT { x, y };
                    ClientToScreen(hwnd, &mut pt);
                    cell_menu(hwnd, i, pt);
                } else {
                    edit(hwnd, i, if k == VK_F2 { 2 } else { 3 });
                }
            }
        }
        VK_PRIOR | VK_NEXT => activate(hwnd, Hit::Next),
        VK_LEFT | VK_UP | VK_RIGHT | VK_DOWN | VK_TAB => {
            let step = match k {
                VK_TAB if GetKeyState(VK_SHIFT as i32) < 0 => -1,
                VK_LEFT => -1,
                VK_UP => -4,
                VK_DOWN => 4,
                _ => 1,
            };
            let mut items: Vec<_> = (0..16).map(Hit::Cell).collect();
            if k == VK_TAB {
                items.extend(layout::TOOLS);
                items.extend([
                    Hit::Scene,
                    Hit::Lock,
                    Hit::Prev,
                    Hit::Next,
                    Hit::GlobalPage(0),
                    Hit::GlobalPage(1),
                ]);
            }
            let idx = items
                .iter()
                .position(|t| *t == focus)
                .map(|i| (i as i32 + step).rem_euclid(items.len() as i32) as usize)
                .unwrap_or(if step < 0 { items.len() - 1 } else { 0 });
            let old = app(|a| std::mem::replace(&mut a.hover, items[idx]));
            repaint_hits(hwnd, &[old, items[idx]]);
        }
        _ => {}
    }
}

unsafe fn legacy_running() -> bool {
    !FindWindowW(wide("KrisQuickPanel.Main.1").as_ptr(), null()).is_null()
}

fn moved(a: POINT, b: POINT, distance: i32) -> bool {
    a.x.abs_diff(b.x).max(a.y.abs_diff(b.y)) >= distance.max(1) as u32
}

unsafe fn release(hwnd: HWND, l: LPARAM) {
    let (from, to, drag) = app(|a| {
        let old = (a.pressed, a.point(l), a.dragging.take());
        a.pressed = Hit::None;
        old
    });
    if GetCapture() == hwnd {
        ReleaseCapture();
    }
    if let Some(i) = drag {
        if let Hit::Cell(j) = to {
            if i != j {
                let scene = app(|a| a.scene);
                configure(hwnd, Some("已换位"), |c| {
                    swap(c, slot(c, scene, i), slot(c, scene, j))
                });
            }
        }
    } else if from == to {
        activate(hwnd, to);
    }
    repaint(hwnd);
}

unsafe fn wheel(hwnd: HWND, w: WPARAM, l: LPARAM) {
    let mut pt = point(l);
    ScreenToClient(hwnd, &mut pt);
    let Some(lower) = app(|a| {
        if a.pressed != Hit::None || a.dragging.is_some() {
            return None;
        }
        let lower = a.layout.lower(pt.y);
        let d = &mut a.wheel[lower as usize];
        *d += (w >> 16) as i16 as i32;
        let steps = *d / 120;
        *d %= 120;
        (steps % 2 != 0).then_some(lower)
    }) else {
        return;
    };
    let scene = app(|a| a.scene);
    configure(hwnd, None, |cfg| {
        if lower {
            cfg.pages[scene.index()] ^= 1;
        } else {
            cfg.global_page ^= 1;
        }
    });
}

unsafe fn drop_file(hwnd: HWND, w: WPARAM) {
    match desktop::dropped(w as _) {
        Ok((pt, path)) => {
            let hit = app(|a| a.layout.hit(pt.x, pt.y));
            if let Hit::Cell(i) = hit {
                if app(|a| a.item(i).is_some())
                    && dialog(|| {
                        MessageBoxW(
                            hwnd,
                            wide("用拖入的应用替换此格？可按 Ctrl + Z 撤销。").as_ptr(),
                            wide(TITLE).as_ptr(),
                            MB_YESNO | MB_DEFBUTTON2,
                        )
                    }) != IDYES
                {
                    return;
                }
                let name = path
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .trim()
                    .to_owned();
                replace(hwnd, i, name, Kind::App(path));
            }
        }
        Err(e) => dialog(|| error(hwnd, &e)),
    }
}
unsafe fn track_foreground(hwnd: HWND) {
    if !app(|a| a.pinned && !a.editing && a.pressed == Hit::None) {
        return;
    }
    let fg = GetForegroundWindow();
    if fg.is_null() || fg == hwnd {
        return;
    }
    let t = actions::capture(fg);
    if app(|a| a.target != t) {
        app(|a| {
            a.set_target(t, None);
            a.sync_icons();
            a.update_hints();
        });
        repaint(hwnd);
    }
}

unsafe extern "system" fn window(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let state = STATE.with(|cell| {
        cell.try_borrow().ok().and_then(|s| {
            s.as_ref()
                .map(|a| (a.modal, a.taskbar_created, a.visible, a.pinned))
        })
    });
    let Some((modal, taskbar_created, visible, pinned)) = state else {
        return DefWindowProcW(hwnd, msg, w, l);
    };
    if msg == taskbar_created && msg != 0 {
        update_tray(hwnd, NIM_ADD);
        return 0;
    }
    match msg {
        WM_PAINT => app(|a| paint::paint(hwnd, &a.layout, &a.view())),
        WM_PRINTCLIENT if w != 0 => app(|a| paint::draw(w as HDC, &a.layout, &a.view())),
        WM_ERASEBKGND => return 1,
        WM_DESTROY => PostQuitMessage(0),
        WM_ACTIVATE if w & 0xffff == WA_INACTIVE as usize => {
            if !pinned && !modal {
                hide(hwnd);
            }
        }
        WM_ACTIVATE => {
            UnregisterHotKey(hwnd, DISMISS_HOTKEY);
            return DefWindowProcW(hwnd, msg, w, l);
        }
        _ if modal => return DefWindowProcW(hwnd, msg, w, l),
        WM_DISPLAYCHANGE if visible => hide(hwnd),
        WM_DPICHANGED if visible => repaint(hwnd),
        WM_EXITSIZEMOVE if visible => {
            let mut r = zeroed();
            GetWindowRect(hwnd, &mut r);
            let pt = app(|a| {
                let (x, y) = a.layout.center(Hit::None);
                a.anchor = POINT {
                    x: r.left + x,
                    y: r.top + y,
                };
                a.anchor
            });
            resize(hwnd, pt);
        }
        WM_CLOSE => hide(hwnd),
        WM_DISMISS_PANEL if !pinned => hide(hwnd),
        WM_HOTKEY if w == DISMISS_HOTKEY as usize => hide(hwnd),
        QUIT => PostQuitMessage(0),
        REOPEN => show(hwnd, cursor(), false),
        WM_SHOW_PANEL => show(
            hwnd,
            POINT {
                x: w as i32,
                y: l as i32,
            },
            true,
        ),
        WM_TIMER if w == LEGACY => {
            let legacy = legacy_running();
            if app(|a| a.legacy != legacy) {
                app(|a| {
                    a.legacy = legacy;
                    a.set_hook();
                });
                update_tray(hwnd, NIM_MODIFY);
            }
        }
        TRAY_EVENT => match l as u32 {
            WM_LBUTTONUP => show(hwnd, cursor(), false),
            WM_RBUTTONUP => tray_menu(hwnd),
            _ => {}
        },
        _ if !visible => return DefWindowProcW(hwnd, msg, w, l),
        WM_TIMER if w == TRACK => track_foreground(hwnd),
        WM_TIMER if w == TOAST => {
            KillTimer(hwnd, TOAST);
            app(|a| {
                a.toast = None;
                a.update_hints();
            });
            repaint(hwnd);
        }
        WM_SLIDE_END => {
            let mut pt = POINT {
                x: w as i32,
                y: l as i32,
            };
            let allow = app(|a| {
                std::mem::take(&mut a.slide) && !a.editing && moved(a.anchor, pt, a.layout.px(18))
            });
            if allow && WindowFromPoint(pt) == hwnd {
                ScreenToClient(hwnd, &mut pt);
                if let Hit::Cell(i) = app(|a| a.layout.hit(pt.x, pt.y)) {
                    if app(|a| a.hover == Hit::Cell(i) && a.item(i).is_some()) {
                        activate(hwnd, Hit::Cell(i));
                    }
                }
            }
        }
        WM_DROPFILES => drop_file(hwnd, w),
        WM_MOUSEMOVE => {
            let mut tracker = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as _,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            TrackMouseEvent(&mut tracker);
            let (change, active) = app(|a| {
                let hit = a.point(l);
                let old = (a.hover, a.dragging);
                if let Hit::Cell(i) = a.pressed {
                    if a.item(i).is_some() && moved(a.down, point(l), a.layout.px(5)) {
                        a.dragging = Some(i);
                    }
                }
                a.hover = hit;
                ((old.0, old.1, a.hover, a.dragging), hit != Hit::None)
            });
            SetCursor(LoadCursorW(
                null_mut(),
                if active { IDC_HAND } else { IDC_ARROW },
            ));
            let (old_hover, old_drag, hover, dragging) = change;
            if dragging.is_some() || old_drag.is_some() {
                if (old_hover, old_drag) != (hover, dragging) {
                    repaint(hwnd);
                }
            } else if old_hover != hover {
                repaint_hits(hwnd, &[old_hover, hover]);
            }
        }
        WM_MOUSELEAVE => {
            let old = app(|a| std::mem::replace(&mut a.hover, Hit::None));
            repaint_hits(hwnd, &[old]);
        }
        WM_LBUTTONDOWN => {
            let pt = point(l);
            if app(|a| a.toast.is_none() && a.layout.hit(pt.x, pt.y) == Hit::Undo) {
                SendMessageW(hwnd, WM_NCLBUTTONDOWN, HTCAPTION as usize, 0);
                return 0;
            }
            app(|a| {
                a.pressed = a.point(l);
                a.hover = a.pressed;
                a.down = point(l);
                a.slide = false;
            });
            SetCapture(hwnd);
            repaint(hwnd);
        }
        WM_CAPTURECHANGED => {
            app(|a| {
                a.pressed = Hit::None;
                a.dragging = None;
            });
            repaint(hwnd);
        }
        WM_LBUTTONUP => release(hwnd, l),
        WM_RBUTTONUP => {
            if let Hit::Cell(i) = app(|a| a.point(l)) {
                cell_menu(hwnd, i, cursor());
            }
        }
        WM_MOUSEWHEEL => wheel(hwnd, w, l),
        WM_KEYDOWN => key(hwnd, w as u16),
        _ => return DefWindowProcW(hwnd, msg, w, l),
    }
    0
}
unsafe fn run() -> Result<(), String> {
    let class = wide(CLASS);
    let mutex_name = wide(r"Local\MicaDeck.2");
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
    let cfg = Config::load().map_err(|msg| {
        format!(
            "{msg}\n\n原配置已保留。请修复或备份后移走文件，再重新启动。\n{}",
            path.display()
        )
    })?;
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
        hIcon: mark.handle(),
        hIconSm: small.handle(),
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
        394,
        485,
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
    let legacy = legacy_running();
    let mut a = App {
        undo: None,
        cfg,
        path,
        hook,
        icons: HashMap::new(),
        small,
        tips: desktop::Hints::new(hwnd),
        layout: Layout::new(96, false, true),
        visible: false,
        modal: false,
        taskbar_created: RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()),
        legacy,
        pinned: false,
        editing: false,
        scene: Scene::General,
        context: String::new(),
        context_icon: None,
        context_icons: HashMap::new(),
        hints: Vec::new(),
        target: None,
        hover: Hit::None,
        pressed: Hit::None,
        dragging: None,
        anchor: cursor(),
        down: zeroed(),
        slide: false,
        toast: None,
        wheel: [0, 0],
    };
    a.sync_icons();
    a.log("started");
    a.set_hook();
    STATE.with(|s| *s.borrow_mut() = Some(a));
    if !update_tray(hwnd, NIM_ADD) {
        return Err("无法添加托盘图标，请在桌面就绪后重试。".into());
    }
    DragAcceptFiles(hwnd, 1);
    SetTimer(hwnd, LEGACY, 1800, None);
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn swapping_between_pages_preserves_identity_and_empty_slots() {
        let mut c = Config {
            global_page: 1,
            ..Config::default()
        };
        c.pages[1] = 1;
        let x = slot(&c, Scene::Chrome, 1);
        let y = slot(&c, Scene::Chrome, 13);
        assert_eq!(x, (None, 9));
        assert_eq!(y, (Some(Scene::Chrome), 13));
        c.global[9] = None;
        let original = c.clone();
        swap(&mut c, x, y);
        assert_eq!(c.global[9], original.scenes[1][13]);
        assert!(c.scenes[1][13].is_none());
        swap(&mut c, y, x);
        assert_eq!(c, original);
        swap(&mut c, x, x);
        assert_eq!(c, original);
    }
    #[test]
    fn lock_is_independent_from_context_detection() {
        let mut c = Config::default();
        assert_eq!(resolve(&c, None), Scene::General);
        assert_eq!(resolve(&c, Some(Scene::Excel)), Scene::Excel);
        c.locked = Some(Scene::Chrome);
        assert_eq!(resolve(&c, Some(Scene::Files)), Scene::Chrome);
        c.locked = None;
        c.follow = false;
        assert_eq!(resolve(&c, Some(Scene::Chrome)), Scene::General);
    }
    #[test]
    fn slide_needs_explicit_motion() {
        let start = POINT { x: -10, y: 138 };
        assert!(!moved(start, POINT { x: 7, y: 140 }, 18));
        assert!(moved(start, POINT { x: -28, y: 146 }, 18));
    }
}
