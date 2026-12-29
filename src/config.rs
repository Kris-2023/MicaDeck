use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::env;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::MetadataExt;
use std::path::{Component, Path, PathBuf, Prefix};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use windows_sys::Win32::Storage::FileSystem::{
    GetDriveTypeW, MoveFileExW, FILE_ATTRIBUTE_REPARSE_POINT, MOVEFILE_REPLACE_EXISTING,
    MOVEFILE_WRITE_THROUGH,
};
use windows_sys::Win32::System::Registry::{
    RegGetValueW, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ,
};

use windows_sys::Win32::UI::Shell::{
    SHGetFolderPathW, CSIDL_COMMON_PROGRAMS, CSIDL_FLAG_DONT_VERIFY, CSIDL_PROGRAMS,
};

const SCHEMA_VERSION: u32 = 2;
const MAX_BYTES: u64 = 1024 * 1024;
const BACKUP: &str = "config.v1.backup.json";
const ROLLING_BACKUP: &str = "config.json.bak";

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scene {
    General,
    Chrome,
    Excel,
    Files,
}

impl Scene {
    pub const ALL: [Self; 4] = [Self::General, Self::Chrome, Self::Excel, Self::Files];
    pub fn index(self) -> usize {
        self as usize
    }
    pub fn name(self) -> &'static str {
        ["通用", "Chrome", "Excel", "文件管理器"][self.index()]
    }
    pub fn page_name(self, page: usize) -> &'static str {
        [
            ["常用动作", "更多动作"],
            ["网页工具", "店铺运营"],
            ["表格编辑", "数据处理"],
            ["文件操作", "快捷访问"],
        ][self.index()][page]
    }
}

pub const BUILTINS: &[(&str, &str)] = &[
    ("clean", "清理链接"),
    ("restore", "恢复标签"),
    ("screen", "区域截图"),
    ("find", "页面查找"),
    ("tabs", "标签搜索"),
    ("refresh", "刷新网页"),
    ("downloads", "下载记录"),
    ("save", "添加书签"),
    ("shopify", "Shopify"),
    ("amazon", "Amazon"),
    ("price", "价格计算"),
    ("calc", "计算器"),
    ("unit", "单位换算"),
    ("notepad", "记事本"),
    ("special", "选择性粘贴"),
    ("filter", "快速筛选"),
    ("sum", "自动求和"),
    ("format", "单元格格式"),
    ("chart", "插入图表"),
    ("excel_find", "查找"),
    ("excel_new", "新建工作簿"),
    ("excel_print", "打印预览"),
    ("path", "复制路径"),
    ("rename", "重命名"),
    ("up", "上级目录"),
    ("new", "新建文件夹"),
    ("preview", "预览窗格"),
    ("recent", "最近使用"),
    ("files_new", "新窗口"),
    ("properties", "文件信息"),
    ("history", "剪贴板"),
    ("desktop", "显示桌面"),
    ("folder", "文件管理器"),
    ("settings", "系统设置"),
    ("task", "任务管理器"),
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    App(PathBuf),
    Builtin(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub id: u64,
    pub name: String,
    pub kind: Kind,
}

type Slots = [Option<Entry>; 16];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub schema_version: u32,
    pub enabled: bool,
    pub hold_ms: u32,
    pub tolerance: i32,
    pub diagnostics: bool,
    pub dark: bool,
    pub labels: bool,
    pub slide: bool,
    pub follow: bool,
    pub compact: bool,
    pub global: Slots,
    pub scenes: [Slots; 4],
    pub global_page: usize,
    pub pages: [usize; 4],
    pub locked: Option<Scene>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyEntry {
    name: String,
    path: PathBuf,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyConfig {
    schema_version: u32,
    enabled: bool,
    hold_ms: u32,
    tolerance: i32,
    diagnostics: bool,
    slots: [Option<LegacyEntry>; 16],
}

pub fn config_path() -> PathBuf {
    env::var_os("APPDATA")
        .or_else(|| env::var_os("LOCALAPPDATA"))
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env::var_os("USERPROFILE").unwrap_or_default()).join(r"AppData\Roaming")
        })
        .join("MicaDeck")
        .join("config.json")
}

fn read_bytes(path: &Path) -> Result<Option<Vec<u8>>, String> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("无法打开 {}：{e}", path.display())),
    };
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("无法读取 {}：{e}", path.display()))?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err("配置文件大于 1 MB".into());
    }
    Ok(Some(bytes))
}

fn decode<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, String> {
    serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes))
        .map_err(|e| format!("配置格式错误：{e}"))
}

