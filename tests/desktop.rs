//! Run on an interactive Windows desktop with no existing instance:
//! cargo test --test desktop -- --ignored
//! Set KQP_CAPTURE_DIR to save panel.png and settings.png. No desktop capture.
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
    unsafe {
        FindWindowW(
            wide("KrisQuickPanel.Main.1").as_ptr(),
            wide("Kris Quick Panel").as_ptr(),
        )
    }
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
    slots[0] = json!({"name": "启动测试", "path": build_probe(root)});
    let windows = PathBuf::from(env::var_os("SystemRoot").unwrap());
    for (slot, (name, rel)) in slots[1..].iter_mut().zip([
        ("文件管理", "explorer.exe"),
        ("记事本", r"System32\notepad.exe"),
        ("计算器", r"System32\calc.exe"),
        ("画图", r"System32\mspaint.exe"),
        ("任务管理器", r"System32\Taskmgr.exe"),
        ("截图工具", r"System32\SnippingTool.exe"),
        ("字符映射表", r"System32\charmap.exe"),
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
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(self.hwnd, &mut pid) };
        pid == self.child.id()
    }

    fn start(root: &Path, event: &str) -> Self {
        assert!(
            find_panel().is_null(),
            "Close the existing Kris Quick Panel instance before testing."
        );
        let child = Command::new(env!("CARGO_BIN_EXE_kris-quick-panel"))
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

    fn send(&self, msg: u32, wp: usize, lp: isize) {
        assert!(self.owned(), "Lost test process window");
        let sent = unsafe {
            SendMessageTimeoutW(self.hwnd, msg, wp, lp, SMTO_ABORTIFHUNG, 3000, null_mut())
        };
        assert_ne!(sent, 0, "Window did not process message {msg:#x}");
    }

    fn visible(&self, expected: bool) {
        assert!(self.owned());
        assert_eq!(unsafe { IsWindowVisible(self.hwnd) } != 0, expected);
    }

    fn size(&self) -> (i32, i32) {
        self.visible(true);
        let mut r: RECT = unsafe { mem::zeroed() };
        assert_ne!(unsafe { GetClientRect(self.hwnd, &mut r) }, 0);
        assert!(r.right > 0 && r.bottom > 0);
        (r.right, r.bottom)
    }

    fn click(&self, x: i32, y: i32) {
        let (w, h) = self.size();
        let point = ((x * w / 384) | ((y * h / 444) << 16)) as isize;
        self.send(WM_LBUTTONDOWN, 1, point);
        self.send(WM_LBUTTONUP, 0, point);
    }

    fn capture(&self, name: &str) {
        let Some(dir) = env::var_os("KQP_CAPTURE_DIR").map(PathBuf::from) else {
            return;
        };
        fs::create_dir_all(&dir).unwrap();
        let file = wide(dir.join(name));
        let (w, h) = self.size();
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
            let printed = PrintWindow(self.hwnd, dc, 1); // PW_CLIENTONLY
            GdiFlush();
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

#[test]
#[ignore = "requires an interactive Windows desktop and no other instance"]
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
    // Also exercise a true first launch with absent config in an isolated folder.
    let first_run = sandbox.0.join("fresh");
    fs::create_dir(&first_run).unwrap();
    {
        let fresh = Panel::start(&first_run, &id);
        let default: Value = serde_json::from_slice(
            &fs::read(first_run.join("KrisQuickPanel/config.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(default["hold_ms"], 350);
        assert_eq!(default["enabled"], true);
        assert_eq!(default["slots"].as_array().unwrap().len(), 16);
        fresh.capture("first-run.png");
        fresh.click(310, 30);
        fresh.capture("defaults.png");
    }
    let config = seed_config(&sandbox.0);
    let event_name = format!(r"Local\{id}");
    let raw = unsafe { CreateEventW(null(), 1, 0, wide(&event_name).as_ptr()) };
    assert!(!raw.is_null());
    let ready = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut panel = Panel::start(&sandbox.0, &event_name);

    for (message, wp) in [(WM_KEYDOWN, 0x1b), (WM_CLOSE, 0), (HIDE, 0)] {
        panel.send(message, wp, 0);
        panel.visible(false);
        panel.send(SHOW, 300, 280);
        panel.visible(true);
    }
    panel.capture("panel.png");
    panel.click(310, 30);
    panel.click(336, 185);
    let saved: Value = serde_json::from_slice(&fs::read(&config).unwrap()).unwrap();
    assert_eq!(saved["hold_ms"], 400);
    panel.capture("settings.png");
    panel.click(30, 30);
    // F2 opens a native modal editor. Only message our own test process.
    panel.send(WM_MOUSEMOVE, 0, 0);
    panel.send(WM_KEYDOWN, 0x09, 0);
    unsafe {
        PostMessageW(panel.hwnd, WM_KEYDOWN, 0x71, 0);
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let dlg = FindWindowW(wide("#32770").as_ptr(), wide("应用名称").as_ptr());
            let mut pid = 0;
            if !dlg.is_null()
                && GetWindowThreadProcessId(dlg, &mut pid) != 0
                && pid == panel.child.id()
                && GetWindow(dlg, GW_OWNER) == panel.hwnd
                && IsWindowVisible(dlg) != 0
            {
                let input = GetDlgItem(dlg, 201);
                let mut buf = [0u16; 65];
                let len = SendMessageW(input, WM_GETTEXT, buf.len(), buf.as_mut_ptr() as isize);
                assert_eq!(String::from_utf16_lossy(&buf[..len as usize]), "启动测试");
                assert_ne!(
                    SendMessageW(input, WM_SETTEXT, 0, wide("新名字").as_ptr() as isize),
                    0
                );
                let len = SendMessageW(input, WM_GETTEXT, buf.len(), buf.as_mut_ptr() as isize);
                assert_eq!(String::from_utf16_lossy(&buf[..len as usize]), "新名字");
                assert_ne!(PostMessageW(GetDlgItem(dlg, 1), BM_CLICK, 0, 0), 0);
                break;
            }
            assert!(Instant::now() < deadline, "No owned label editor");
            thread::sleep(Duration::from_millis(15));
        }
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    while serde_json::from_slice::<Value>(&fs::read(&config).unwrap()).unwrap()["slots"][0]["name"]
        != "新名字"
    {
        assert!(Instant::now() < deadline, "Changed label was not saved");
        thread::sleep(Duration::from_millis(20));
    }
    panel.click(57, 102);
    panel.visible(false);
    assert_eq!(
        unsafe { WaitForSingleObject(ready.as_raw_handle(), 5000) },
        WAIT_OBJECT_0
    );

    panel.send(QUIT, 0, 0);
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if let Some(status) = panel.child.try_wait().unwrap() {
            assert!(status.success());
            break;
        }
        assert!(Instant::now() < deadline, "Panel did not exit cleanly");
        thread::sleep(Duration::from_millis(25));
    }
}
