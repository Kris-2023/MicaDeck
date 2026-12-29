//! Built-in actions exclusively use fixed commands or a single guarded chord.
use crate::{config::Scene, wide};
use std::{
    ffi::OsString,
    mem::{size_of, zeroed},
    os::windows::ffi::OsStringExt,
    path::PathBuf,
    process::Command,
    ptr::null,
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::*,
    System::{
        DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
        LibraryLoader::GetModuleHandleW,
        Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE},
        SystemInformation::{GetSystemDirectoryW, GetWindowsDirectoryW},
        Threading::*,
    },
    UI::{
        Controls::{EM_SETLIMITTEXT, EM_SETSEL},
        Input::KeyboardAndMouse::*,
        Shell::ShellExecuteW,
        WindowsAndMessaging::*,
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    pub hwnd: HWND,
    pub scene: Scene,
    pid: u32,
    tid: u32,
    started: u64,
    focus: HWND,
}

fn scene_for(exe: &str, class: &str) -> Scene {
    match (exe.to_ascii_lowercase().as_str(), class) {
        ("chrome.exe" | "msedge.exe", "Chrome_WidgetWin_1") => Scene::Chrome,
        ("excel.exe", "XLMAIN") => Scene::Excel,
        ("explorer.exe", "CabinetWClass" | "ExploreWClass") => Scene::Files,
        _ => Scene::General,
    }
}

// Check creation time as well as PID because Windows reuses IDs.
fn process(pid: u32) -> Option<(PathBuf, u64)> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let mut buf = vec![0u16; 32768];
        let mut size = buf.len() as u32;
        let mut start: FILETIME = zeroed();
        let ok = QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut size) != 0
            && GetProcessTimes(
                handle,
                &mut start,
                &mut zeroed(),
                &mut zeroed(),
                &mut zeroed(),
            ) != 0;
        CloseHandle(handle);
        ok.then(|| {
            (
                PathBuf::from(OsString::from_wide(&buf[..size as usize])),
                ((start.dwHighDateTime as u64) << 32) | start.dwLowDateTime as u64,
            )
        })
    }
}

fn gui(tid: u32) -> Option<GUITHREADINFO> {
    unsafe {
        let mut info: GUITHREADINFO = zeroed();
        info.cbSize = size_of::<GUITHREADINFO>() as u32;
        (GetGUIThreadInfo(tid, &mut info) != 0).then_some(info)
    }
}

pub fn capture(hwnd: HWND) -> Option<Target> {
    unsafe {
        let mut pid = 0;
        let tid = GetWindowThreadProcessId(hwnd, &mut pid);
        if tid == 0 || pid == GetCurrentProcessId() || GetAncestor(hwnd, GA_ROOT) != hwnd {
            return None;
        }
        let (path, started) = process(pid)?;
        let mut class = [0u16; 256];
        let n = GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32);
        if n <= 0 {
            return None;
        }
        let scene = scene_for(
            path.file_name()?.to_str()?,
            &String::from_utf16_lossy(&class[..n as usize]),
        );
        let focus = gui(tid)?.hwndFocus;
        Some(Target {
            hwnd,
            scene,
            pid,
            tid,
            started,
            focus,
        })
    }
}

impl Target {
    pub fn path(&self) -> Option<PathBuf> {
        let mut pid = 0;
        if unsafe { GetWindowThreadProcessId(self.hwnd, &mut pid) } != self.tid || pid != self.pid {
            return None;
        }
        let (path, started) = process(pid)?;
        (self.started == started).then_some(path)
    }
    /// Display name for an already-queried process path, so callers on the
    /// panel-summon path do not query the process twice.
    pub fn name_of(path: Option<&std::path::Path>) -> String {
        let Some(path) = path else {
            return "通用".into();
        };
        let stem = path.file_stem().unwrap_or_default().to_string_lossy();
        match stem.to_ascii_lowercase().as_str() {
            "chrome" => "Chrome".into(),
            "msedge" => "Edge".into(),
            "excel" => "Excel".into(),
            "explorer" => "文件管理器".into(),
            _ => stem.into_owned(),
        }
    }
    fn permits(self, scene: Scene, current: Option<Target>) -> bool {
        (scene == Scene::General || scene == self.scene)
            && current == Some(self)
            && !self.focus.is_null()
    }
}

