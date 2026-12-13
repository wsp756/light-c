// ============================================================================
// 便携/绿色软件扫描器（参考 Bulk Crap Uninstaller 的 DirectoryFactory 思路）
//
// 便携软件不写注册表卸载项，普通「已安装软件」扫描（只读注册表）发现不了。
// BCU 的做法是：不依赖注册表登记，而是「按盘符/常见目录 + 目录结构 + exe 特征」
// 去推断哪些目录是未登记的应用。本模块按同样思路实现：
//
// 1. 候选扫描位置（自动发现，无需用户选目录）：
//    - Program Files / Program Files (x86) / %APPDATA%\Programs /
//      %LOCALAPPDATA%\Programs / %ProgramData%\Programs（与 BCU 一致）
//    - 从已登记软件的 InstallLocation 提取父目录，出现 ≥2 次的视为「自定义软件仓库」
//      （BCU 的 FindExtraPfDirectories 思路）
//    - 固定盘符根目录下常见名字：Portable / PortableApps / Apps / Games /
//      Programs / LiberKey 等（BCU 的 goodNames）
// 2. 跳过列表：已登记软件的 InstallLocation / 卸载器目录 / DisplayIcon 目录，
//    避免把同一个软件报成便携版（BCU 的 GetDirectoriesToSkip）。
// 3. 每个候选位置枚举一级子目录，递归最多 2 层（BCU 的 level ≤ 2）。
// 4. 目录识别：顶层 exe 或 bin/x64/win64 等 binary 子目录中的 exe 视为应用；
//    exe 数量 > 40 直接跳过（排除 SDK/GAC 之类的框架目录）。
// 5. 主 exe 选择：按文件名与目录名的相似度排序，并对 uninstall/report/crash 加分惩罚
//    （BCU 的 SortListExecutables）。
// 6. 元数据：从主 exe 的 PE 版本资源读取产品名/公司/版本，修正目录名不准的问题。
//
// 安全边界：跳过系统属性目录、Windows/Downloads、黑名单名称与隐藏目录；
// 只读文件系统与 PE 资源，不修改注册表、不执行程序。
// 标记：registry_key 带 "portable:" 前缀，uninstall_string 留空，让卸载流程知道
// 「没有官方卸载器，直接删目录 + 关联用户数据」。
// ============================================================================

use crate::scanner::{scan_installed_apps, InstalledApp, UninstallerKind};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

/// 便携软件扫描结果
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortableScanResult {
    pub apps: Vec<InstalledApp>,
    /// 扫描的根目录（自动扫描时为汇总描述；手动扫描时为用户选择的目录）
    pub root: String,
    /// 检查过的子目录数量
    pub scanned_count: usize,
    /// 被跳过（无 exe / 已登记 / 系统目录）的数量
    pub skipped_count: usize,
    /// 实际扫描的候选位置数量（展示用）
    #[serde(default)]
    pub roots_count: usize,
}

/// 系统/框架目录名黑名单（参考 BCU DirectoryNameBlacklist）。
/// 命中这些名字的目录整棵跳过，避免把 Windows 组件当软件。
const DIRECTORY_BLACKLIST: &[&str] = &[
    "microsoft", "microsoft games", "windows", "windows nt", "windowsapps",
    "winsxs", "directx", "directxredist", "installer", "uninstall information",
    "installshield installation information", "reference assemblies", "common files",
    "common", "clients", "node_modules", "__pycache__", "$recycle.bin",
    "system volume information", "appdata", "temp", "downloads", "desktop",
    "internet explorer", "windows photo viewer", "windows mail", "windows defender",
    "windows media player",
];

/// 盘符根目录下可能存放便携软件的常见文件夹名（BCU goodNames）。
const GOOD_NAMES: &[&str] = &[
    "apps", "app", "applications", "programs", "games", "game", "portable",
    "portableapplications", "portableprograms", "portablegames", "portableapps", "liberkey",
];

