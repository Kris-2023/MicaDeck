//! Search the user's panel, the fixed action catalog and local Start menu entries.
//! Build the index on first use, discard it on close; no search history.
use crate::{
    actions,
    config::{self, Config, Kind, BUILTINS},
    desktop, wide,
};
use std::ptr::null;
use windows_sys::Win32::{
    Foundation::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Controls::EM_SETCUEBANNER,
        Input::KeyboardAndMouse::*,
        Shell::{DefSubclassProc, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};

struct Item {
    name: String,
    kind: Kind,
    source: &'static str,
    keywords: String,
}
struct Search {
    items: Vec<Item>,
    results: Vec<usize>,
    choice: Option<usize>,
    edit: bool,
}
impl Search {
    fn build(c: &Config, edit: bool) -> Self {
        let mut items = Vec::<Item>::new();
        let mut add = |name: String, kind: Kind, source| {
            if items.iter().any(|i| i.kind == kind && i.name == name) {
                return;
            }
            let key = match &kind {
                Kind::App(p) => p
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                Kind::Builtin(k) => {
                    let alias = match k.as_str() {
                        "clean" => "网址 链接 url utm 去参数",
                        "price" => "折扣 售价 discount",
                        "unit" => "英寸 厘米 cm inch",
                        "screen" => "截图 jietu",
                        "amazon" => "亚马逊",
                        "shopify" => "独立站",
                        "history" => "剪贴板 clipboard",
                        _ => "",
                    };
                    format!("{} {} {}", k, alias, actions::description(k))
                }
            };
            let keywords = format!("{name} {key}").to_lowercase();
            items.push(Item {
                name,
                kind,
                source,
                keywords,
            });
        };
        for e in c.global.iter().chain(c.scenes.iter().flatten()).flatten() {
            add(e.name.clone(), e.kind.clone(), "面板");
        }
        for &(id, name) in BUILTINS {
            add(name.into(), Kind::Builtin(id.into()), "动作");
        }
        for (name, p) in config::installed() {
            add(name, Kind::App(p), "应用");
        }
        Self {
            items,
            results: Vec::new(),
            choice: None,
            edit,
        }
    }
    fn filter(&mut self, query: &str) {
        let q = query.to_lowercase();
        self.results = self
            .items
            .iter()
            .enumerate()
            .filter_map(|(i, x)| {
                q.split_whitespace()
                    .all(|s| x.keywords.contains(s))
                    .then_some(i)
            })
            .collect();
        if !q.is_empty() {
            self.results
                .sort_by_key(|&i| !self.items[i].name.to_lowercase().starts_with(&q));
        }
    }
    unsafe fn refresh(&mut self, h: HWND) {
        let mut buf = [0u16; 256];
        let n = GetDlgItemTextW(h, 301, buf.as_mut_ptr(), 256);
        self.filter(&String::from_utf16_lossy(&buf[..n as usize]));
        let list = GetDlgItem(h, 302);
        SendMessageW(list, WM_SETREDRAW, 0, 0);
        SendMessageW(list, LB_RESETCONTENT, 0, 0);
        for &idx in &self.results {
            let item = &self.items[idx];
            let text = wide(&format!("  {}      {}", item.source, item.name));
            SendMessageW(list, LB_ADDSTRING, 0, text.as_ptr() as isize);
        }
        SendMessageW(list, LB_SETCURSEL, 0, 0);
        SendMessageW(list, WM_SETREDRAW, 1, 0);
        windows_sys::Win32::Graphics::Gdi::InvalidateRect(list, null(), 1);
        EnableWindow(GetDlgItem(h, 1), (!self.results.is_empty()).into());
        self.preview(h);
    }
    unsafe fn selected(&self, h: HWND) -> Option<usize> {
        self.results
            .get(SendDlgItemMessageW(h, 302, LB_GETCURSEL, 0, 0) as usize)
            .copied()
    }
    unsafe fn preview(&self, h: HWND) {
        let label = match self.selected(h).map(|i| &self.items[i].kind) {
            Some(Kind::App(p)) => p.display().to_string(),
            Some(Kind::Builtin(k)) => format!("{}    ·    {}", k, actions::description(k)),
            None => "没有匹配项。可以换个关键词或浏览本机程序。".into(),
        };
        SetDlgItemTextW(h, 303, wide(&label).as_ptr());
    }
}
unsafe extern "system" fn arrows(
    h: HWND,
    msg: u32,
    w: usize,
    l: isize,
    _: usize,
    _: usize,
) -> isize {
    if msg == WM_GETDLGCODE && matches!(w as u16, VK_UP | VK_DOWN) {
        return DLGC_WANTARROWS as isize;
    }
    if msg == WM_KEYDOWN && matches!(w as u16, VK_UP | VK_DOWN) {
        let owner = GetParent(h);
        SendMessageW(GetDlgItem(owner, 302), WM_KEYDOWN, w, l);
        return 0;
    }
    DefSubclassProc(h, msg, w, l)
}

pub unsafe fn open(h: HWND, cfg: &Config, edit: bool) -> Result<Option<(String, Kind)>, String> {
    let mut s = Search::build(cfg, edit);
    match DialogBoxParamW(
        GetModuleHandleW(null()),
        103usize as _,
        h,
        Some(proc),
        (&mut s as *mut Search) as isize,
    ) {
        1 => Ok(s.choice.map(|i| {
            let item = s.items.swap_remove(i);
            (item.name, item.kind)
        })),
        3 => desktop::pick(h),
        -1 => Err("无法打开搜索窗口。".into()),
        _ => Ok(None),
    }
}
unsafe extern "system" fn proc(h: HWND, msg: u32, w: usize, l: isize) -> isize {
    if msg == WM_INITDIALOG {
        SetWindowLongPtrW(h, GWLP_USERDATA, l);
        let s = &mut *(l as *mut Search);
        SetWindowTextW(
            h,
            wide(if s.edit {
                "MicaDeck · 添加或替换"
            } else {
                "MicaDeck · 搜索"
            })
            .as_ptr(),
        );
        SetDlgItemTextW(h, 1, wide(if s.edit { "添加" } else { "运行" }).as_ptr());
        SetDlgItemTextW(h, 2, wide("取消").as_ptr());
        SetDlgItemTextW(h, 304, wide("浏览本机…").as_ptr());
        SendDlgItemMessageW(
            h,
            301,
            EM_SETCUEBANNER,
            1,
            wide("搜索应用或动作，↑ ↓ 预览，回车确认").as_ptr() as isize,
        );
        SetWindowSubclass(GetDlgItem(h, 301), Some(arrows), 1, 0);
        s.refresh(h);
        return 1;
    }
    if msg == WM_CLOSE {
        EndDialog(h, 0);
        return 1;
    }
    if msg != WM_COMMAND {
        return 0;
    }
    let ptr = GetWindowLongPtrW(h, GWLP_USERDATA) as *mut Search;
    if ptr.is_null() {
        return 0;
    }
    let s = &mut *ptr;
    match ((w & 0xffff) as u32, (w >> 16) as u32) {
        (301, EN_CHANGE) => s.refresh(h),
        (302, LBN_SELCHANGE) => s.preview(h),
        (302, LBN_DBLCLK) | (1, _) => {
            s.choice = s.selected(h);
            if s.choice.is_some() {
                EndDialog(h, 1);
            }
        }
        (304, _) => {
            EndDialog(h, 3);
        }
        (2, _) => {
            EndDialog(h, 0);
        }
        _ => return 0,
    }
    1
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_query_all_tokens() {
        let mut s = Search {
            items: vec![Item {
                name: "清理链接".into(),
                kind: Kind::Builtin("clean".into()),
                source: "动作",
                keywords: "清理链接 url utm".into(),
            }],
            results: vec![],
            choice: None,
            edit: false,
        };
        s.filter("URL 链接");
        assert_eq!(s.results, [0]);
        s.filter("链接 missing");
        assert!(s.results.is_empty());
    }
}