const CLEAN: isize = 201;
const UNIT: isize = 202;
const PRICE: isize = 203;

enum Action {
    Tool(isize),
    Web(&'static str),
    Program(&'static str, Option<&'static str>),
    Shortcut(Scene, &'static [u16]),
}

fn action(id: &str) -> Option<(&'static str, Action)> {
    use Action::*;
    use Scene::*;
    Some(match id {
        "clean" => ("本地清理追踪参数，核对后复制", Tool(CLEAN)),
        "unit" => ("长和宽从英寸换算为厘米", Tool(UNIT)),
        "price" => ("计算美元折后价，不含运费或税费", Tool(PRICE)),
        "shopify" => ("打开 admin.shopify.com", Web("https://admin.shopify.com/")),
        "amazon" => (
            "打开 sellercentral.amazon.com",
            Web("https://sellercentral.amazon.com/"),
        ),
        "calc" => ("打开系统计算器", Program("calc.exe", None)),
        "notepad" => ("打开记事本", Program("notepad.exe", None)),
        "folder" => ("打开文件管理器", Program("explorer.exe", None)),
        "recent" => (
            "查看最近使用的项目",
            Program("explorer.exe", Some("shell:recent")),
        ),
        "screen" => (
            "Win + Shift + S",
            Shortcut(General, &[VK_LWIN, VK_SHIFT, VK_S]),
        ),
        "history" => ("Win + V", Shortcut(General, &[VK_LWIN, VK_V])),
        "desktop" => ("Win + D", Shortcut(General, &[VK_LWIN, VK_D])),
        "settings" => ("Win + I", Shortcut(General, &[VK_LWIN, VK_I])),
        "task" => (
            "Ctrl + Shift + Esc",
            Shortcut(General, &[VK_CONTROL, VK_SHIFT, VK_ESCAPE]),
        ),
        "restore" => (
            "Ctrl + Shift + T",
            Shortcut(Chrome, &[VK_CONTROL, VK_SHIFT, VK_T]),
        ),
        "find" => ("Ctrl + F", Shortcut(Chrome, &[VK_CONTROL, VK_F])),
        "tabs" => (
            "Ctrl + Shift + A",
            Shortcut(Chrome, &[VK_CONTROL, VK_SHIFT, VK_A]),
        ),
        "refresh" => ("Ctrl + R", Shortcut(Chrome, &[VK_CONTROL, VK_R])),
        "downloads" => ("Ctrl + J", Shortcut(Chrome, &[VK_CONTROL, VK_J])),
        "save" => ("Ctrl + D", Shortcut(Chrome, &[VK_CONTROL, VK_D])),
        "special" => (
            "Ctrl + Alt + V",
            Shortcut(Excel, &[VK_CONTROL, VK_MENU, VK_V]),
        ),
        "filter" => (
            "Ctrl + Shift + L",
            Shortcut(Excel, &[VK_CONTROL, VK_SHIFT, VK_L]),
        ),
        "sum" => ("Alt + =", Shortcut(Excel, &[VK_MENU, VK_OEM_PLUS])),
        "format" => ("Ctrl + 1", Shortcut(Excel, &[VK_CONTROL, VK_1])),
        "chart" => ("Alt + F1", Shortcut(Excel, &[VK_MENU, VK_F1])),
        "excel_find" => ("Ctrl + F", Shortcut(Excel, &[VK_CONTROL, VK_F])),
        "excel_new" => ("Ctrl + N", Shortcut(Excel, &[VK_CONTROL, VK_N])),
        "excel_print" => ("Ctrl + P", Shortcut(Excel, &[VK_CONTROL, VK_P])),
        "path" => (
            "Ctrl + Shift + C · Windows 11",
            Shortcut(Files, &[VK_CONTROL, VK_SHIFT, VK_C]),
        ),
        "rename" => ("F2", Shortcut(Files, &[VK_F2])),
        "up" => ("Alt + ↑", Shortcut(Files, &[VK_MENU, VK_UP])),
        "new" => (
            "Ctrl + Shift + N",
            Shortcut(Files, &[VK_CONTROL, VK_SHIFT, VK_N]),
        ),
        "preview" => ("Alt + P", Shortcut(Files, &[VK_MENU, VK_P])),
        "files_new" => ("Ctrl + N", Shortcut(Files, &[VK_CONTROL, VK_N])),
        "properties" => ("Alt + Enter", Shortcut(Files, &[VK_MENU, VK_RETURN])),

        _ => return None,
    })
}

pub fn description(id: &str) -> &'static str {
    action(id).map_or("未知操作", |(desc, _)| desc)
}

pub fn run(owner: HWND, target: Option<Target>, id: &str) -> Result<(), String> {
    match action(id).ok_or("未识别的内置动作。")?.1 {
        Action::Tool(resource) => {
            let result = unsafe {
                DialogBoxParamW(
                    GetModuleHandleW(null()),
                    resource as _,
                    owner,
                    Some(dialog),
                    resource,
                )
            };
            if result == -1 {
                return Err("无法打开工具窗口。".into());
            }
        }
        Action::Web(url) => {
            let opened = unsafe {
                ShellExecuteW(
                    owner,
                    wide("open").as_ptr(),
                    wide(url).as_ptr(),
                    null(),
                    null(),
                    SW_SHOWNORMAL,
                )
            };
            if opened as isize <= 32 {
                return Err("无法用默认浏览器打开网站。".into());
            }
        }
        Action::Program(exe, arg) => {
            // Resolve system programs without consulting PATH or the current directory.
            let mut buf = [0u16; 32768];
            let read = if exe == "explorer.exe" {
                GetWindowsDirectoryW
            } else {
                GetSystemDirectoryW
            };
            let size = unsafe { read(buf.as_mut_ptr(), buf.len() as u32) } as usize;
            if size == 0 || size >= buf.len() {
                return Err("无法获取 Windows 系统路径。".into());
            }
            let folder = PathBuf::from(OsString::from_wide(&buf[..size]));
            Command::new(folder.join(exe))
                .current_dir(folder)
                .args(arg)
                .spawn()
                .map_err(|e| format!("无法启动 {exe}。{e}"))?;
        }
        Action::Shortcut(scene, keys) => {
            let original = target.ok_or("未能识别原窗口，请在目标应用中重新呼出面板。")?;
            shortcut(owner, original, scene, keys)?;
        }
    }
    Ok(())
}

fn chord(keys: &[u16]) -> Vec<INPUT> {
    keys.iter()
        .chain(keys.iter().rev())
        .enumerate()
        .map(|(i, &key)| {
            let mut flags = if i >= keys.len() { KEYEVENTF_KEYUP } else { 0 };
            if matches!(key, VK_LWIN | VK_UP) {
                flags |= KEYEVENTF_EXTENDEDKEY;
            }
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: key,
                        wScan: 0,
                        dwFlags: flags,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            }
        })
        .collect()
}