impl Config {
    /// Returns the configuration plus an optional user-visible notice when a
    /// corrupt file had to be recovered from the rolling backup or defaults.
    pub fn load() -> Result<(Self, Option<String>), String> {
        Self::load_at(&config_path())
    }

    fn parse(bytes: &[u8]) -> Result<Self, String> {
        let cfg: Self = decode(bytes)?;
        cfg.check()?;
        Ok(cfg)
    }

    fn load_at(path: &Path) -> Result<(Self, Option<String>), String> {
        match read_bytes(path) {
            Ok(Some(bytes)) => match Self::parse(&bytes) {
                Ok(cfg) => return Ok((cfg, None)),
                Err(primary) => return Self::recover(path, &primary),
            },
            Ok(None) => {}
            // Unreadable or oversized: still try recovery; recover() refuses
            // to touch anything if the corrupt file cannot be moved aside.
            Err(primary) => return Self::recover(path, &primary),
        }
        let root = path
            .parent()
            .and_then(Path::parent)
            .ok_or("无效的配置目录")?;
        let legacy = root.join(r"KrisQuickPanel\config.json");
        let cfg = if let Some(bytes) = read_bytes(&legacy)? {
            let old: LegacyConfig = decode(&bytes)?;
            if old.schema_version != 1 {
                return Err(format!("不支持旧配置版本 {}", old.schema_version));
            }
            let mut cfg = Self {
                enabled: old.enabled,
                // Clamp instead of failing the whole migration on one bad value.
                hold_ms: old.hold_ms.clamp(200, 1000),
                tolerance: old.tolerance.clamp(2, 32),
                diagnostics: old.diagnostics,
                ..Self::with_scenes()
            };
            // Only seed scene pages. A deliberately empty slot on either old page stays empty.
            // Skip individual bad slots rather than bricking startup.
            for (i, item) in old.slots.into_iter().enumerate() {
                if let Some(item) = item {
                    if !is_exe_path(&item.path)
                        || item.name.trim().is_empty()
                        || item.name.chars().any(char::is_control)
                    {
                        continue;
                    }
                    cfg.global[i] = Some(Entry {
                        id: i as u64 + 1,
                        name: item.name,
                        kind: Kind::App(item.path),
                    });
                }
            }
            cfg.check()?;
            let backup = path.with_file_name(BACKUP);
            match read_bytes(&backup)? {
                Some(prior) if prior != bytes => {
                    return Err(format!("已有不同的备份，未覆盖 {}", backup.display()))
                }
                Some(_) => {} // Resume a migration interrupted after the backup was committed.
                None => atomic_write(&backup, &bytes, false)
                    .map_err(|e| format!("旧配置备份失败：{e}"))?,
            }
            cfg
        } else {
            Self::default()
        };
        cfg.save_at(path, false)?;
        Ok((cfg, None))
    }

    /// The on-disk config failed to load. Preserve it under a
    /// `config.corrupt-<unix-secs>.json` name, then restore the rolling
    /// backup if it parses, otherwise fall back to defaults. Never silently
    /// discards the user's file: if it cannot be moved aside, fail.
    fn recover(path: &Path, primary: &str) -> Result<(Self, Option<String>), String> {
        let preserved = preserve_corrupt(path)
            .map_err(|e| format!("{primary}\n\n损坏的配置无法移走，未做任何修改：{e}"))?;
        let backup_path = path.with_file_name(ROLLING_BACKUP);
        if let Ok(Some(bytes)) = read_bytes(&backup_path) {
            if let Ok(cfg) = Self::parse(&bytes) {
                atomic_write(path, &bytes, false).map_err(|e| format!("配置恢复失败：{e}"))?;
                return Ok((
                    cfg,
                    Some(format!(
                        "配置文件损坏，已从上一份备份恢复。\n损坏文件已保留为：\n{}\n\n{primary}",
                        preserved.display()
                    )),
                ));
            }
        }
        let cfg = Self::default();
        cfg.save_at(path, false)?;
        Ok((
            cfg,
            Some(format!(
                "配置文件损坏且无可用备份，已以默认配置启动。\n损坏文件已保留为：\n{}\n\n{primary}",
                preserved.display()
            )),
        ))
    }

    pub fn slots(&self, scene: Option<Scene>) -> &Slots {
        match scene {
            Some(s) => &self.scenes[s.index()],
            None => &self.global,
        }
    }

    pub fn slots_mut(&mut self, scene: Option<Scene>) -> &mut Slots {
        match scene {
            Some(s) => &mut self.scenes[s.index()],
            None => &mut self.global,
        }
    }

    fn entries(&self) -> impl Iterator<Item = &Entry> {
        self.global
            .iter()
            .chain(self.scenes.iter().flatten())
            .flatten()
    }