/// binary 子目录名前缀/后缀（BCU AppExecutablesSearcher.BinaryDirectoryNames 的生成规则）。
/// 命中这些的目录不递归，只提取其中的 exe，并把父目录视为真正的应用根。
fn binary_name_prefixes() -> &'static [&'static str] {
    &["bin", "bin64", "bin32", "binaries", "program", "client", "app", "application",
      "win", "win7", "win8", "win10", "x64", "x86", "arm64", "aarch64"]
}

fn is_binary_dir_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    // 前缀匹配：bin / bin64 / win-x64 / app-x86 / x64 等
    if binary_name_prefixes().iter().any(|p| lower.starts_with(p)) {
        return true;
    }
    // 纯后缀形式：64 / x86 / x86-64 / ia32 等短目录名（BCU 把 postfix 也直接当名字）
    matches!(lower.as_str(), "arm64" | "aarch64" | "32" | "64" | "x32" | "x64" | "x86"
        | "x86-64" | "ia32" | "ia64" | "ia-32" | "ia-64")
}

/// 判断某目录名是否绝对不应被当作便携软件。
fn is_blacklisted_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower.is_empty() || lower.starts_with('.') || lower.starts_with('$') {
        return true;
    }
    DIRECTORY_BLACKLIST.iter().any(|item| lower == *item)
}

/// Windows 隐藏/系统属性目录跳过。
#[cfg(target_os = "windows")]
fn has_hidden_or_system_attr(path: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use winapi::um::fileapi::GetFileAttributesW;
    use winapi::um::winnt::{FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_SYSTEM};
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let attrs = unsafe { GetFileAttributesW(wide.as_ptr()) };
    attrs != u32::MAX && (attrs & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM)) != 0
}

#[cfg(not(target_os = "windows"))]
fn has_hidden_or_system_attr(_path: &Path) -> bool { false }

/// 获取环境变量目录，存在时返回。
fn env_dir(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
}

/// 归一化路径用于比较：统一斜杠、去尾斜杠、小写。
fn normalize(path: &Path) -> String {
    path.to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

/// 枚举固定盘符（含可选可移动盘），返回盘符根目录。跳过网络/光盘/RAM 盘。
#[cfg(target_os = "windows")]
fn drive_roots(include_removable: bool) -> Vec<PathBuf> {
    use winapi::um::fileapi::GetDriveTypeW;
    use winapi::um::winbase::{DRIVE_FIXED, DRIVE_REMOVABLE};
    use std::os::windows::ffi::OsStrExt;

    let mut result = Vec::new();
    for letter in b'A'..=b'Z' {
        let root = format!("{}:\\", letter as char);
        let wide: Vec<u16> = Path::new(&root).as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let kind = unsafe { GetDriveTypeW(wide.as_ptr()) };
        if kind == DRIVE_FIXED || (include_removable && kind == DRIVE_REMOVABLE) {
            result.push(PathBuf::from(root));
        }
    }
    result
}

#[cfg(not(target_os = "windows"))]
fn drive_roots(_include_removable: bool) -> Vec<PathBuf> { Vec::new() }

/// 构建跳过列表：已登记软件的安装目录、卸载器目录、图标目录。
/// 与 BCU 一致：位于 Program Files 目录内的跳过项会被移除——因为 PF 下
/// 可能还有未登记的兄弟应用，不能整棵跳过。
fn build_skip_list(roots: &[PathBuf]) -> HashSet<String> {
    let mut skip = HashSet::new();
    let apps = scan_installed_apps(true).apps;
    for app in apps {
        let mut candidates: Vec<PathBuf> = Vec::new();
        if !app.install_location.is_empty() {
            candidates.push(PathBuf::from(&app.install_location));
        }
        // 卸载命令里 exe 所在目录
        for cmd in [&app.uninstall_string, &app.quiet_uninstall_string] {
            if let Some(exe) = exe_path_from_command(cmd) {
                if let Some(parent) = exe.parent() {
                    candidates.push(parent.to_path_buf());
                }
            }
        }
        // 图标路径所在目录
        if !app.display_icon.is_empty() {
            if let Some(exe) = exe_path_from_command(&app.display_icon) {
                if let Some(parent) = exe.parent() {
                    candidates.push(parent.to_path_buf());
                }
            }
        }
        for path in candidates {
            let norm = normalize(&path);
            if norm.is_empty() {
                continue;
            }
            // 若跳过项本身就是某个候选根目录（或其上级，如 C:\），剔除它——
            // 否则会把整棵 Program Files 跳过，漏掉其中未登记的便携应用。
            // 注意 BCU 的判断方向：剔除的是「根目录被跳过项覆盖」的情况，
            // 而 PF 内的具体软件目录（如 C:\Program Files\Foo）必须保留在跳过列表，
            // 避免同一个已登记软件又被报成便携版。
            let covers_root = roots.iter().any(|root| {
                let r = normalize(root);
                r.starts_with(&norm)
            });
            if covers_root {
                continue;
            }
            skip.insert(norm);
        }
    }
    skip
}

/// 从命令/图标字符串中提取 exe 路径：支持引号包裹、带参数、带 ,0 索引。
fn exe_path_from_command(value: &str) -> Option<PathBuf> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path_part = if trimmed.starts_with('"') {
        trimmed[1..].split('"').next().unwrap_or("")
    } else {
        // 未加引号时，在第一个 ".exe " 后截断参数
        let lower = trimmed.to_ascii_lowercase();
        if let Some(idx) = lower.find(".exe") {
            &trimmed[..idx + 4]
        } else {
            trimmed.split_whitespace().next().unwrap_or("")
        }
    };
    // DisplayIcon 的 ",0" 图标索引
    let path_part = path_part.split(',').next().unwrap_or("").trim();
    if path_part.is_empty() {
        return None;
    }
    let path = PathBuf::from(path_part);
    if path.is_absolute() {
        Some(path)
    } else {
        None
    }
}