fn shortcut(owner: HWND, original: Target, scene: Scene, keys: &[u16]) -> Result<(), String> {
    let hwnd = original.hwnd;
    let events = chord(keys);
    let changed = "原窗口或焦点已改变，未发送快捷键。请在目标应用中重新呼出。";
    if scene != Scene::General && original.scene != scene {
        return Err("该快捷键与当前应用不匹配，请切换到对应窗口后重试。".into());
    }
    unsafe {
        if original.path().is_none()
            || IsWindowVisible(hwnd) == 0
            || IsWindowEnabled(hwnd) == 0
            || IsIconic(hwnd) != 0
            || IsHungAppWindow(hwnd) != 0
        {
            return Err(changed.into());
        }
        // Return foreground from our own panel only. Never steal focus from a third window.
        let active = GetForegroundWindow();
        if active != hwnd {
            if active.is_null() || active != owner || SetForegroundWindow(hwnd) == 0 {
                return Err(changed.into());
            }
            // Activation on a different UI thread may be asynchronous.
            for _ in 0..12 {
                if GetForegroundWindow() == hwnd
                    && gui(original.tid).is_some_and(|g| g.hwndFocus == original.focus)
                {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        let info = gui(original.tid).ok_or(changed)?;
        if !original.permits(scene, capture(hwnd))
            || info.hwndActive != hwnd
            || info.hwndFocus != original.focus
            || GetAncestor(info.hwndFocus, GA_ROOT) != hwnd
            || !info.hwndCapture.is_null()
            || info.flags
                & (GUI_INMENUMODE | GUI_INMOVESIZE | GUI_POPUPMENUMODE | GUI_SYSTEMMENUMODE)
                != 0
        {
            return Err(changed.into());
        }
        let held = [
            VK_CONTROL, VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN, VK_LBUTTON, VK_RBUTTON, VK_MBUTTON,
        ];
        if held
            .iter()
            .chain(keys)
            .any(|&key| GetAsyncKeyState(key.into()) < 0)
        {
            return Err("请松开按键或鼠标后再试。".into());
        }
        if GetForegroundWindow() != hwnd || IsWindowEnabled(hwnd) == 0 || IsIconic(hwnd) != 0 {
            return Err(changed.into());
        }
        let size = size_of::<INPUT>() as i32;
        let sent = SendInput(events.len() as u32, events.as_ptr(), size) as usize;
        if sent != events.len() {
            // Release only the injected keys that still lack their paired key-up.
            if sent > 0 {
                let pending = sent.min(events.len() - sent);
                SendInput(
                    pending as u32,
                    events[events.len() - pending..].as_ptr(),
                    size,
                );
            }
            return Err("Windows 未能完整发送快捷键，请检查应用权限和窗口状态。".into());
        }
    }
    Ok(())
}

// Fixed point arithmetic avoids binary rounding errors at the half-cent boundary.
const SCALE: u128 = 1_000_000_000_000;
fn number(raw: &str, max: u128) -> Option<u128> {
    let text = raw.trim();
    let (whole, frac) = text.split_once('.').unwrap_or((text, ""));
    if (whole.is_empty() && frac.is_empty())
        || !whole
            .bytes()
            .chain(frac.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let whole = if whole.is_empty() {
        0
    } else {
        whole.parse::<u128>().ok()?
    };
    let frac = frac.trim_end_matches('0');
    if whole > max || frac.len() > 12 {
        return None;
    }
    let fraction = if frac.is_empty() {
        0
    } else {
        frac.parse::<u128>().ok()? * 10u128.pow(12 - frac.len() as u32)
    };
    let value = whole * SCALE + fraction;
    (value <= max * SCALE).then_some(value)
}

fn hundredths(value: u128, denominator: u128) -> String {
    let rounded = (value + denominator / 2) / denominator;
    format!("{}.{:02}", rounded / 100, rounded % 100)
}

fn valid_authority(input: &str) -> bool {
    let port_ok = |s: &str| s.bytes().all(|b| b.is_ascii_digit()) && s.parse::<u16>().is_ok();
    if let Some(ip) = input.strip_prefix('[') {
        return ip.split_once(']').is_some_and(|(addr, rest)| {
            addr.parse::<std::net::Ipv6Addr>().is_ok()
                && (rest.is_empty() || rest.strip_prefix(':').is_some_and(port_ok))
        });
    }
    let host = if let Some((name, port)) = input.split_once(':') {
        if !port_ok(port) {
            return false;
        }
        name
    } else {
        input
    };
    host.trim_end_matches('.').split('.').all(|part| {
        !part.is_empty()
            && !part.starts_with('-')
            && !part.ends_with('-')
            && part
                .chars()
                .all(|ch| ch.is_alphanumeric() || matches!(ch, '-' | '_'))
    })
}

type Preview = Result<(String, String), &'static str>;

fn clean(raw: &str) -> Preview {
    const BAD: &str = "请粘贴完整的 HTTP 或 HTTPS 公开链接。仅在本机处理。";
    const SENSITIVE: &str = "可能含签名、支付或授权信息，请保留原链接。";
    let url = raw.trim();
    let (scheme, rest) = url.split_once("://").ok_or(BAD)?;
    if !(scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http"))
        || url
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
        || !valid_authority(rest.split(['/', '?', '#']).next().unwrap_or_default())
    {
        return Err(BAD);
    }
    // Split the raw query only. Parsing and serializing names or values can change
    // escapes, parameter order, repeated keys, empty values or literal plus signs.
    let (base, fragment) = url.split_at(url.find('#').unwrap_or(url.len()));
    let (head, query) = base.split_once('?').unwrap_or((base, ""));
    if head.to_ascii_lowercase().split(['/', '.']).any(|s| {
        matches!(
            s,
            "pay" | "payment" | "payments" | "checkout" | "checkouts" | "paypal" | "stripe"
        )
    }) {
        return Err(SENSITIVE);
    }
    let mut removed = 0;
    let mut kept = Vec::new();
    for pair in query.split('&') {
        let key = pair
            .split('=')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        if matches!(
            key.as_str(),
            "signature"
                | "sig"
                | "sign"
                | "token"
                | "access_token"
                | "auth"
                | "hmac"
                | "key-pair-id"
                | "policy"
                | "authorization"
        ) || key.starts_with("x-amz-")
            || key.starts_with("x-goog-")
        {
            return Err(SENSITIVE);
        }
        if matches!(key.as_str(), "fbclid" | "gclid" | "msclkid")
            || (key.starts_with("utm_") && key.len() > 4)
        {
            removed += 1;
        } else {
            kept.push(pair)
        }
    }
    let output = if removed == 0 {
        url.to_owned()
    } else if kept.is_empty() {
        format!("{head}{fragment}")
    } else {
        format!("{head}?{}{fragment}", kept.join("&"))
    };
    Ok((
        output,
        format!("已移除 {removed} 个追踪参数。仅在本机处理，请勿粘贴签名或支付链接。"),
    ))
}

fn preview(tool: isize, a: &str, b: &str) -> Preview {
    match tool {
        CLEAN => clean(a),
        UNIT => {
            let message = "请输入 0 至 100000 之间的英寸数，最多 12 位小数。";
            let length = number(a, 100000).ok_or(message)?;
            let width = number(b, 100000).ok_or(message)?;
            Ok((
                format!(
                    "{} × {} cm",
                    hundredths(length * 254, SCALE),
                    hundredths(width * 254, SCALE)
                ),
                "1 英寸等于 2.54 厘米，结果保留两位小数。".into(),
            ))
        }
        PRICE => {
            let price =
                number(a, 100000000).ok_or("请输入 0 至 100000000 美元的原价，最多 12 位小数。")?;
            let off = number(b, 100).ok_or("请输入 0 至 100 的减免百分比，最多 12 位小数。")?;
            Ok((
                format!(
                    "${}",
                    hundredths(price * (100 * SCALE - off), SCALE * SCALE)
                ),
                "减免 15% 即打八五折。计算结果未计入税费与运费。".into(),
            ))
        }
        _ => Err("未知工具。"),
    }
}

const FIRST: i32 = 310;
const SECOND: i32 = 311;
const OUTPUT: i32 = 312;
const NOTE: i32 = 303;
// No default IDOK button. Enter while editing must not overwrite the clipboard.
const COPY_RESULT: i32 = 320;
const MAX_TEXT: usize = 32_768;

unsafe fn set(hwnd: HWND, id: i32, text: &str) {
    SetDlgItemTextW(hwnd, id, wide(text).as_ptr());
}

unsafe fn field(hwnd: HWND, id: i32) -> Result<String, &'static str> {
    let len = GetWindowTextLengthW(GetDlgItem(hwnd, id));
    if len as usize > MAX_TEXT {
        return Err("输入太长，请缩短后重试。");
    }
    let mut buf = vec![0u16; len as usize + 1];
    let copied = GetDlgItemTextW(hwnd, id, buf.as_mut_ptr(), len + 1);
    String::from_utf16(&buf[..copied as usize]).map_err(|_| "请检查输入的文字。")
}

unsafe fn copy_text(hwnd: HWND, text: &str) -> bool {
    const CF_UNICODETEXT: u32 = 13;
    let data = wide(text);
    let memory = GlobalAlloc(GMEM_MOVEABLE, data.len() * size_of::<u16>());
    if memory.is_null() {
        return false;
    }
    let dest = GlobalLock(memory) as *mut u16;
    if dest.is_null() {
        GlobalFree(memory);
        return false;
    }
    std::ptr::copy_nonoverlapping(data.as_ptr(), dest, data.len());
    GlobalUnlock(memory);
    // Allocate and populate the complete buffer before opening the clipboard.
    // SetClipboardData transfers ownership to Windows only on success.
    if OpenClipboard(hwnd) != 0 {
        let ok = EmptyClipboard() != 0 && !SetClipboardData(CF_UNICODETEXT, memory).is_null();
        CloseClipboard();
        if ok {
            return true;
        }
    }
    GlobalFree(memory);
    false
}

unsafe fn update(hwnd: HWND, tool: isize, copy: bool) {
    let result = field(hwnd, FIRST).and_then(|a| {
        let b = if tool == CLEAN {
            String::new()
        } else {
            field(hwnd, SECOND)?
        };
        preview(tool, &a, &b)
    });
    EnableWindow(GetDlgItem(hwnd, COPY_RESULT), i32::from(result.is_ok()));
    match result {
        Ok((value, note)) => {
            set(hwnd, OUTPUT, &value);
            let status = if !copy {
                note.as_str()
            } else if copy_text(hwnd, &value) {
                "已复制结果。"
            } else {
                "无法写入剪贴板，请稍后重试。"
            };
            set(hwnd, NOTE, status);
        }
        Err(note) => {
            set(hwnd, OUTPUT, "");
            set(hwnd, NOTE, note);
        }
    }
}

unsafe extern "system" fn dialog(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> isize {
    let id = (wp & 0xffff) as i32;
    match msg {
        WM_INITDIALOG => {
            let (title, left, right, label, a, b) = match lp {
                CLEAN => (
                    "清理链接",
                    "公开商品链接",
                    "",
                    "清理结果",
                    "https://shop.example/products/desk?variant=42&utm_source=mail&fbclid=demo",
                    "",
                ),
                UNIT => (
                    "单位换算",
                    "长（英寸）",
                    "宽（英寸）",
                    "换算结果（厘米）",
                    "48",
                    "24",
                ),
                PRICE => (
                    "价格计算",
                    "原价（美元）",
                    "减免（%）",
                    "折后价",
                    "399",
                    "15",
                ),
                _ => return 0,
            };
            SetWindowTextW(hwnd, wide(title).as_ptr());
            for (item, text) in [
                (300, left),
                (302, label),
                (COPY_RESULT, "复制结果"),
                (IDCANCEL, "关闭"),
            ] {
                set(hwnd, item, text);
            }
            // One extra code unit ensures an oversized paste fails validation.
            SendDlgItemMessageW(hwnd, FIRST, EM_SETLIMITTEXT, MAX_TEXT + 1, 0);
            set(hwnd, FIRST, a);
            if lp != CLEAN {
                set(hwnd, 301, right);
                SendDlgItemMessageW(hwnd, SECOND, EM_SETLIMITTEXT, MAX_TEXT + 1, 0);
                set(hwnd, SECOND, b);
            }
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, lp);
            update(hwnd, lp, false);
            SendDlgItemMessageW(hwnd, FIRST, EM_SETSEL, 0, -1);
        }
        WM_COMMAND
            if (id == COPY_RESULT
                && wp >> 16 == BN_CLICKED as usize
                && lp != 0
                && lp as HWND == GetDlgItem(hwnd, COPY_RESULT))
                || (matches!(id, FIRST | SECOND) && wp >> 16 == EN_CHANGE as usize) =>
        {
            let tool = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
            if tool != 0 {
                update(hwnd, tool, id == COPY_RESULT)
            }
        }
        WM_CLOSE | WM_COMMAND if msg == WM_CLOSE || id == IDCANCEL => {
            EndDialog(hwnd, 1);
        }
        _ => return 0,
    }
    1
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;
    #[test]
    fn default_catalog_has_no_placeholders_or_user_supplied_commands() {
        for &(id, _) in crate::config::BUILTINS {
            assert!(action(id).is_some(), "{id}");
            assert!(!description(id).is_empty());
            if let Some((_, Action::Shortcut(_, keys))) = action(id) {
                let events = chord(keys);
                assert!(!keys.is_empty());
                assert_eq!(events.len(), keys.len() * 2);
                for (i, &key) in keys.iter().enumerate() {
                    unsafe {
                        let down = events[i].Anonymous.ki;
                        let up = events[events.len() - i - 1].Anonymous.ki;
                        assert_eq!(down.wVk, key);
                        assert_eq!(up.wVk, key);
                        assert_eq!(down.dwFlags & KEYEVENTF_KEYUP, 0);
                        assert_eq!(up.dwFlags, down.dwFlags | KEYEVENTF_KEYUP);
                    }
                }
            }
        }
        assert!(run(null_mut(), None, "https://example.com").is_err());
        assert!(run(null_mut(), None, "chart").is_err());
    }
    #[test]
    fn scenes_require_a_real_app_window_not_a_desktop_or_dialog() {
        assert_eq!(scene_for("EXCEL.EXE", "XLMAIN"), Scene::Excel);
        assert_eq!(scene_for("excel.exe", "#32770"), Scene::General);
        assert_eq!(scene_for("explorer.exe", "CabinetWClass"), Scene::Files);
        assert_eq!(scene_for("explorer.exe", "Shell_TrayWnd"), Scene::General);
        assert_eq!(scene_for("chrome.exe", "Chrome_WidgetWin_1"), Scene::Chrome);
        assert_eq!(scene_for("msedge.exe", "Chrome_WidgetWin_1"), Scene::Chrome);
        assert_eq!(scene_for("other.exe", "Chrome_WidgetWin_1"), Scene::General);
        assert!(capture(null_mut()).is_none());
    }
    #[test]
    fn locked_scenes_and_recycled_windows_cannot_redirect_shortcuts() {
        let original = Target {
            hwnd: 31usize as HWND,
            scene: Scene::Excel,
            pid: 42,
            tid: 72,
            started: 123,
            focus: 32usize as HWND,
        };
        assert!(original.permits(Scene::Excel, Some(original)));
        assert!(original.permits(Scene::General, Some(original)));
        assert!(!original.permits(Scene::Chrome, Some(original)));
        assert!(!original.permits(Scene::Excel, None));
        for changed in [
            Target {
                focus: 33usize as HWND,
                ..original
            },
            Target {
                hwnd: 34usize as HWND,
                ..original
            },
            Target {
                pid: 43,
                ..original
            },
            Target {
                tid: 73,
                ..original
            },
            Target {
                started: 124,
                ..original
            },
        ] {
            assert!(!original.permits(Scene::Excel, Some(changed)))
        }
    }
    #[test]
    fn raw_url_cleanup_preserves_product_fields_and_fragments() {
        let raw="https://商店.example:443/茶?variant=8&color=A+B&UTM_SOURCE=m&variant=9&empty=&ref&id=a%26b%3Dc&FBCLID=a&gclid=x&msclkid=y#spec?gclid=keep";
        let (result, note) = clean(raw).unwrap();
        assert_eq!(result,"https://商店.example:443/茶?variant=8&color=A+B&variant=9&empty=&ref&id=a%26b%3Dc#spec?gclid=keep");
        assert!(note.contains('4'));
        assert_eq!(clean(&result).unwrap().0, result);
        assert_eq!(
            clean("http://[::1]:80/?utm_x=z#top").unwrap().0,
            "http://[::1]:80/#top"
        );
        assert_eq!(
            clean("https://x.test?#test").unwrap().0,
            "https://x.test?#test"
        );
    }
    #[test]
    fn malformed_or_sensitive_links_have_no_copyable_preview() {
        for s in [
            "not a URL",
            "file:///p",
            "https://",
            "https://?x",
            "https:///p",
            "https://a b",
            "https://a:99999/x",
            "https://u:p@x",
            "https://x/checkout?q=1",
            "https://x/?X-Amz-Signature=x&utm_source=m",
            "https://x/?sig=s",
        ] {
            assert!(clean(s).is_err(), "{s}");
        }
    }
    #[test]
    fn calculators_round_decimal_halves_and_reject_out_of_range_values() {
        assert_eq!(preview(UNIT, "48", "24").unwrap().0, "121.92 × 60.96 cm");
        assert_eq!(preview(UNIT, ".25", "0").unwrap().0, "0.64 × 0.00 cm");
        assert_eq!(preview(PRICE, "399", "15").unwrap().0, "$339.15");
        assert_eq!(preview(PRICE, "2.01", "50").unwrap().0, "$1.01");
        assert_eq!(preview(PRICE, "100000000", "100").unwrap().0, "$0.00");
        for bad in [
            "-1",
            "",
            "NaN",
            "Inf",
            "1e9",
            "1.1.9",
            ".",
            "0.0000000000001",
            "100000001",
        ] {
            assert!(preview(PRICE, bad, "0").is_err(), "{bad}");
        }
        assert!(preview(PRICE, "5", "100.1").is_err());
        assert!(preview(UNIT, "0", "100001").is_err());
    }
    #[test]
    fn hidden_dialog_resources_recalculate_and_gate_copy_without_writing_clipboard() {
        unsafe {
            for (resource, expected) in [
                (CLEAN, "https://shop.example/products/desk?variant=42"),
                (UNIT, "121.92 × 60.96 cm"),
                (PRICE, "$339.15"),
            ] {
                let hwnd = CreateDialogParamW(
                    GetModuleHandleW(null()),
                    resource as _,
                    null_mut(),
                    Some(dialog),
                    resource,
                );
                assert!(!hwnd.is_null(), "tool {resource}");
                assert_eq!(IsWindowVisible(hwnd), 0);
                assert_eq!(field(hwnd, OUTPUT).unwrap(), expected);
                assert!(GetDlgItem(hwnd, IDOK).is_null());
                assert_ne!(IsWindowEnabled(GetDlgItem(hwnd, COPY_RESULT)), 0);
                // Exercise an actual edit. WM_SETTEXT may omit the EN_CHANGE
                // notification on multiline controls.
                SendDlgItemMessageW(hwnd, FIRST, EM_SETSEL, 0, -1);
                SendDlgItemMessageW(
                    hwnd,
                    FIRST,
                    windows_sys::Win32::UI::Controls::EM_REPLACESEL,
                    0,
                    wide("").as_ptr() as isize,
                );
                assert_eq!(IsWindowEnabled(GetDlgItem(hwnd, COPY_RESULT)), 0);
                assert!(field(hwnd, OUTPUT).unwrap().is_empty());
                DestroyWindow(hwnd);
            }
        }
    }
}