    pub fn new_entry(&self, name: String, kind: Kind) -> Entry {
        // Reserve IDs 1..80 for the legacy grid and initial scene layouts. Copies get
        // their own ID even if several are prepared before being added to the grid.
        static NEXT: AtomicU64 = AtomicU64::new(81);
        loop {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            if self.entries().all(|e| e.id != id) {
                return Entry { id, name, kind };
            }
        }
    }

    fn check(&self) -> Result<(), String> {
        if self.schema_version != SCHEMA_VERSION {
            return Err(format!("不支持配置版本 {}", self.schema_version));
        }
        if !(200..=1000).contains(&self.hold_ms) {
            return Err("长按时间应为 200 至 1000 毫秒".into());
        }
        if !(2..=32).contains(&self.tolerance) {
            return Err("移动容差应为 2 至 32 像素".into());
        }
        if self.global_page > 1 || self.pages.iter().any(|&p| p > 1) {
            return Err("面板页码无效".into());
        }
        let mut ids = HashSet::new();
        for e in self.entries() {
            if e.id == 0 || !ids.insert(e.id) {
                return Err("动作 ID 无效或重复".into());
            }
            if e.name.trim().is_empty() || e.name.chars().any(char::is_control) {
                return Err("动作名称不能为空或包含控制字符".into());
            }
            // A missing application stays editable. Validate the actual file at launch.
            let ok = match &e.kind {
                Kind::App(path) => is_app_path(path),
                Kind::Builtin(id) => BUILTINS.iter().any(|(key, _)| *key == id),
            };
            if !ok {
                return Err(format!("动作「{}」的目标无效", e.name));
            }
        }
        Ok(())
    }

    pub fn save(&self) -> Result<(), String> {
        self.save_at(&config_path(), true)
    }

