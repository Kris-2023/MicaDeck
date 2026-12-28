//! Run on an interactive Windows desktop with no existing MicaDeck instance:
//! cargo test --test desktop -- --ignored
//! Set KQP_CAPTURE_DIR for client-area PNGs. Messages target only the child PID.
#![cfg(windows)]

use serde_json::{json, Value};
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use std::{env, fs, mem, thread};
use windows_sys::{
    core::GUID,
    Win32::{
        Foundation::*,
        Graphics::{
            Gdi::*,
            GdiPlus::{
                GdipCreateBitmapFromScan0, GdipDisposeImage, GdipSaveImageToFile, GdiplusShutdown,
                GdiplusStartup, GdiplusStartupInput,
            },
        },
        System::Threading::{CreateEventW, WaitForSingleObject},
        UI::{HiDpi::*, WindowsAndMessaging::*},
    },
};

const SHOW: u32 = WM_APP + 7;
const HIDE: u32 = WM_APP + 11;
const QUIT: u32 = WM_APP + 12;

fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(Some(0)).collect()
}

fn find_panel() -> HWND {
    unsafe { FindWindowW(wide("MicaDeck.Main.2").as_ptr(), wide("MicaDeck").as_ptr()) }
}

struct Sandbox(PathBuf);

impl Drop for Sandbox {
    fn drop(&mut self) {
        // The launch probe may take a moment to exit after setting its event.
        for _ in 0..30 {
            if fs::remove_dir_all(&self.0).is_ok() || !self.0.exists() {
                return;
            }
            thread::sleep(Duration::from_millis(30));
        }
        eprintln!("Could not remove test directory {:?}", self.0);
    }
}

/// A GUI executable which only signals the test's unique event and exits.
/// No argument parsing, shell, user applications or filesystem writes at launch.
fn build_probe(root: &Path) -> PathBuf {
    fs::write(
        root.join("probe.rs"),
        r#"#![windows_subsystem = "windows"]
        #[link(name = "kernel32")]
        extern "system" {
            fn OpenEventW(access: u32, inherit: i32, name: *const u16) -> isize;
            fn SetEvent(event: isize) -> i32;
            fn CloseHandle(event: isize) -> i32;
        }
        fn main() {
            let name: Vec<u16> = std::env::var("KQP_TEST_EVENT").unwrap()
                .encode_utf16().chain(Some(0)).collect();
            unsafe {
                let event = OpenEventW(2, 0, name.as_ptr());
                if event != 0 { SetEvent(event); CloseHandle(event); }
            }
        }"#,
    )
    .unwrap();
    let mut rustc = Command::new(env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()));
    if cfg!(target_env = "gnu") {
        rustc.args(["-C", "link-self-contained=yes"]);
    }
    assert!(rustc
        .current_dir(root)
        .args(["--edition=2021", "probe.rs", "-o", "probe.exe"])
        .status()
        .unwrap()
        .success());
    root.join("probe.exe")
}

fn seed_config(root: &Path) -> PathBuf {
    let mut slots = vec![Value::Null; 16];
    let probe = build_probe(root);
    slots[0] = json!({"name": "启动测试", "path": probe});
    // A failed drag should never open another program.
    slots[1] = json!({"name":"拖动测试", "path": probe});
    slots[15] = json!({"name":"跨页保留","path":probe});
    let windows = PathBuf::from(env::var_os("SystemRoot").unwrap());
    for (slot, (name, rel)) in slots[2..8].iter_mut().zip([
        ("文件管理", "explorer.exe"),
        ("记事本", r"System32\notepad.exe"),
        ("计算器", r"System32\calc.exe"),
        ("画图", r"System32\mspaint.exe"),
        ("任务管理器", r"System32\Taskmgr.exe"),
        ("截图工具", r"System32\SnippingTool.exe"),
    ]) {
        let path = windows.join(rel);
        if path.is_file() {
            *slot = json!({"name": name, "path": path});
        }
    }
    let path = root.join("KrisQuickPanel").join("config.json");
    fs::create_dir(path.parent().unwrap()).unwrap();
    fs::write(
        &path,
        json!({
            "schema_version": 1, "enabled": false, "hold_ms": 350,
            "tolerance": 8, "diagnostics": false, "slots": slots
        })
        .to_string(),
    )
    .unwrap();
    path
}

