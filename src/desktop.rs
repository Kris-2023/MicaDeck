use crate::{
    config::{validate_path, Entry},
    layout::{place, Box2, Placement},
    wide, TITLE,
};
use std::ffi::OsString;
use std::mem::{size_of, zeroed};
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::ptr::null;
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Controls::{Dialogs::*, EM_SETLIMITTEXT, EM_SETSEL},
        HiDpi::*,
        Shell::*,
        WindowsAndMessaging::*,
    },
};

pub const TRAY_EVENT: u32 = WM_APP + 1;

pub unsafe fn cursor() -> POINT {
    let mut pt = zeroed();
    GetCursorPos(&mut pt);
    pt
}

pub unsafe fn placement(at: POINT) -> Placement {
    let monitor = MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST);
    let mut info: MONITORINFO = zeroed();
    info.cbSize = size_of::<MONITORINFO>() as _;
    let mut dpi = 96;
    let mut y = 96;
    GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut y);
    let work = if GetMonitorInfoW(monitor, &mut info) != 0 {
        let rc = info.rcWork;
        Box2(rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top)
    } else {
        Box2(
            0,
            0,
            GetSystemMetrics(SM_CXSCREEN),
            GetSystemMetrics(SM_CYSCREEN),
        )
    };
    place(work, (at.x, at.y), dpi)
}

pub unsafe fn tray(hwnd: HWND, hicon: HICON, message: u32, enabled: bool) -> bool {
    let mut data: NOTIFYICONDATAW = zeroed();
    data.cbSize = size_of::<NOTIFYICONDATAW>() as _;
    data.hWnd = hwnd;
    data.uID = 1;
    data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    data.uCallbackMessage = TRAY_EVENT;
    data.hIcon = hicon;
    let tip = wide(if enabled {
        "Kris Quick Panel · 长按右键打开"
    } else {
        "Kris Quick Panel · 长按已暂停"
    });
    data.szTip[..tip.len()].copy_from_slice(&tip);
    Shell_NotifyIconW(message, &data) != 0
}

pub unsafe fn popup(hwnd: HWND, pt: POINT, entries: &[(usize, &str)]) -> i32 {
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return 0;
    }
    for (id, text) in entries {
        if *id == 0 {
            AppendMenuW(menu, MF_SEPARATOR, 0, null());
        } else {
            AppendMenuW(menu, MF_STRING, *id, wide(text).as_ptr());
        }
    }
    SetForegroundWindow(hwnd);
    let clicked = TrackPopupMenu(
        menu,
        TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY,
        pt.x,
        pt.y,
        0,
        hwnd,
        null(),
    );
    DestroyMenu(menu);
    PostMessageW(hwnd, WM_NULL, 0, 0);
    clicked
}

pub unsafe fn error(hwnd: HWND, text: &str) {
    MessageBoxW(
        hwnd,
        wide(text).as_ptr(),
        wide(TITLE).as_ptr(),
        MB_OK | MB_ICONWARNING | MB_TOPMOST,
    );
}

pub unsafe fn pick(hwnd: HWND) -> Result<Option<Entry>, String> {
    let mut picker: OPENFILENAMEW = zeroed();
    let mut buf = vec![0u16; 32768];
    let filter = wide("应用程序 (*.exe)\0*.exe\0");
    let title = wide("添加本机应用");
    picker.lStructSize = size_of::<OPENFILENAMEW>() as _;
    picker.hwndOwner = hwnd;
    picker.lpstrTitle = title.as_ptr();
    picker.lpstrFilter = filter.as_ptr();
    picker.lpstrFile = buf.as_mut_ptr();
    picker.nMaxFile = buf.len() as _;
    picker.Flags = OFN_EXPLORER
        | OFN_FILEMUSTEXIST
        | OFN_PATHMUSTEXIST
        | OFN_NOCHANGEDIR
        | OFN_HIDEREADONLY
        | OFN_DONTADDTORECENT;
    if GetOpenFileNameW(&mut picker) == 0 {
        return match CommDlgExtendedError() {
            0 => Ok(None),
            code => Err(format!("无法打开文件选择器 (0x{code:X})")),
        };
    }
    let len = buf.iter().position(|u| *u == 0).unwrap_or(buf.len());
    let path = PathBuf::from(OsString::from_wide(&buf[..len]));
    if !validate_path(&path) {
        return Err("请选择本机磁盘上的 .exe 程序，暂不支持网络路径和链接目录。".into());
    }
    let name = path
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .trim()
        .to_owned();
    Ok(Some(Entry { name, path }))
}

pub unsafe fn rename(hwnd: HWND, old: &str) -> Result<Option<String>, String> {
    let mut name = old.to_owned();
    // The modal loop ends before the stack-allocated String is released.
    let result = DialogBoxParamW(
        GetModuleHandleW(null()),
        101usize as _,
        hwnd,
        Some(name_proc),
        (&mut name as *mut String) as isize,
    );
    match result {
        1 => Ok(Some(name)),
        -1 => Err("无法打开名称编辑器".into()),
        _ => Ok(None),
    }
}

unsafe extern "system" fn name_proc(hwnd: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> isize {
    match message {
        WM_INITDIALOG => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, lp);
            SetWindowTextW(hwnd, wide("应用名称").as_ptr());
            SetDlgItemTextW(hwnd, 1, wide("保存").as_ptr());
            SetDlgItemTextW(hwnd, 2, wide("取消").as_ptr());
            let name = &*(lp as *const String);
            SetDlgItemTextW(hwnd, 201, wide(name).as_ptr());
            SendDlgItemMessageW(hwnd, 201, EM_SETLIMITTEXT, 64, 0);
            SendDlgItemMessageW(hwnd, 201, EM_SETSEL, 0, -1);
            let mut parent = zeroed();
            let mut dlg = zeroed();
            GetWindowRect(GetParent(hwnd), &mut parent);
            GetWindowRect(hwnd, &mut dlg);
            let x = (parent.left + parent.right - dlg.right + dlg.left) / 2;
            let y = (parent.top + parent.bottom - dlg.bottom + dlg.top) / 2;
            SetWindowPos(hwnd, HWND_TOP, x, y, 0, 0, SWP_NOSIZE);
            1
        }
        WM_COMMAND if wp & 0xffff == 1 => {
            let mut input = [0; 65];
            let len = GetDlgItemTextW(hwnd, 201, input.as_mut_ptr(), 65);
            let name = String::from_utf16_lossy(&input[..len as usize])
                .trim()
                .to_owned();
            if name.is_empty() {
                error(hwnd, "请输入应用名称。");
                return 1;
            }
            let dest = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut String;
            if !dest.is_null() {
                *dest = name;
            }
            EndDialog(hwnd, 1);
            1
        }
        WM_CLOSE | WM_COMMAND if message == WM_CLOSE || wp & 0xffff == 2 => {
            EndDialog(hwnd, 0);
            1
        }
        _ => 0,
    }
}

pub fn launch(entry: &Entry) -> Result<(), String> {
    if !validate_path(&entry.path) {
        return Err(format!(
            "找不到本机程序「{}」。请右键点击图标并选择“替换应用”。",
            entry.name
        ));
    }
    // No shell, command line parsing, elevation or custom arguments.
    let mut cmd = std::process::Command::new(&entry.path);
    if let Some(folder) = entry.path.parent() {
        cmd.current_dir(folder);
    }
    cmd.spawn()
        .map_err(|e| format!("无法启动「{}」\n{e}", entry.name))?;
    Ok(())
}