    fn save_at(&self, path: &Path, replace: bool) -> Result<(), String> {
        self.check()?;
        let mut bytes =
            serde_json::to_vec_pretty(self).map_err(|e| format!("配置编码失败：{e}"))?;
        bytes.push(b'\n');
        if bytes.len() as u64 > MAX_BYTES {
            return Err("配置文件大于 1 MB".into());
        }
        if replace {
            // Rotate the previous good config into config.json.bak so a later
            // corruption can roll back one step. Best-effort: a backup failure
            // must not block saving, and a corrupt current file must never
            // overwrite a good backup.
            if let Ok(Some(prior)) = read_bytes(path) {
                if prior != bytes && Self::parse(&prior).is_ok() {
                    let _ = atomic_write(&path.with_file_name(ROLLING_BACKUP), &prior, true);
                }
            }
        }
        atomic_write(path, &bytes, replace).map_err(|e| format!("配置保存失败：{e}"))
    }
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

fn preserve_corrupt(path: &Path) -> io::Result<PathBuf> {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    for n in 0.. {
        let name = if n == 0 {
            format!("config.corrupt-{secs}.json")
        } else {
            format!("config.corrupt-{secs}-{n}.json")
        };
        let target = path.with_file_name(name);
        if target.exists() {
            continue;
        }
        // Same directory, so this is a rename, never a copy that could
        // truncate the only copy of the user's data.
        fs::rename(path, &target)?;
        return Ok(target);
    }
    unreachable!()
}

fn atomic_write(path: &Path, bytes: &[u8], replace: bool) -> io::Result<()> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(parent)?;
    // Write on the same volume, and never truncate the last good configuration.
    let (tmp, mut file) = loop {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let tmp = parent.join(format!(".config-{}-{id}.tmp", std::process::id()));
        match OpenOptions::new().write(true).create_new(true).open(&tmp) {
            Ok(file) => break (tmp, file),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };
    let result = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        // SAFETY: Both paths are NUL-terminated UTF-16 buffers live for this call.
        if unsafe {
            MoveFileExW(
                wide(&tmp).as_ptr(),
                wide(path).as_ptr(),
                MOVEFILE_WRITE_THROUGH
                    | if replace {
                        MOVEFILE_REPLACE_EXISTING
                    } else {
                        0
                    },
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

fn is_local_path(path: &Path) -> bool {
    if path.to_str().is_none_or(|p| p.ends_with(['\\', '/', '.'])) {
        return false;
    }
    let mut components = path.components();
    matches!(components.next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
        && components.next() == Some(Component::RootDir)
        && components.all(|c| {
            matches!(c, Component::Normal(name) if name.to_str().is_some_and(|s| {
                !s.ends_with([' ', '.'])
                    && !s.contains([':', '"', '<', '>', '|', '?', '*'])
                    && !s.chars().any(char::is_control)
            }))
        })
}

/// Only probe local executable files. Refuse UNC, mapped drives and reparse
/// points before following them, including junctions in parent directories.
fn local_file(path: &Path, file: bool) -> bool {
    if !is_local_path(path) {
        return false;
    }
    let mut parts = path.components();
    let mut current = PathBuf::new();
    current.extend(parts.by_ref().take(2));
    // SAFETY: is_local_path requires a drive root, e.g. C:\.
    let drive_type = unsafe { GetDriveTypeW(wide(&current).as_ptr()) };
    // DRIVE_REMOVABLE, DRIVE_FIXED, DRIVE_RAMDISK.
    if !matches!(drive_type, 2 | 3 | 6) {
        return false;
    }
    let mut is_file = false;
    for part in parts {
        current.push(part);
        let Ok(meta) = fs::symlink_metadata(&current) else {
            return false;
        };
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return false;
        }
        is_file = meta.is_file();
    }
    is_file == file
}

fn is_exe_path(path: &Path) -> bool {
    is_local_path(path)
        && path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
}

fn is_app_path(path: &Path) -> bool {
    is_local_path(path)
        && path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("exe") || e.eq_ignore_ascii_case("lnk"))
}

pub(crate) fn local_target(path: &Path) -> Option<PathBuf> {
    if !is_app_path(path) || !local_file(path, true) {
        return None;
    }
    if is_exe_path(path) {
        return Some(path.to_owned());
    }
    let target = shortcut::target(path)?;
    (is_exe_path(&target) && local_file(&target, true)).then_some(target)
}

pub fn validate_path(path: &Path) -> bool {
    local_target(path).is_some()
}

// windows-sys exposes the COM entry points but not these interface methods.
// Declare only the leading ABI slots used by IPersistFile and IShellLinkW.
mod shortcut {
    use super::wide;
    use std::ffi::{c_void, OsString};
    use std::os::windows::ffi::OsStringExt;
    use std::path::{Path, PathBuf};
    use std::ptr::{null, null_mut};
    use windows_sys::{
        core::GUID,
        Win32::{
            System::Com::*,
            UI::Shell::{ShellLink, SLGP_RAWPATH},
        },
    };

    const PERSIST: GUID = GUID::from_u128(0x0000010b_0000_0000_c000_000000000046);
    const LINK: GUID = GUID::from_u128(0x000214f9_0000_0000_c000_000000000046);
    #[repr(C)]
    struct Unknown {
        query: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32,
        add_ref: usize,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
    }
    #[repr(C)]
    struct Persist {
        base: Unknown,
        get_class_id: usize,
        is_dirty: usize,
        load: unsafe extern "system" fn(*mut c_void, *const u16, u32) -> i32,
    }
    #[repr(C)]
    struct Link {
        base: Unknown,
        get_path: unsafe extern "system" fn(*mut c_void, *mut u16, i32, *mut c_void, u32) -> i32,
    }
    struct ComPtr(*mut c_void);
    impl Drop for ComPtr {
        fn drop(&mut self) {
            // SAFETY: We own one reference from CoCreateInstance or QueryInterface.
            unsafe {
                ((**self.0.cast::<*const Unknown>()).release)(self.0);
            }
        }
    }
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            // SAFETY: Balances one successful initialization on this thread.
            unsafe {
                CoUninitialize();
            }
        }
    }

    pub(super) fn target(path: &Path) -> Option<PathBuf> {
        // SAFETY: Each queried interface uses the vtable matching its IID. All
        // buffers outlive their calls. Do not Resolve, display UI or run the link.
        unsafe {
            if CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) < 0 {
                return None;
            }
            let _apartment = Apartment;
            let mut raw = null_mut();
            if CoCreateInstance(
                &ShellLink,
                null_mut(),
                CLSCTX_INPROC_SERVER,
                &PERSIST,
                &mut raw,
            ) < 0
            {
                return None;
            }
            let file = ComPtr(raw);
            let v = &**file.0.cast::<*const Persist>();
            if (v.load)(file.0, wide(path).as_ptr(), STGM_READ) < 0
                || (v.base.query)(file.0, &LINK, &mut raw) < 0
            {
                return None;
            }
            let link = ComPtr(raw);
            let v = &**link.0.cast::<*const Link>();
            let mut buf = vec![0u16; 32768];
            if (v.get_path)(
                link.0,
                buf.as_mut_ptr(),
                buf.len() as i32,
                null_mut(),
                SLGP_RAWPATH as u32,
            ) != 0
            {
                return None;
            }
            let len = buf.iter().position(|&u| u == 0)?;
            Some(OsString::from_wide(&buf[..len]).into())
        }
    }
}