struct Panel {
    child: Child,
    hwnd: HWND,
}

impl Panel {
    fn owned(&self) -> bool {
        self.owns(self.hwnd)
    }
    fn owns(&self, hwnd: HWND) -> bool {
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        pid == self.child.id()
    }

    fn start(root: &Path, event: &str) -> Self {
        assert!(
            find_panel().is_null(),
            "Close the existing MicaDeck instance before testing."
        );
        let child = Command::new(env!("CARGO_BIN_EXE_micadeck"))
            .env("APPDATA", root)
            .env("KQP_TEST_EVENT", event)
            .current_dir(root)
            .spawn()
            .unwrap();
        let mut panel = Self {
            child,
            hwnd: null_mut(),
        };
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            panel.hwnd = find_panel();
            if panel.owned() && unsafe { IsWindowVisible(panel.hwnd) } != 0 {
                return panel;
            }
            assert!(
                panel.child.try_wait().unwrap().is_none(),
                "Panel exited on startup"
            );
            assert!(
                Instant::now() < deadline,
                "No visible test panel on startup"
            );
            thread::sleep(Duration::from_millis(25));
        }
    }

    fn send_to(&self, hwnd: HWND, msg: u32, wp: usize, lp: isize) -> usize {
        assert!(self.owns(hwnd), "Lost the test window");
        let mut result = 0;
        let sent =
            unsafe { SendMessageTimeoutW(hwnd, msg, wp, lp, SMTO_ABORTIFHUNG, 5000, &mut result) };
        assert_ne!(sent, 0, "Window did not process message {msg:#x}");
        result
    }

    fn send(&self, msg: u32, wp: usize, lp: isize) {
        self.send_to(self.hwnd, msg, wp, lp);
    }

    fn post(&self, hwnd: HWND, msg: u32, wp: usize, lp: isize) {
        assert!(self.owns(hwnd), "Lost the test window");
        assert_ne!(unsafe { PostMessageW(hwnd, msg, wp, lp) }, 0);
    }

    fn visible(&self, expected: bool) {
        assert!(self.owned());
        assert_eq!(unsafe { IsWindowVisible(self.hwnd) } != 0, expected);
    }

    fn show(&self) {
        if unsafe { IsWindowVisible(self.hwnd) } == 0 {
            self.send(SHOW, 300, 280);
        }
        self.visible(true);
    }

    fn size(&self, hwnd: HWND) -> (i32, i32) {
        assert!(self.owns(hwnd));
        assert_ne!(unsafe { IsWindowVisible(hwnd) }, 0);
        let mut r: RECT = unsafe { mem::zeroed() };
        assert_ne!(unsafe { GetClientRect(hwnd, &mut r) }, 0);
        assert!(r.right > 0 && r.bottom > 0);
        (r.right, r.bottom)
    }

    fn point(&self, x: i32, y: i32) -> isize {
        let (w, h) = self.size(self.hwnd);
        packed(x * w / 394, y * h / 485)
    }

    fn click(&self, x: i32, y: i32) {
        let pt = self.point(x, y);
        self.send(WM_LBUTTONDOWN, 1, pt);
        self.send(WM_LBUTTONUP, 0, pt);
    }

    fn wheel(&self, y: i32, delta: i16) {
        let (w, h) = self.size(self.hwnd);
        let mut pt = POINT {
            x: w / 2,
            y: y * h / 485,
        };
        assert_ne!(unsafe { ClientToScreen(self.hwnd, &mut pt) }, 0);
        self.send(
            WM_MOUSEWHEEL,
            (delta as u16 as usize) << 16,
            packed(pt.x, pt.y),
        );
    }

    fn open_modal(&self, x: i32, title: &str) -> HWND {
        // Post both edges. A modal DialogBox nested in a synchronous click would
        // prevent the test thread from driving the dialog that needs to close.
        let pt = self.point(x, 31);
        self.post(self.hwnd, WM_LBUTTONDOWN, 1, pt);
        self.post(self.hwnd, WM_LBUTTONUP, 0, pt);
        self.dialog(title)
    }

    fn dialog(&self, title: &str) -> HWND {
        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            let dlg = unsafe { FindWindowW(wide("#32770").as_ptr(), wide(title).as_ptr()) };
            if !dlg.is_null() && self.owns(dlg) && unsafe { IsWindowVisible(dlg) } != 0 {
                return dlg;
            }
            assert!(Instant::now() < deadline, "No child dialog {title}");
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn setting_click(&self, dlg: HWND, x: i32, y: i32) {
        let (w, h) = self.size(dlg);
        let pt = packed(x * w / 686, y * h / 488);
        self.send_to(dlg, WM_LBUTTONDOWN, 1, pt);
        self.send_to(dlg, WM_LBUTTONUP, 0, pt);
    }

    fn control(&self, dlg: HWND, id: i32) -> HWND {
        assert!(self.owns(dlg));
        let control = unsafe { GetDlgItem(dlg, id) };
        assert!(self.owns(control), "Missing child control {id}");
        control
    }

    fn text(&self, dlg: HWND, id: i32) -> String {
        let mut buf = [0u16; 512];
        let n = self.send_to(
            self.control(dlg, id),
            WM_GETTEXT,
            buf.len(),
            buf.as_mut_ptr() as isize,
        );
        String::from_utf16_lossy(&buf[..n])
    }

    fn set_text(&self, dlg: HWND, id: i32, text: &str) {
        // Replace the selected text as an edit. WM_SETTEXT on multiline edits
        // does not notify the dialog of a user change.
        use windows_sys::Win32::UI::Controls::{EM_REPLACESEL, EM_SETSEL};
        let field = self.control(dlg, id);
        self.send_to(field, EM_SETSEL, 0, -1);
        self.send_to(field, EM_REPLACESEL, 0, wide(text).as_ptr() as isize);
        assert_eq!(self.text(dlg, id), text);
    }

    fn close_modal(&self, dlg: HWND) {
        self.post(dlg, WM_CLOSE, 0, 0);
        self.wait_closed(dlg);
    }

    fn wait_closed(&self, dlg: HWND) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while self.owns(dlg) {
            assert!(Instant::now() < deadline, "Dialog did not close");
            thread::sleep(Duration::from_millis(20));
        }
        self.send(WM_NULL, 0, 0);
    }

    fn finish(mut self) {
        self.post(self.hwnd, QUIT, 0, 0);
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success());
                return;
            }
            assert!(Instant::now() < deadline, "Panel did not exit cleanly");
            thread::sleep(Duration::from_millis(25));
        }
    }

    fn capture(&self, name: &str) {
        self.capture_window(self.hwnd, name);
    }

    fn capture_window(&self, hwnd: HWND, name: &str) {
        let Some(dir) = env::var_os("KQP_CAPTURE_DIR").map(PathBuf::from) else {
            return;
        };
        fs::create_dir_all(&dir).unwrap();
        let file = wide(dir.join(name));
        let (w, h) = self.size(hwnd);
        // PrintWindow is exposed under Win32_Storage_Xps in windows-sys.
        #[link(name = "user32")]
        extern "system" {
            fn PrintWindow(hwnd: HWND, dc: HDC, flags: u32) -> i32;
        }
        // The DIB belongs to a memory DC. No desktop DC or screen copy is used.
        unsafe {
            let mut info: BITMAPINFO = mem::zeroed();
            info.bmiHeader.biSize = mem::size_of::<BITMAPINFOHEADER>() as u32;
            info.bmiHeader.biWidth = w;
            info.bmiHeader.biHeight = -h;
            info.bmiHeader.biPlanes = 1;
            info.bmiHeader.biBitCount = 32;
            let dc = CreateCompatibleDC(null_mut());
            let mut bits = null_mut();
            let dib = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            assert!(!dc.is_null() && !dib.is_null() && !bits.is_null());
            let old = SelectObject(dc, dib);
            let printed = PrintWindow(hwnd, dc, 1); // PW_CLIENTONLY
            GdiFlush();
            let pixels = std::slice::from_raw_parts(bits.cast::<u32>(), (w * h) as usize);
            let painted = pixels.iter().any(|p| *p != pixels[0]);
            SelectObject(dc, old);
            DeleteDC(dc);
            let mut input: GdiplusStartupInput = mem::zeroed();
            input.GdiplusVersion = 1;
            let mut token = 0;
            assert_eq!(GdiplusStartup(&mut token, &input, null_mut()), 0);
            let mut bitmap = null_mut();
            let rgb32 = 0x22009;
            let png = GUID::from_u128(0x557cf406_1a04_11d3_9a73_0000f81ef32e);
            let status = GdipCreateBitmapFromScan0(w, h, 4 * w, rgb32, bits.cast(), &mut bitmap);
            let saved = if status == 0 {
                let result = GdipSaveImageToFile(bitmap.cast(), file.as_ptr(), &png, null());
                GdipDisposeImage(bitmap.cast());
                result
            } else {
                status
            };
            GdiplusShutdown(token);
            DeleteObject(dib);
            assert_ne!(printed, 0, "PrintWindow failed");
            assert!(painted, "Blank client area in {name}");
            assert_eq!(saved, 0, "PNG save failed");
        }
    }
}