/// 从已登记软件的 InstallLocation 父目录推断「自定义软件仓库」：
/// 出现次数 ≥2 的父目录视为一个类似 Program Files 的目录（BCU 思路）。
fn find_extra_repositories(roots: &mut Vec<PathBuf>) {
    let apps = scan_installed_apps(true).apps;
    let mut counts: HashMap<String, usize> = HashMap::new();
    for app in apps {
        if app.install_location.is_empty() {
            continue;
        }
        let path = PathBuf::from(&app.install_location);
        if let Some(parent) = path.parent() {
            let norm = normalize(parent);
            // 排除 Common Files 与过浅的父目录（如 C:\）
            if norm.is_empty() || norm.contains("common files") || norm.matches('\\').count() < 2 {
                continue;
            }
            *counts.entry(norm).or_insert(0) += 1;
        }
    }
    let existing: HashSet<String> = roots.iter().map(|r| normalize(r)).collect();
    for (norm, count) in counts {
        if count >= 2 && !existing.contains(&norm) {
            roots.push(PathBuf::from(norm));
        }
    }
}

/// 自动发现候选扫描位置。
fn discover_roots(include_removable: bool) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();

    // 1) 标准目录
    for key in ["ProgramFiles", "ProgramFiles(x86)", "APPDATA", "LOCALAPPDATA", "ProgramData"] {
        if let Some(base) = env_dir(key) {
            let candidates = [
                base.clone(),
                base.join("Programs"),
            ];
            for candidate in candidates {
                if candidate.is_dir() && !roots.iter().any(|r| normalize(r) == normalize(&candidate)) {
                    roots.push(candidate);
                }
            }
        }
    }

    // 2) 盘符根目录下的常见便携软件文件夹
    for drive in drive_roots(include_removable) {
        if let Ok(entries) = fs::read_dir(&drive) {
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("").to_ascii_lowercase();
                if GOOD_NAMES.contains(&name.as_str())
                    && !roots.iter().any(|r| normalize(r) == normalize(&path))
                {
                    roots.push(path);
                }
            }
        }
    }

    // 3) 从已登记软件推断的自定义仓库
    find_extra_repositories(&mut roots);

    roots
}