fn programs(csidl: u32) -> Option<PathBuf> {
    let mut buf = [0u16; 260];
    // SAFETY: SHGetFolderPathW writes at most MAX_PATH units. Do not create or probe redirected folders.
    if unsafe {
        SHGetFolderPathW(
            null_mut(),
            (csidl | CSIDL_FLAG_DONT_VERIFY) as i32,
            null_mut(),
            0,
            buf.as_mut_ptr(),
        )
    } != 0
    {
        return None;
    }
    let len = buf.iter().position(|&u| u == 0)?;
    Some(OsString::from_wide(&buf[..len]).into())
}

pub fn installed() -> Vec<(String, PathBuf)> {
    scan_programs(
        [CSIDL_PROGRAMS, CSIDL_COMMON_PROGRAMS]
            .into_iter()
            .filter_map(programs),
    )
}

fn scan_programs(roots: impl IntoIterator<Item = PathBuf>) -> Vec<(String, PathBuf)> {
    let mut apps = BTreeMap::new();
    for root in roots {
        let mut dirs = vec![root];
        while let Some(dir) = dirs.pop() {
            if !local_file(&dir, false) {
                continue;
            }
            let Ok(items) = fs::read_dir(dir) else {
                continue;
            };
            for item in items.flatten() {
                let path = item.path();
                if item.file_type().is_ok_and(|t| t.is_dir()) {
                    dirs.push(path);
                    continue;
                }
                let Some(target) = local_target(&path) else {
                    continue;
                };
                let name = path
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .trim()
                    .to_owned();
                if !name.is_empty() {
                    apps.entry((name.to_lowercase(), target.to_string_lossy().to_lowercase()))
                        .or_insert((name, path));
                }
            }
        }
    }
    apps.into_values().collect()
}

/// Query a single well-known executable's registered path, including installs
/// outside Program Files.
fn registered_exe(filename: &str) -> Option<PathBuf> {
    let subkey =
        wide(&Path::new(r"Software\Microsoft\Windows\CurrentVersion\App Paths").join(filename));
    let mut buf = vec![0u16; 32768];
    for key in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        let mut bytes = (buf.len() * 2) as u32;
        // SAFETY: subkey is NUL-terminated, buf is writable for the supplied byte count.
        let status = unsafe {
            RegGetValueW(
                key,
                subkey.as_ptr(),
                std::ptr::null(),
                RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
                null_mut(),
                buf.as_mut_ptr().cast(),
                &mut bytes,
            )
        };
        if status == 0 {
            let len = buf.iter().position(|&unit| unit == 0)?;
            let path = PathBuf::from(OsString::from_wide(&buf[..len]));
            if path
                .file_name()
                .is_some_and(|s| s.eq_ignore_ascii_case(filename))
                && validate_path(&path)
            {
                return Some(path);
            }
        }
    }
    None
}

fn builtin(id: u64, key: &str) -> Entry {
    let (_, name) = BUILTINS
        .iter()
        .find(|(k, _)| *k == key)
        .expect("unknown default builtin");
    Entry {
        id,
        name: (*name).into(),
        kind: Kind::Builtin(key.into()),
    }
}