impl Drop for Panel {
    fn drop(&mut self) {
        if self.owned() {
            unsafe { PostMessageW(self.hwnd, QUIT, 0, 0) };
        }
        for _ in 0..40 {
            if let Result::Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            thread::sleep(Duration::from_millis(25));
        }
        // Only our child, e.g. if a failed assertion left a modal dialog open.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn packed(x: i32, y: i32) -> isize {
    ((x as u16 as u32) | ((y as u16 as u32) << 16)) as isize
}

fn read_config(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

fn await_saved(path: &Path, key: &str, condition: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        let cfg = read_config(path);
        if condition(&cfg) {
            return cfg;
        }
        assert!(Instant::now() < deadline, "Did not persist {key}");
        thread::sleep(Duration::from_millis(20));
    }
}

fn first_run(root: &Path, id: &str) {
    fs::create_dir(root).unwrap();
    let path = root.join(r"MicaDeck\config.json");
    let fresh = Panel::start(root, id);
    let default = read_config(&path);
    assert_eq!(default["schema_version"], 2);
    assert_eq!(default["hold_ms"], 350);
    assert_eq!(default["enabled"], true);
    assert_eq!(default["slide"], false);
    assert_eq!(default["global"].as_array().unwrap().len(), 16);
    assert_eq!(default["scenes"].as_array().unwrap().len(), 4);
    assert!(!path.with_file_name("config.v1.backup.json").exists());
    fresh.capture("first-run.png");

    let dlg = fresh.open_modal(330, "MicaDeck 设置");
    fresh.setting_click(dlg, 493, 112);
    fresh.capture_window(dlg, "settings.png");
    fresh.setting_click(dlg, 86, 136);
    fresh.setting_click(dlg, 620, 108);
    fresh.capture_window(dlg, "settings-dark.png");
    assert_eq!(
        read_config(&path),
        default,
        "Settings must be staged until close"
    );
    fresh.close_modal(dlg);
    let mut saved = await_saved(&path, "settings", |cfg| {
        cfg["hold_ms"] == 400 && cfg["dark"] == true
    });
    assert_eq!(saved["global"], default["global"]);
    fresh.show();
    fresh.capture("panel-dark.png");
    fresh.finish();

    // Seed a browser scene without activating, opening, or addressing any real browser.
    saved["locked"] = json!("chrome");
    saved["pages"] = json!([0, 1, 0, 0]);
    saved["dark"] = json!(false);
    fs::write(&path, serde_json::to_vec_pretty(&saved).unwrap()).unwrap();
    let commerce = Panel::start(root, id);
    commerce.capture("commerce.png");
    assert_eq!(read_config(&path), saved);
    // Open both local tools from their actual slots. Never write to the clipboard.
    for (x, y, title) in [(243, 329, "清理链接"), (150, 413, "单位换算")] {
        let pt = commerce.point(x, y);
        commerce.post(commerce.hwnd, WM_LBUTTONDOWN, 1, pt);
        commerce.post(commerce.hwnd, WM_LBUTTONUP, 0, pt);
        let d = commerce.dialog(title);
        if title == "清理链接" {
            commerce.set_text(
                d,
                310,
                "https://shop.example/p?a=1&utm_term=z&variant=7&a=2#blue",
            );
            assert_eq!(
                commerce.text(d, 312),
                "https://shop.example/p?a=1&variant=7&a=2#blue"
            );
            commerce.capture_window(d, "clean.png");
            commerce.set_text(d, 310, "https://shop.example/p?sig=abc&utm_term=z");
            assert!(commerce.text(d, 312).is_empty());
        } else {
            assert_eq!(commerce.text(d, 312), "121.92 × 60.96 cm");
            commerce.set_text(d, 310, "36");
            assert_eq!(commerce.text(d, 312), "91.44 × 60.96 cm");
            commerce.capture_window(d, "dimensions.png");
        }
        commerce.close_modal(d);
        commerce.show();
    }
    commerce.click(298, 31);
    commerce.send(WM_ACTIVATE, WA_INACTIVE as usize, 0);
    commerce.visible(true);
    commerce.click(298, 31);
    assert_eq!(
        read_config(&path)["locked"],
        "chrome",
        "Pin must not change the scenario lock"
    );
    commerce.wheel(96, -120);
    let global = await_saved(&path, "global page", |cfg| cfg["global_page"] == 1);
    assert_eq!(global["pages"], json!([0, 1, 0, 0]));
    commerce.wheel(320, 120);
    let lower = await_saved(&path, "scene page", |cfg| {
        cfg["pages"] == json!([0, 0, 0, 0])
    });
    assert_eq!(lower["global_page"], 1);
    assert_eq!(lower["global"], default["global"]);
    commerce.finish();
    let reopened = Panel::start(root, id);
    assert_eq!(read_config(&path), lower);
    reopened.finish();
}

fn search_and_calculate(panel: &Panel) {
    let search = panel.open_modal(235, "MicaDeck · 搜索");
    panel.set_text(search, 301, "价格计算");
    let list = panel.control(search, 302);
    assert!(panel.send_to(list, LB_GETCOUNT, 0, 0) > 0);
    assert_eq!(panel.send_to(list, LB_GETCURSEL, 0, 0), 0);
    // Check the selected result before running it. Never launch an installed app from search.
    assert!(panel.text(search, 303).starts_with("price "));
    panel.capture_window(search, "search.png");
    panel.post(panel.control(search, 1), BM_CLICK, 0, 0);
    let price = panel.dialog("价格计算");
    assert_eq!(panel.text(price, 312), "$339.15");
    panel.set_text(price, 310, "250");
    panel.set_text(price, 311, "20");
    assert_eq!(panel.text(price, 312), "$200.00");
    panel.capture_window(price, "price.png");
    // Closing the preview never presses Copy.
    panel.close_modal(price);
    panel.show();
}

#[test]
#[ignore = "requires an interactive Windows desktop and no other MicaDeck instance"]
fn desktop_smoke() {
    unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let id = format!(
        "kqp-smoke-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let path = env::temp_dir().join(&id);
    fs::create_dir(&path).unwrap();
    let sandbox = Sandbox(path);

    first_run(&sandbox.0.join("fresh"), &id);
    let original = seed_config(&sandbox.0);
    let before = fs::read(&original).unwrap();
    let config = sandbox.0.join(r"MicaDeck\config.json");
    let backup = config.with_file_name("config.v1.backup.json");
    let event_name = format!(r"Local\{id}");
    let raw = unsafe { CreateEventW(null(), 1, 0, wide(&event_name).as_ptr()) };
    assert!(!raw.is_null());
    let ready = unsafe { OwnedHandle::from_raw_handle(raw) };
    let panel = Panel::start(&sandbox.0, &event_name);
    let old = read_config(&original);
    let migrated = read_config(&config);
    assert_eq!(migrated["schema_version"], 2);
    for field in ["enabled", "hold_ms", "tolerance", "diagnostics"] {
        assert_eq!(migrated[field], old[field]);
    }
    assert_eq!(migrated["global"].as_array().unwrap().len(), 16);
    for i in 0..16 {
        let slot = &old["slots"][i];
        let entry = &migrated["global"][i];
        if slot.is_null() {
            assert!(entry.is_null());
        } else {
            assert_eq!(entry["name"], slot["name"]);
            assert_eq!(entry["kind"]["app"], slot["path"]);
        }
    }
    assert_eq!(fs::read(&backup).unwrap(), before);
    for (message, wp) in [(WM_KEYDOWN, 0x1b), (WM_CLOSE, 0), (HIDE, 0)] {
        panel.send(message, wp, 0);
        panel.visible(false);
        panel.show();
    }
    panel.capture("panel.png");
    search_and_calculate(&panel);
    let first = panel.point(58, 96);
    let second = panel.point(150, 96);
    panel.send(WM_LBUTTONDOWN, 1, first);
    panel.send(WM_MOUSEMOVE, 1, second);
    panel.send(WM_LBUTTONUP, 0, second);
    let swapped = await_saved(&config, "drag", |c| c["global"][1] == migrated["global"][0]);
    assert_eq!(swapped["global"][0], migrated["global"][1]);
    assert_eq!(swapped["scenes"], migrated["scenes"]);
    panel.click(80, 30);
    await_saved(&config, "undo", |c| c["global"] == migrated["global"]);
    // Keep both synthetic events in queue order. Sending a synchronous hover
    // and posting F2 separately can let the real pointer's leave arrive first.
    panel.post(panel.hwnd, WM_MOUSEMOVE, 0, first);
    panel.post(panel.hwnd, WM_KEYDOWN, 0x71, 0);
    let editor = panel.dialog("应用名称");
    assert_eq!(panel.text(editor, 201), "启动测试");
    panel.set_text(editor, 201, "新名字");
    panel.post(panel.control(editor, 1), BM_CLICK, 0, 0);
    panel.wait_closed(editor);
    let renamed = await_saved(&config, "rename", |c| c["global"][0]["name"] == "新名字");
    assert_eq!(renamed["global"][0]["id"], migrated["global"][0]["id"]);
    assert_eq!(renamed["global"][0]["kind"], migrated["global"][0]["kind"]);
    panel.show();
    assert_eq!(
        unsafe { WaitForSingleObject(ready.as_raw_handle(), 0) },
        WAIT_TIMEOUT,
        "Probe executed before launch"
    );
    panel.click(58, 96);
    panel.visible(false);
    assert_eq!(
        unsafe { WaitForSingleObject(ready.as_raw_handle(), 5000) },
        WAIT_OBJECT_0
    );
    panel.finish();
    let restored = Panel::start(&sandbox.0, &event_name);
    assert_eq!(read_config(&config)["global"], renamed["global"]);
    restored.finish();
    assert_eq!(fs::read(&backup).unwrap(), before);
    assert_eq!(fs::read(&original).unwrap(), before);
}