/// 目录扫描结果：顶层 exe、binary 子目录中的 exe、可继续递归的其他子目录。
struct DirScan {
    executables: Vec<PathBuf>,
    bin_subdirs: Vec<PathBuf>,
    other_subdirs: Vec<PathBuf>,
}

/// 扫描一个目录的内容（不做递归，只分类）。
fn scan_directory(dir: &Path) -> DirScan {
    let mut executables = Vec::new();
    let mut bin_subdirs = Vec::new();
    let mut other_subdirs = Vec::new();
    let mut maybe_subdirs = Vec::new();

    let Ok(entries) = fs::read_dir(dir) else {
        return DirScan { executables, bin_subdirs, other_subdirs };
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            if path.extension().and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("exe")).unwrap_or(false)
            {
                executables.push(path);
            }
            continue;
        }
        if !path.is_dir() {
            continue;
        }
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if is_binary_dir_name(name) {
            // binary 目录：收集其中 exe，但不再递归
            bin_subdirs.push(path.clone());
            if let Ok(sub_entries) = fs::read_dir(&path) {
                for sub in sub_entries.flatten() {
                    let p = sub.path();
                    if p.is_file() && p.extension().and_then(|e| e.to_str())
                        .map(|e| e.eq_ignore_ascii_case("exe")).unwrap_or(false)
                    {
                        executables.push(p);
                    }
                }
            }
        } else if name.len() == 5 && name.as_bytes().get(2) == Some(&b'-') {
            // ISO 语言代码目录（en-US / zh-CN）跳过
            continue;
        } else if name.len() > 3 {
            other_subdirs.push(path);
        } else {
            maybe_subdirs.push(path);
        }
    }
    // 没有任何 exe / binary 目录时，才把短名目录也纳入递归
    if executables.is_empty() && bin_subdirs.is_empty() {
        other_subdirs.extend(maybe_subdirs);
    }
    // 7z.exe 控制台程序常导致误判主程序，排除（BCU 同样处理）
    executables.retain(|p| !p.file_name().and_then(|n| n.to_str())
        .map(|n| n.eq_ignore_ascii_case("7z.exe")).unwrap_or(false));
    DirScan { executables, bin_subdirs, other_subdirs }
}

/// 主 exe 选择惩罚分（BCU SortListExecutables 的 penalty 规则）。
fn executable_penalty(file_name: &str, app_name: &str) -> i32 {
    let lower = file_name.to_ascii_lowercase();
    let app_lower = app_name.to_ascii_lowercase();
    if lower == "uninstaller.exe" || lower == "uninstall.exe" || lower.contains("unins00") {
        return 20;
    }
    if !app_lower.contains("report") && lower.contains("report") { return 10; }
    if !app_lower.contains("crash") && lower.contains("crash") { return 10; }
    if lower.contains("uninsta") { return 4; }
    if lower.contains("unins") { return 2; }
    0
}

/// 简单字符串相似度：公共前缀 + 包含关系，用于 exe 名与目录名匹配（0..100，越大越像）。
fn name_similarity(exe_stem: &str, dir_name: &str) -> i32 {
    let a = exe_stem.to_ascii_lowercase();
    let b = dir_name.to_ascii_lowercase();
    if a == b { return 100; }
    if a.contains(&b) || b.contains(&a) { return 80; }
    let mut common = 0;
    for (ca, cb) in a.chars().zip(b.chars()) {
        if ca == cb { common += 1; } else { break; }
    }
    common * 4
}

/// 选出最像主程序的 exe：相似度越高越好、惩罚分越低越好。
fn pick_main_executable(executables: &[PathBuf], app_name: &str) -> Option<PathBuf> {
    executables.iter().min_by_key(|path| {
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        // 相似度取负，使「分数 = -相似度 + 惩罚」最小者胜出
        -name_similarity(stem, app_name) + executable_penalty(file_name, app_name)
    }).cloned()
}