impl Config {
    fn with_scenes() -> Self {
        const LAYOUT: [[&str; 16]; 4] = [
            [
                "screen", "history", "clean", "unit", "calc", "notepad", "desktop", "price",
                "folder", "recent", "shopify", "amazon", "settings", "task", "screen", "calc",
            ],
            [
                "clean",
                "restore",
                "screen",
                "find",
                "tabs",
                "refresh",
                "downloads",
                "save",
                "shopify",
                "amazon",
                "clean",
                "price",
                "calc",
                "unit",
                "screen",
                "notepad",
            ],
            [
                "special",
                "filter",
                "sum",
                "format",
                "chart",
                "excel_find",
                "excel_new",
                "excel_print",
                "price",
                "unit",
                "calc",
                "clean",
                "history",
                "screen",
                "notepad",
                "folder",
            ],
            [
                "path",
                "rename",
                "up",
                "new",
                "preview",
                "recent",
                "files_new",
                "properties",
                "folder",
                "desktop",
                "history",
                "screen",
                "settings",
                "task",
                "notepad",
                "calc",
            ],
        ];
        Self {
            schema_version: SCHEMA_VERSION,
            enabled: true,
            hold_ms: 350,
            tolerance: 8,
            diagnostics: false,
            dark: false,
            labels: true,
            slide: false,
            follow: true,
            compact: false,
            global: std::array::from_fn(|_| None),
            scenes: std::array::from_fn(|s| {
                std::array::from_fn(|i| Some(builtin((17 + 16 * s + i) as u64, LAYOUT[s][i])))
            }),
            global_page: 0,
            pages: [0; 4],
            locked: None,
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        let mut cfg = Self::with_scenes();
        let system =
            PathBuf::from(env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()));
        let folders: Vec<_> = ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
            .into_iter()
            .filter_map(env::var_os)
            .map(PathBuf::from)
            .collect();
        let mut cells = cfg.global.iter_mut().take(8).enumerate();
        let mut add = |name: &str, path: PathBuf| {
            if let Some((i, slot)) = cells.next() {
                *slot = Some(Entry {
                    id: i as u64 + 1,
                    name: name.into(),
                    kind: Kind::App(path),
                });
            }
        };
        for (name, rel) in [
            ("文件管理", "explorer.exe"),
            ("记事本", r"System32\notepad.exe"),
            ("计算器", r"System32\calc.exe"),
            ("画图", r"System32\mspaint.exe"),
        ] {
            let path = system.join(rel);
            if validate_path(&path) {
                add(name, path);
            }
        }
        for (name, rel) in [
            ("Chrome", r"Google\Chrome\Application\chrome.exe"),
            ("Edge", r"Microsoft\Edge\Application\msedge.exe"),
            ("Excel", r"Microsoft Office\root\Office16\EXCEL.EXE"),
            ("Word", r"Microsoft Office\root\Office16\WINWORD.EXE"),
            ("微信", r"Tencent\Weixin\Weixin.exe"),
            ("飞书", r"Feishu\Feishu.exe"),
            ("VS Code", r"Microsoft VS Code\Code.exe"),
            ("Firefox", r"Mozilla Firefox\firefox.exe"),
        ] {
            let filename = rel.rsplit('\\').next().unwrap_or(rel);
            let path = registered_exe(filename).or_else(|| {
                folders
                    .iter()
                    .map(|root| root.join(rel))
                    .find(|p| validate_path(p))
            });
            if let Some(path) = path {
                add(name, path);
            }
        }

        for (name, rel) in [
            ("截图工具", r"System32\SnippingTool.exe"),
            ("任务管理器", r"System32\Taskmgr.exe"),
            ("字符映射表", r"System32\charmap.exe"),
        ] {
            let path = system.join(rel);
            if validate_path(&path) {
                add(name, path);
            }
        }
        for (i, key) in [
            "history", "screen", "clean", "price", "unit", "desktop", "task", "settings",
        ]
        .iter()
        .enumerate()
        {
            cfg.global[8 + i] = Some(builtin(9 + i as u64, key));
        }
        cfg
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static ID: AtomicU32 = AtomicU32::new(0);
            loop {
                let dir = env::temp_dir().join(format!(
                    "KQP 测试-{}-{}",
                    std::process::id(),
                    ID.fetch_add(1, Ordering::Relaxed)
                ));
                match fs::create_dir(&dir) {
                    Ok(()) => return Self(dir),
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(e) => panic!("create test directory: {e}"),
                }
            }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    impl TempDir {
        fn config(&self) -> PathBuf {
            self.0.join(r"MicaDeck\config.json")
        }
        fn legacy(&self) -> PathBuf {
            self.0.join(r"KrisQuickPanel\config.json")
        }
        fn seed(&self, bytes: &[u8]) {
            let path = self.legacy();
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }
    }

    fn legacy() -> Vec<u8> {
        let mut slots = vec![serde_json::Value::Null; 16];
        for i in [0, 7, 10, 15] {
            slots[i] = serde_json::json!({"name":format!("测试 {i}"),"path":format!(r"C:\Apps\示例{i}.EXE")});
        }
        let mut bytes = b"\xef\xbb\xbf".to_vec();
        bytes.extend(serde_json::to_vec(&serde_json::json!({
            "schema_version":1,"enabled":false,"diagnostics":true,"hold_ms":525,"tolerance":11,"slots":slots
        })).unwrap());
        bytes
    }

    #[test]
    fn first_run_persists_defaults_and_validates_all_builtins() {
        let dir = TempDir::new();
        let cfg = Config::load_at(&dir.config()).unwrap().0;
        assert_eq!((cfg.hold_ms, cfg.tolerance), (350, 8));
        assert!(cfg.enabled && !cfg.diagnostics && cfg.labels && cfg.follow && !cfg.slide);
        for scene in Scene::ALL {
            assert_eq!(cfg.slots(Some(scene)).iter().flatten().count(), 16);
            assert_ne!(scene.page_name(0), scene.page_name(1));
        }
        assert_eq!(cfg, Config::load_at(&dir.config()).unwrap().0);
        assert!(!dir.config().with_file_name(BACKUP).exists());
    }

    #[test]
    fn migration_preserves_all_slots_and_original_bytes_only_once() {
        let dir = TempDir::new();
        let raw = legacy();
        dir.seed(&raw);
        let cfg = Config::load_at(&dir.config()).unwrap().0;
        assert!(!cfg.enabled && cfg.diagnostics);
        assert_eq!((cfg.hold_ms, cfg.tolerance), (525, 11));
        for (i, cell) in cfg.global.iter().enumerate() {
            let expected = [0, 7, 10, 15].contains(&i).then(|| Entry {
                id: i as u64 + 1,
                name: format!("测试 {i}"),
                kind: Kind::App(format!(r"C:\Apps\示例{i}.EXE").into()),
            });
            assert_eq!(*cell, expected);
        }
        assert_eq!(fs::read(dir.legacy()).unwrap(), raw);
        dir.seed(b"modified");
        assert_eq!(cfg, Config::load_at(&dir.config()).unwrap().0);
        assert_eq!(fs::read(dir.config().with_file_name(BACKUP)).unwrap(), raw);
    }

    #[test]
    fn backup_failure_never_replaces_either_config_and_can_resume() {
        let dir = TempDir::new();
        let raw = legacy();
        dir.seed(&raw);
        let backup = dir.config().with_file_name(BACKUP);
        fs::create_dir_all(backup.parent().unwrap()).unwrap();
        fs::write(&backup, b"earlier").unwrap();
        assert!(Config::load_at(&dir.config()).is_err());
        assert!(!dir.config().exists());
        assert_eq!(fs::read(&backup).unwrap(), b"earlier");
        assert_eq!(fs::read(dir.legacy()).unwrap(), raw);
        fs::write(&backup, raw).unwrap();
        assert!(Config::load_at(&dir.config()).is_ok());
    }

    #[test]
    fn malformed_old_or_new_configuration_never_overwrites_data() {
        let dir = TempDir::new();
        let future = Config {
            schema_version: 3,
            ..Config::with_scenes()
        };
        for bytes in [
            b"{invalid".to_vec(),
            serde_json::to_vec(&future).unwrap(),
            vec![b' '; MAX_BYTES as usize + 1],
        ] {
            dir.seed(&bytes);
            assert!(Config::load_at(&dir.config()).is_err());
            assert!(!dir.config().exists());
            assert_eq!(fs::read(dir.legacy()).unwrap(), bytes);
        }
        dir.seed(&legacy());
        let path = dir.config();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"invalid").unwrap();
        // Corrupt current config: preserved aside, defaults start, notice shown.
        let (cfg, notice) = Config::load_at(&path).unwrap();
        assert_eq!(cfg.hold_ms, 350);
        assert!(notice.is_some());
        let preserved: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("config.corrupt-")
            })
            .collect();
        assert_eq!(preserved.len(), 1);
        assert_eq!(fs::read(preserved[0].path()).unwrap(), b"invalid");
        // The new config on disk is valid now.
        assert_eq!(Config::load_at(&path).unwrap().0, cfg);
    }

    #[test]
    fn corrupt_config_recovers_from_rolling_backup() {
        let dir = TempDir::new();
        let path = dir.config();
        let mut cfg = Config::with_scenes();
        cfg.hold_ms = 500;
        cfg.save_at(&path, false).unwrap();
        cfg.hold_ms = 600;
        cfg.save_at(&path, true).unwrap();
        // Saving rotated the previous good config into the rolling backup.
        let bak = path.with_file_name(ROLLING_BACKUP);
        assert_eq!(
            Config::parse(&fs::read(&bak).unwrap()).unwrap().hold_ms,
            500
        );
        fs::write(&path, b"{broken").unwrap();
        let (recovered, notice) = Config::load_at(&path).unwrap();
        assert_eq!(recovered.hold_ms, 500);
        assert!(notice.is_some());
        assert_eq!(Config::load_at(&path).unwrap().0.hold_ms, 500);
    }

    #[test]
    fn migration_clamps_values_and_skips_bad_slots() {
        let dir = TempDir::new();
        let mut slots = vec![serde_json::Value::Null; 16];
        slots[0] = serde_json::json!({"name":"好格","path":r"C:\Apps\good.EXE"});
        slots[1] = serde_json::json!({"name":"","path":r"C:\Apps\empty.EXE"});
        slots[2] = serde_json::json!({"name":"坏路径","path":r"relative\bad.exe"});
        dir.seed(
            &serde_json::to_vec(&serde_json::json!({
                "schema_version":1,"enabled":true,"diagnostics":false,
                "hold_ms":5000,"tolerance":0,"slots":slots
            }))
            .unwrap(),
        );
        let cfg = Config::load_at(&dir.config()).unwrap().0;
        assert_eq!((cfg.hold_ms, cfg.tolerance), (1000, 2));
        assert!(cfg.global[0].is_some());
        assert!(cfg.global[1].is_none() && cfg.global[2].is_none());
    }

    #[test]
    fn add_rename_move_delete_restore_and_keep_pages_independent() {
        let dir = TempDir::new();
        let path = dir.config();
        let mut cfg = Config::with_scenes();
        let app = cfg.new_entry("示例 🖊".into(), Kind::App(dir.0.join("测试工具.lnk")));
        let second = cfg.new_entry(app.name.clone(), app.kind.clone());
        assert_ne!(app.id, second.id);
        cfg.slots_mut(None)[15] = Some(app.clone());
        cfg.global[15].as_mut().unwrap().name = "改名".into();
        cfg.slots_mut(None).swap(15, 0);
        assert_eq!(cfg.global[0].as_ref().unwrap().id, app.id);
        cfg.pages = [0, 1, 0, 1];
        cfg.global_page = 1;
        cfg.locked = Some(Scene::Excel);
        cfg.dark = true;
        cfg.compact = true;
        cfg.slide = true;
        cfg.save_at(&path, false).unwrap();
        let saved = Config::load_at(&path).unwrap().0;
        assert_eq!(cfg, saved);
        cfg.global[0] = None;
        cfg.slots_mut(Some(Scene::Excel)).swap(0, 15);
        cfg.save_at(&path, true).unwrap();
        assert_ne!(saved, Config::load_at(&path).unwrap().0);
        saved.save_at(&path, true).unwrap();
        assert_eq!(saved, Config::load_at(&path).unwrap().0);
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 2);
    }

    #[test]
    fn invalid_changes_and_colliding_first_writes_preserve_previous_file() {
        let dir = TempDir::new();
        let path = dir.config();
        let good = Config::with_scenes();
        good.save_at(&path, false).unwrap();
        let mut cfg = good.clone();
        cfg.global_page = 1;
        assert!(cfg.save_at(&path, false).is_err());
        for (ms, px) in [(199, 8), (1001, 8), (350, 1), (350, 33)] {
            cfg.hold_ms = ms;
            cfg.tolerance = px;
            assert!(cfg.save_at(&path, true).is_err());
        }
        cfg = good.clone();
        cfg.pages[2] = 2;
        assert!(cfg.save_at(&path, true).is_err());
        cfg.pages[2] = 0;
        cfg.global[0] = cfg.scenes[0][0].clone();
        assert!(cfg.save_at(&path, true).is_err());
        cfg.global[0] = Some(cfg.new_entry("bad".into(), Kind::Builtin("unknown".into())));
        assert!(cfg.save_at(&path, true).is_err());
        assert_eq!(Config::load_at(&path).unwrap().0, good);
    }

    #[test]
    fn start_menu_search_deduplicates_and_skips_nonapps() {
        let dir = TempDir::new();
        let nested = dir.0.join("文件夹");
        fs::create_dir(&nested).unwrap();
        let exe = nested.join("程序.exe");
        for path in [
            &exe,
            &nested.join("广告.url"),
            &nested.join("脚本.bat"),
            &nested.join("坏链接.lnk"),
        ] {
            fs::write(path, []).unwrap();
        }
        assert_eq!(
            scan_programs([dir.0.clone(), nested]),
            vec![("程序".into(), exe)]
        );
    }

    #[test]
    fn refuses_scripts_arguments_unc_traversal_and_alternate_streams() {
        for invalid in [
            r"app.exe",
            r"C:app.exe",
            r"C:\bin\app.exe /x",
            r"C:\bin\app.exe\",
            r"C:\bin\app.bat",
            r"C:\bin\app.url",
            "https://example.test/tool.exe",
            r"\\server\share\app.exe",
            r"\\?\C:\app.exe",
            r"C:\bin\..\app.exe",
            r"C:\app.txt:stream.exe",
            "C:\\bin\\app\0.exe",
        ] {
            assert!(!is_app_path(Path::new(invalid)), "{invalid}");
        }
    }

    #[test]
    fn distinguishes_local_file_from_missing_app_and_directory() {
        let dir = TempDir::new();
        let file = dir.0.join("程序 名.ExE");
        let folder = dir.0.join("目录.exe");
        fs::create_dir(&folder).unwrap();
        assert!(!validate_path(&folder));
        assert!(!validate_path(&file));
        fs::write(&file, []).unwrap();
        assert!(validate_path(&file));
    }
}
