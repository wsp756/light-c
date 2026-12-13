// ============================================================================
// 便携/绿色软件扫描器
//
// 便携软件不写注册表卸载项，普通「已安装软件」扫描（只读注册表）发现不了。
// 这里由用户指定一个「软件容器目录」（例如 D:\绿色软件、F\Portable），
// 扫描其下每个一级子目录：目录内（含一层子目录）有 .exe、且未被注册表
// 登记为安装目录的，视为便携软件候选。
//
// 设计边界：
// - 只扫描用户显式选择的目录，绝不自动全盘遍历 exe（会误判且极慢）。
// - 不读取/修改任何注册表；去重时只读已安装软件的安装目录路径。
// - 生成的条目 registry_key 带 "portable:" 前缀，uninstall_string 留空，
//   让卸载流程知道「没有官方卸载器，直接删目录 + 关联用户数据」。
// ============================================================================

use crate::scanner::{scan_installed_apps, InstalledApp, UninstallerKind};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

/// 便携软件扫描结果
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortableScanResult {
    pub apps: Vec<InstalledApp>,
    /// 扫描的根目录
    pub root: String,
    /// 检查过的子目录数量
    pub scanned_count: usize,
    /// 被跳过（无 exe / 已登记 / 系统目录）的数量
    pub skipped_count: usize,
}

/// 目录内（最多下探 depth 层）是否存在 .exe 文件。
fn contains_exe(dir: &Path, depth: u8) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            if path
                .extension()
                .and_then(|ext| ext.to_str())
                .map(|ext| ext.eq_ignore_ascii_case("exe"))
                .unwrap_or(false)
            {
                return true;
            }
        } else if depth > 0 && path.is_dir() {
            if contains_exe(&path, depth - 1) {
                return true;
            }
        }
    }
    false
}

/// 找一个目录里最适合作为图标来源的 .exe（优先与目录同名的 exe，否则取第一个）。
fn pick_icon_exe(dir: &Path, dir_name: &str) -> Option<PathBuf> {
    let mut first = None;
    let Ok(entries) = fs::read_dir(dir) else {
        return None;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let is_exe = path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.eq_ignore_ascii_case("exe"))
            .unwrap_or(false);
        if !is_exe {
            continue;
        }
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        if stem.eq_ignore_ascii_case(dir_name) {
            return Some(path);
        }
        if first.is_none() {
            first = Some(path);
        }
    }
    first
}

/// 判断某目录是否绝对不应被当作便携软件（系统/隐藏/明显非软件目录）。
fn is_ignored_dir(path: &Path) -> bool {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if name.is_empty() || name.starts_with('.') || name.starts_with('$') {
        return true;
    }
    const IGNORED: &[&str] = &[
        "windows", "program files", "program files (x86)", "programdata",
        "system volume information", "$recycle.bin", "node_modules",
        "__pycache__", "appdata", "desktop.ini", "thumbs.db",
    ];
    if IGNORED.iter().any(|item| name == *item) {
        return true;
    }
    // 隐藏属性目录跳过（Windows 文件属性 FILE_ATTRIBUTE_HIDDEN = 0x2）。
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::ffi::OsStrExt;
        use winapi::um::fileapi::GetFileAttributesW;
        use winapi::um::winnt::FILE_ATTRIBUTE_HIDDEN;
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let attrs = unsafe { GetFileAttributesW(wide.as_ptr()) };
        if attrs != u32::MAX && (attrs & FILE_ATTRIBUTE_HIDDEN) != 0 {
            return true;
        }
    }
    false
}

/// 扫描指定容器目录下的一级子目录，返回便携软件清单（阻塞执行，由调用方放入线程池）。
pub fn scan_portable_apps_blocking(root: &str) -> Result<PortableScanResult, String> {
    let root_path = PathBuf::from(root);
    if !root_path.is_dir() {
        return Err("所选目录不存在或不是文件夹".to_string());
    }

    // 已登记软件的安装目录（小写、去尾斜杠），用于去重，避免同一个软件出现两次。
    let registered: HashSet<String> = scan_installed_apps(true)
        .apps
        .into_iter()
        .map(|app| {
            app.install_location
                .replace('/', "\\")
                .trim_end_matches('\\')
                .to_ascii_lowercase()
        })
        .filter(|s| !s.is_empty())
        .collect();

    let mut apps = Vec::new();
    let mut scanned_count = 0usize;
    let mut skipped_count = 0usize;

    let entries = fs::read_dir(&root_path).map_err(|e| format!("读取目录失败: {}", e))?;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        scanned_count += 1;
        if is_ignored_dir(&path) {
            skipped_count += 1;
            continue;
        }
        let normalized = path.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_ascii_lowercase();
        if registered.contains(&normalized) {
            skipped_count += 1;
            continue;
        }
        // 下探一层找 exe：兼容「目录/主程序.exe」与「目录/bin/主程序.exe」两种布局。
        if !contains_exe(&path, 1) {
            skipped_count += 1;
            continue;
        }
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("未命名")
            .to_string();
        let icon = pick_icon_exe(&path, &name)
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();

        apps.push(InstalledApp {
            // 稳定标识：便携来源前缀 + 绝对路径；卸载时据此识别无官方卸载器。
            registry_key: format!("portable:{}", normalized),
            registry_hive: 0,
            is_wow64: false,
            name,
            publisher: String::new(),
            version: String::new(),
            install_location: path.to_string_lossy().to_string(),
            uninstall_string: String::new(),
            quiet_uninstall_string: String::new(),
            kind: UninstallerKind::Other,
            estimated_size: 0,
            is_system_component: false,
            install_date: String::new(),
            install_source: String::new(),
            display_icon: icon,
            comments: String::new(),
            is_portable: true,
        });
    }

    apps.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    Ok(PortableScanResult {
        apps,
        root: root.to_string(),
        scanned_count,
        skipped_count,
    })
}