/// 从 exe 的 PE 版本资源读取 (产品名, 公司, 版本)。读取失败时返回空串，调用方回退到目录名。
#[cfg(target_os = "windows")]
fn read_pe_metadata(path: &Path) -> (String, String, String) {
    use std::os::windows::ffi::OsStrExt;
    use winapi::ctypes::c_void;
    use winapi::um::winver::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};

    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let mut handle: u32 = 0;
    let size = unsafe { GetFileVersionInfoSizeW(wide.as_ptr(), &mut handle) };
    if size == 0 { return (String::new(), String::new(), String::new()); }
    let mut buffer = vec![0u8; size as usize];
    if unsafe { GetFileVersionInfoW(wide.as_ptr(), handle, size, buffer.as_mut_ptr() as *mut c_void) } == 0 {
        return (String::new(), String::new(), String::new());
    }

    // 先取 Translation 表，拿到语言/代码页，才能查询 StringFileInfo
    let sub = "\\VarFileInfo\\Translation\0".encode_utf16().collect::<Vec<u16>>();
    let mut value_ptr: *mut c_void = std::ptr::null_mut();
    let mut value_len: u32 = 0;
    let ok = unsafe {
        VerQueryValueW(
            buffer.as_ptr() as *const c_void,
            sub.as_ptr(),
            &mut value_ptr,
            &mut value_len,
        )
    };
    if ok == 0 || value_ptr.is_null() || value_len < 4 {
        return (String::new(), String::new(), String::new());
    }
    let translation = unsafe { std::slice::from_raw_parts(value_ptr as *const u16, 2) };
    let lang = translation[0];
    let codepage = translation[1];

    let query = |field: &str| -> String {
        let sub = format!("\\StringFileInfo\\{:04x}{:04x}\\{}\0", lang, codepage, field);
        let wide_sub: Vec<u16> = sub.encode_utf16().collect();
        let mut ptr: *mut c_void = std::ptr::null_mut();
        let mut len: u32 = 0;
        let result = unsafe {
            VerQueryValueW(
                buffer.as_ptr() as *const c_void,
                wide_sub.as_ptr(),
                &mut ptr,
                &mut len,
            )
        };
        if result == 0 || ptr.is_null() || len == 0 {
            return String::new();
        }
        let chars = unsafe { std::slice::from_raw_parts(ptr as *const u16, len as usize) };
        String::from_utf16_lossy(chars).trim().to_string()
    };

    let name = {
        let product = query("ProductName");
        if !product.is_empty() { product } else { query("FileDescription") }
    };
    let company = query("CompanyName");
    let version = {
        let v = query("ProductVersion");
        if !v.is_empty() { v } else { query("FileVersion") }
    };
    (name, company, version)
}

#[cfg(not(target_os = "windows"))]
fn read_pe_metadata(_path: &Path) -> (String, String, String) {
    (String::new(), String::new(), String::new())
}

