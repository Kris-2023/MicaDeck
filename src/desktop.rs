use crate::{
    config::{validate_path, Kind},
    wide, TITLE,
};
use std::ffi::OsString;
use std::mem::{size_of, zeroed};
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::ptr::{null, null_mut};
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

// Tooltips are owned by the popup. Keep the UTF-16 strings alive until their
// corresponding native tools are removed or their owner is destroyed.
pub struct Hints {
    owner: HWND,
    hwnd: HWND,
    data: Vec<(RECT, Vec<u16>)>,
}
impl Hints {
    pub unsafe fn new(owner: HWND) -> Self {
        use windows_sys::Win32::UI::Controls::*;
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            TOOLTIPS_CLASSW,
            null(),
            WS_POPUP | TTS_ALWAYSTIP | TTS_NOPREFIX,
            0,
            0,
            0,
            0,
            owner,
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        );
        Self {
            owner,
            hwnd,
            data: Vec::new(),
        }
    }
    pub fn refresh(&mut self, mut next: Vec<(RECT, Vec<u16>)>) {
        use windows_sys::Win32::UI::Controls::*;
        if self.hwnd.is_null() {
            return;
        }
        unsafe {
            let mut info = TTTOOLINFOW {
                cbSize: size_of::<TTTOOLINFOW>() as u32,
                hwnd: self.owner,
                uFlags: TTF_SUBCLASS | TTF_TRANSPARENT,
                ..zeroed()
            };
            for index in 0..self.data.len() {
                info.uId = index + 1;
                SendMessageW(
                    self.hwnd,
                    TTM_DELTOOLW,
                    0,
                    (&info as *const TTTOOLINFOW) as isize,
                );
            }
            for (i, (rect, label)) in next.iter_mut().enumerate() {
                info.rect = *rect;
                info.lpszText = label.as_mut_ptr();
                info.uId = i + 1;
                SendMessageW(
                    self.hwnd,
                    TTM_ADDTOOLW,
                    0,
                    (&info as *const TTTOOLINFOW) as isize,
                );
            }
        }
        self.data = next;
    }
}

pub unsafe fn cursor() -> POINT {
    let mut pt = zeroed();
    GetCursorPos(&mut pt);
    pt
}

pub unsafe fn placement(at: POINT) -> (RECT, u32) {
    let monitor = MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST);
    let mut info: MONITORINFO = zeroed();
    info.cbSize = size_of::<MONITORINFO>() as _;
    let mut dpi = 96;
    let mut y = 96;
    GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut y);
    let work = if GetMonitorInfoW(monitor, &mut info) != 0 {
        info.rcWork
    } else {
        RECT {
            left: 0,
            top: 0,
            right: GetSystemMetrics(SM_CXSCREEN),
            bottom: GetSystemMetrics(SM_CYSCREEN),
        }
    };
    (work, dpi)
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
        "MicaDeck · 长按右键打开"
    } else {
        "MicaDeck · 长按已暂停"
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

pub unsafe fn pick(hwnd: HWND) -> Result<Option<(String, Kind)>, String> {
    let mut picker: OPENFILENAMEW = zeroed();
    let mut buf = vec![0u16; 32768];
    let filter = wide("应用或快捷方式 (*.exe, *.lnk)\0*.exe;*.lnk\0");
    let title = wide("添加本机应用");
    picker.lStructSize = size_of::<OPENFILENAMEW>() as _;
    picker.hwndOwner = hwnd;
    picker.lpstrTitle = title.as_ptr();
    picker.lpstrFilter = filter.as_ptr();
    picker.lpstrFile = buf.as_mut_ptr();
    picker.nMaxFile = buf.len() as _;
    picker.Flags = OFN_EXPLORER
        | OFN_NODEREFERENCELINKS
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
        return Err(
            "请选择本机磁盘上的 .exe 程序或指向本机程序的快捷方式，暂不支持网络路径和链接目录。"
                .into(),
        );
    }
    let name = path
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .trim()
        .to_owned();
    Ok(Some((name, Kind::App(path))))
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

pub fn launch(path: &std::path::Path) -> Result<(), String> {
    if !validate_path(path) {
        return Err("找不到有效的本机应用，请右键图标重新选择。".into());
    }
    if path
        .extension()
        .is_some_and(|v| v.eq_ignore_ascii_case("lnk"))
    {
        use std::os::windows::ffi::OsStrExt;
        let file: Vec<_> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        if unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                wide("open").as_ptr(),
                file.as_ptr(),
                null(),
                null(),
                SW_SHOWNORMAL,
            ) as isize
        } <= 32
        {
            return Err("无法打开此快捷方式。".into());
        }
        return Ok(());
    }
    let mut cmd = std::process::Command::new(path);
    if let Some(folder) = path.parent() {
        cmd.current_dir(folder);
    }
    cmd.spawn().map_err(|e| format!("无法启动应用\n{e}"))?;
    Ok(())
}

pub unsafe fn dropped(handle: HDROP) -> Result<(POINT, PathBuf), String> {
    let mut pt = POINT { x: 0, y: 0 };
    let mut file = vec![0u16; 32768];
    let one = DragQueryFileW(handle, u32::MAX, std::ptr::null_mut(), 0) == 1;
    let inside = DragQueryPoint(handle, &mut pt) != 0;
    let count = DragQueryFileW(handle, 0, file.as_mut_ptr(), file.len() as u32);
    DragFinish(handle);
    let path = PathBuf::from(OsString::from_wide(&file[..count.min(32767) as usize]));
    if !one || !inside || !validate_path(&path) {
        return Err("请一次拖入一个本机应用 (.exe) 或指向本机应用的快捷方式 (.lnk)。".into());
    }
    Ok((pt, path))
}

pub unsafe fn rounded(hwnd: HWND, w: i32, h: i32, diameter: i32) {
    let region = CreateRoundRectRgn(0, 0, w + 1, h + 1, diameter, diameter);
    if !region.is_null() && SetWindowRgn(hwnd, region, 1) == 0 {
        DeleteObject(region);
    }
}
