use serde::{Deserialize, Serialize};
use std::env;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::MetadataExt;
use std::path::{Component, Path, PathBuf, Prefix};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU32, Ordering};
use windows_sys::Win32::Storage::FileSystem::{
    GetDriveTypeW, MoveFileExW, FILE_ATTRIBUTE_REPARSE_POINT, MOVEFILE_REPLACE_EXISTING,
    MOVEFILE_WRITE_THROUGH,
};
use windows_sys::Win32::System::Registry::{
    RegGetValueW, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ,
};

const SCHEMA_VERSION: u32 = 1;
const MAX_BYTES: u64 = 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub schema_version: u32,
    pub enabled: bool,
    pub hold_ms: u32,
    pub tolerance: u32,
    pub diagnostics: bool,
    pub slots: [Option<Entry>; 16],
}

pub fn config_path() -> PathBuf {
    env::var_os("APPDATA")
        .or_else(|| env::var_os("LOCALAPPDATA"))
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env::var_os("USERPROFILE").unwrap_or_default()).join(r"AppData\Roaming")
        })
        .join("KrisQuickPanel")
        .join("config.json")
}

impl Config {
    pub fn load(path: &Path) -> Result<Self, String> {
        let file = match File::open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(format!("无法打开配置文件：{e}")),
        };
        let mut bytes = Vec::new();
        file.take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("无法读取配置文件：{e}"))?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err("配置文件大于 1 MB".into());
        }
        let config: Self =
            serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes))
                .map_err(|e| format!("配置格式错误：{e}"))?;
        config.check()?;
        Ok(config)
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
        for (i, entry) in self.slots.iter().enumerate() {
            if let Some(entry) = entry {
                // Installed applications may disappear between sessions. Keep their
                // slots editable and check the actual file again before launching.
                if entry.name.trim().is_empty()
                    || entry.name.chars().any(char::is_control)
                    || !is_exe_path(&entry.path)
                {
                    return Err(format!(
                        "第 {} 格应包含应用名称和本机 .exe 的完整路径",
                        i + 1
                    ));
                }
            }
        }
        Ok(())
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        self.check()?;
        let mut bytes =
            serde_json::to_vec_pretty(self).map_err(|e| format!("配置编码失败：{e}"))?;
        bytes.push(b'\n');
        if bytes.len() as u64 > MAX_BYTES {
            return Err("配置文件大于 1 MB".into());
        }
        atomic_write(path, &bytes).map_err(|e| format!("配置保存失败：{e}"))
    }
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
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
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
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

fn is_exe_path(path: &Path) -> bool {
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
        && path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
}

/// Only probe local executable files. Refuse UNC, mapped drives and reparse
/// points before following them, including junctions in parent directories.
pub fn validate_path(path: &Path) -> bool {
    if !is_exe_path(path) {
        return false;
    }
    let mut parts = path.components();
    let mut current = PathBuf::new();
    current.extend(parts.by_ref().take(2));
    // SAFETY: is_exe_path requires a drive root, e.g. C:\.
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
    is_file
}

/// Query a single well-known executable's registered path, including installs
/// outside Program Files. Never enumerate the user's programs or directories.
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

impl Default for Config {
    fn default() -> Self {
        let mut slots = std::array::from_fn(|_| None);
        let system =
            PathBuf::from(env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()));
        let folders: Vec<_> = ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
            .into_iter()
            .filter_map(env::var_os)
            .map(PathBuf::from)
            .collect();
        let mut cells = slots.iter_mut().take(12);
        let mut add = |name: &str, path: PathBuf| {
            if let Some(slot) = cells.next() {
                *slot = Some(Entry {
                    name: name.into(),
                    path,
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
        Self {
            schema_version: SCHEMA_VERSION,
            enabled: true,
            hold_ms: 350,
            tolerance: 8,
            diagnostics: false,
            slots,
        }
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

    fn blank() -> Config {
        Config {
            schema_version: SCHEMA_VERSION,
            enabled: true,
            hold_ms: 350,
            tolerance: 8,
            diagnostics: false,
            slots: std::array::from_fn(|_| None),
        }
    }

    #[test]
    fn first_run_does_not_write_and_leaves_slots_free() {
        let dir = TempDir::new();
        let path = dir.0.join("absent.json");
        let cfg = Config::load(&path).unwrap();
        assert!(!path.exists());
        assert_eq!((cfg.hold_ms, cfg.tolerance), (350, 8));
        assert!(cfg.enabled && !cfg.diagnostics);
        assert!(cfg.slots[12..].iter().all(Option::is_none));
        assert!(cfg.slots.iter().flatten().all(|e| validate_path(&e.path)));
    }

    #[test]
    fn save_reload_replace_and_keep_an_uninstalled_app() {
        let dir = TempDir::new();
        let path = dir.0.join("设置").join("config.json");
        let mut cfg = blank();
        cfg.slots[15] = Some(Entry {
            name: "示例 🖊".into(),
            path: dir.0.join("测试工具.EXE"),
        });
        cfg.save(&path).unwrap();
        assert_eq!(cfg, Config::load(&path).unwrap());
        cfg.enabled = false;
        cfg.diagnostics = true;
        cfg.hold_ms = 1000;
        cfg.tolerance = 2;
        cfg.save(&path).unwrap();
        assert_eq!(cfg, Config::load(&path).unwrap());
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    }

    #[test]
    fn corrupt_oversized_and_future_configs_are_not_rewritten() {
        let dir = TempDir::new();
        let path = dir.0.join("config.json");
        let mut cfg = blank();
        cfg.schema_version += 1;
        for bytes in [
            b"{invalid".to_vec(),
            serde_json::to_vec(&cfg).unwrap(),
            vec![b' '; MAX_BYTES as usize + 1],
        ] {
            fs::write(&path, &bytes).unwrap();
            assert!(Config::load(&path).is_err());
            assert_eq!(fs::read(&path).unwrap(), bytes);
        }
    }

    #[test]
    fn invalid_changes_preserve_previous_file() {
        let dir = TempDir::new();
        let path = dir.0.join("config.json");
        let mut cfg = blank();
        cfg.save(&path).unwrap();
        for (ms, px) in [(199, 8), (1001, 8), (350, 1), (350, 33)] {
            cfg.hold_ms = ms;
            cfg.tolerance = px;
            assert!(cfg.save(&path).is_err());
        }
        assert_eq!(Config::load(&path).unwrap(), blank());
    }

    #[test]
    fn refuses_scripts_arguments_unc_traversal_and_alternate_streams() {
        for invalid in [
            r"app.exe",
            r"C:app.exe",
            r"C:\bin\app.exe /x",
            r"C:\bin\app.exe\",
            r"C:\bin\app.bat",
            r"C:\bin\app.lnk",
            r"\\server\share\app.exe",
            r"\\?\C:\app.exe",
            r"C:\bin\..\app.exe",
            r"C:\app.txt:stream.exe",
            "C:\\bin\\app\0.exe",
        ] {
            assert!(!is_exe_path(Path::new(invalid)), "{invalid}");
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