/// 递归扫描目录，生成便携软件条目（最多 2 层）。
fn scan_dir_recursive(
    dir: &Path,
    level: u8,
    skip: &HashSet<String>,
    seen: &mut HashSet<String>,
    apps: &mut Vec<InstalledApp>,
    scanned: &mut usize,
    skipped: &mut usize,
) {
    if level > 2 {
        return;
    }
    let norm = normalize(dir);
    if skip.iter().any(|s| norm.starts_with(s)) {
        *skipped += 1;
        return;
    }
    let name = dir.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if is_blacklisted_name(name) || has_hidden_or_system_attr(dir) {
        *skipped += 1;
        return;
    }

    *scanned += 1;
    let result = scan_directory(dir);
    // exe 过多：框架/SDK 目录，整棵跳过
    if result.executables.len() > 40 {
        *skipped += 1;
        return;
    }

    let has_exe = !result.executables.is_empty();
    if !has_exe && result.bin_subdirs.is_empty() {
        // 结构目录：继续深入子目录
        for sub in result.other_subdirs {
            scan_dir_recursive(&sub, level + 1, skip, seen, apps, scanned, skipped);
        }
        return;
    }
    if !has_exe {
        return;
    }

    // binary 目录：真正的应用根是其父目录
    let (app_root, app_name, publisher_hint) = if level > 0 && is_binary_dir_name(name) {
        let parent = dir.parent().unwrap_or(dir);
        let parent_name = parent.file_name().and_then(|n| n.to_str()).unwrap_or(name).to_string();
        (parent.to_path_buf(), parent_name, String::new())
    } else {
        let publisher = if level > 0 {
            dir.parent()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_string()
        } else {
            String::new()
        };
        (dir.to_path_buf(), name.to_string(), publisher)
    };

    let root_norm = normalize(&app_root);
    if !seen.insert(root_norm.clone()) {
        return;
    }
    // 应用根本身也要过跳过列表与黑名单（binary 目录场景下父目录可能未检查）
    if skip.iter().any(|s| root_norm.starts_with(s)) {
        *skipped += 1;
        return;
    }

    let main_exe = pick_main_executable(&result.executables, &app_name);
    let (pe_name, pe_company, pe_version) = main_exe
        .as_deref()
        .map(read_pe_metadata)
        .unwrap_or_default();
    let display_name = if pe_name.is_empty() { app_name.clone() } else { pe_name };
    let publisher = if pe_company.is_empty() { publisher_hint } else { pe_company };
    let icon = main_exe
        .as_deref()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();

    apps.push(InstalledApp {
        registry_key: format!("portable:{}", root_norm),
        registry_hive: 0,
        is_wow64: false,
        name: display_name,
        publisher,
        version: pe_version,
        install_location: app_root.to_string_lossy().to_string(),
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

/// 内部通用扫描：对给定候选根目录列表执行 BCU 式目录扫描。
fn scan_roots(
    roots: Vec<PathBuf>,
    root_label: String,
) -> Result<PortableScanResult, String> {
    let valid_roots: Vec<PathBuf> = roots.into_iter().filter(|r| r.is_dir()).collect();
    if valid_roots.is_empty() {
        return Err("没有可用的扫描目录".to_string());
    }
    let skip = build_skip_list(&valid_roots);
    let mut seen = HashSet::new();
    let mut apps = Vec::new();
    let mut scanned = 0usize;
    let mut skipped = 0usize;

    for root in &valid_roots {
        // 每个候选位置只枚举一级子目录（BCU：level 0 是仓库本身，一级子目录是 level 1）
        if let Ok(entries) = fs::read_dir(root) {
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                scan_dir_recursive(
                    &path, 1, &skip, &mut seen, &mut apps, &mut scanned, &mut skipped,
                );
            }
        }
    }

    apps.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    Ok(PortableScanResult {
        apps,
        root: root_label,
        scanned_count: scanned,
        skipped_count: skipped,
        roots_count: valid_roots.len(),
    })
}

/// 自动扫描：BCU 式发现候选位置，无需用户选择目录。
/// include_removable 控制是否扫描 U 盘等可移动盘。
pub fn auto_scan_portable_apps_blocking(include_removable: bool) -> Result<PortableScanResult, String> {
    let roots = discover_roots(include_removable);
    scan_roots(roots, "自动扫描（Program Files / 常见便携目录 / 自定义仓库）".to_string())
}

/// 手动扫描指定容器目录（保留旧接口，走同一套 BCU 识别逻辑）。
pub fn scan_portable_apps_blocking(root: &str) -> Result<PortableScanResult, String> {
    let root_path = PathBuf::from(root);
    if !root_path.is_dir() {
        return Err("所选目录不存在或不是文件夹".to_string());
    }
    scan_roots(vec![root_path], root.to_string())
}
