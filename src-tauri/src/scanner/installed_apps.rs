// ============================================================================
// 已安装软件扫描器
//
// 只读注册表卸载项，构建可卸载软件清单。这里刻意不复用 leftovers.rs 里的
// InstalledAppMap：那个结构体的字段是私有的，且只为推断残留归属服务，
// 缺少卸载命令、发布者等信息。本模块独立建模，避免改动既有残留扫描逻辑。
// ============================================================================

use serde::{Deserialize, Serialize};
use std::path::Path;
use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ};
use winreg::RegKey;

/// 卸载器类型。静默参数因安装器而异，必须先识别再拼命令，
/// 否则给 NSIS 传 /S 之外的参数会被忽略，给 Inno 传 /S 反而可能弹窗。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UninstallerKind {
    Msi,
    InnoSetup,
    Nsis,
    Other,
}

/// 单个已安装软件条目
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstalledApp {
    /// 注册表子键名，作为稳定标识（卸载时据此定位）
    pub registry_key: String,
    /// 注册表根键，0=HKEY_LOCAL_MACHINE，1=HKEY_CURRENT_USER
    pub registry_hive: u8,
    /// 是否为 32 位注册表视图下的条目
    pub is_wow64: bool,
    /// 显示名称
    pub name: String,
    /// 发布者
    pub publisher: String,
    /// 版本
    pub version: String,
    /// 安装目录（可能为空）
    pub install_location: String,
    /// 原始卸载命令（可能为空）
    pub uninstall_string: String,
    /// 静默卸载命令（注册表提供时优先使用）
    pub quiet_uninstall_string: String,
    /// 推断出的卸载器类型
    pub kind: UninstallerKind,
    /// 估算占用大小（字节，0 表示注册表未提供）
    pub estimated_size: u64,
    /// 是否属于系统组件（系统组件默认不展示，避免误卸）
    pub is_system_component: bool,
    /// 安装日期（注册表 InstallDate，格式 YYYYMMDD，可能为空）
    pub install_date: String,
    /// 安装来源目录（注册表 InstallSource，可能为空）
    pub install_source: String,
    /// 图标文件路径（注册表 DisplayIcon，可能带 ,0 索引后缀，可能为空）
    pub display_icon: String,
    /// 软件简介（注册表 Comments，可能为空）
    pub comments: String,
    /// 是否为便携/绿色软件（由用户指定目录扫描得到，未登记在注册表卸载项）。
    /// 便携软件没有官方卸载器，卸载时直接删除目录与关联用户数据。
    #[serde(default)]
    pub is_portable: bool,
}

/// 扫描结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstalledAppsResult {
    pub apps: Vec<InstalledApp>,
    /// 扫描过的注册表项总数，用于让用户确认扫描确实执行了
    pub scanned_count: usize,
}

/// 三处标准卸载项位置。与 leftovers.rs 保持一致，覆盖 32/64 位与当前用户视图。
const UNINSTALL_KEYS: &[(u8, &str, bool)] = &[
    (
        0,
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
        false,
    ),
    (
        0,
        r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
        true,
    ),
    (
        1,
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
        false,
    ),
];

/// 系统组件关键词：这些条目由 Windows 自身管理，卸载会破坏系统，默认过滤。
const SYSTEM_COMPONENT_KEYWORDS: &[&str] = &[
    "microsoft visual c++",
    "microsoft .net",
    "windows sdk",
    "microsoft edge webview2",
    "microsoft update",
    "kb[0-9]",
];

/// 根据卸载命令推断安装器类型。判断顺序不能颠倒：
/// msiexec 命令里可能同时含 /qn，必须先按可执行文件名识别 MSI。
fn detect_kind(command: &str) -> UninstallerKind {
    let lower = command.to_ascii_lowercase();
    if lower.contains("msiexec") || lower.contains(".msi") {
        UninstallerKind::Msi
    } else if lower.contains("uninstalldata.dat") || lower.contains("/verysilent") {
        UninstallerKind::InnoSetup
    } else if lower.contains("uninstall.exe") || lower.contains("/s") {
        UninstallerKind::Nsis
    } else {
        UninstallerKind::Other
    }
}

/// 判断是否为系统组件。用小写匹配，避免大小写差异漏判。
fn is_system_component(name: &str, publisher: &str) -> bool {
    let name_lower = name.to_ascii_lowercase();
    let publisher_lower = publisher.to_ascii_lowercase();
    SYSTEM_COMPONENT_KEYWORDS
        .iter()
        .any(|keyword| name_lower.contains(keyword) || publisher_lower.contains(keyword))
        // 微软发布的系统更新类条目统一视为系统组件，但保留第三方软件（发布者非微软）
        || (publisher_lower.contains("microsoft corporation") && name_lower.starts_with("kb"))
}

/// 读取字符串值，缺失时返回空串。注册表里的这类值要么不存在，要么是字符串，
/// 类型不符时跳过即可，不值得让整个扫描失败。
fn read_string(key: &RegKey, name: &str) -> String {
    key.get_value::<String, _>(name).unwrap_or_default()
}

/// 展开路径中的 %VAR% 环境变量（DisplayIcon / InstallLocation 常见
/// `%ProgramFiles%\App\app.exe` 这类写法），逐个匹配 %...% 并替换。
fn expand_env_vars(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    let mut rest = path;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) => {
                let var_name = &after[..end];
                match std::env::var(var_name) {
                    Ok(value) => {
                        out.push_str(&value);
                        rest = &after[end + 1..];
                    }
                    Err(_) => {
                        // 未知变量：原样保留这一段，避免把路径截断。
                        out.push('%');
                        rest = after;
                    }
                }
            }
            None => {
                // 没有配对的第二个 %：剩余部分原样输出。
                out.push('%');
                rest = after;
                break;
            }
        }
    }
    out.push_str(rest);
    out
}

/// 清理注册表路径值：处理引号包裹、逗号后缀（DisplayIcon 的 ",0" 索引）、
/// %环境变量%、尾随反斜杠与空白。
/// - 以引号开头时只取引号内的部分（如 `"C:\App\a.exe" -icon` 的参数被丢弃）；
/// - 否则按逗号截断再展开环境变量。
fn clean_path_candidate(value: &str) -> String {
    let value = value.trim();
    let inner = if let Some(rest) = value.strip_prefix('"') {
        let end = rest.find('"').unwrap_or(rest.len());
        &rest[..end]
    } else {
        value.split(',').next().unwrap_or("")
    };
    let expanded = expand_env_vars(inner.trim());
    expanded.trim_end_matches('\\').trim().to_string()
}

/// 从"指向某个文件的路径"提取其所在目录。DisplayIcon / InstallSource
/// 通常指向 exe/dll 或目录本身；只有文件扩展名是 exe/dll 时才取父目录。
fn dir_from_file_path(value: &str) -> Option<String> {
    let cleaned = clean_path_candidate(value);
    if cleaned.is_empty() {
        return None;
    }
    let path = Path::new(&cleaned);
    let is_file = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.eq_ignore_ascii_case("exe") || ext.eq_ignore_ascii_case("dll"))
        .unwrap_or(false);
    let dir = if is_file { path.parent() } else { Some(path) }?;
    let dir_str = dir.to_string_lossy().trim_end_matches('\\').to_string();
    if dir_str.is_empty() { None } else { Some(dir_str) }
}

/// 从卸载命令里提取可执行文件的所在目录。
/// - 引号开头：取到下一个引号（`"...\unins000.exe" /S`）；
/// - 无引号：截到第一个 ".exe"（`C:\App\unins000.exe /S`），
///   避免路径中的空格被误当作参数分隔；
/// - 都没有：退回第一个空白 token。
fn dir_from_command(command: &str) -> Option<String> {
    let command = command.trim();
    if command.is_empty() {
        return None;
    }
    let exe = if let Some(rest) = command.strip_prefix('"') {
        let end = rest.find('"').unwrap_or(rest.len());
        &rest[..end]
    } else {
        let lower = command.to_ascii_lowercase();
        match lower.find(".exe") {
            Some(pos) => &command[..pos + 4],
            None => command.split_whitespace().next().unwrap_or(""),
        }
    };
    dir_from_file_path(exe)
}

/// 判断某路径是否像合理的安装目录：绝对路径、真实存在的目录、且不是
/// 系统危险根目录。系统根目录本身被排除，避免 DisplayIcon 恰好指向
/// 系统目录时把 C:\Windows 当成软件安装目录。
fn is_plausible_install_dir(path: &str) -> bool {
    if path.is_empty() {
        return false;
    }
    let candidate = Path::new(path);
    if !candidate.is_absolute() || !candidate.is_dir() {
        return false;
    }
    let lower = path.to_ascii_lowercase().replace('/', "\\");
    let trimmed = lower.trim_end_matches('\\');
    const DANGEROUS: &[&str] = &[
        "c:\\",
        "c:\\program files",
        "c:\\program files (x86)",
        "c:\\windows",
        "c:\\windows\\system32",
        "c:\\syswow64",
        "c:\\users",
        "c:\\programdata",
    ];
    !DANGEROUS.contains(&trimmed)
}

/// 推断安装目录：注册表 InstallLocation 优先；缺失或当前无效时依次从
/// DisplayIcon / InstallSource / 卸载命令兜底。大量软件（尤其绿色/便携
/// 安装或某些 Inno 包）不写 InstallLocation，但其图标或卸载器路径本就
/// 位于安装目录内，据此可还原真实目录，让"打开安装目录"不再空白。
fn infer_install_location(
    install_location: &str,
    display_icon: &str,
    install_source: &str,
    uninstall_string: &str,
    quiet_uninstall_string: &str,
) -> String {
    let registered = clean_path_candidate(install_location);
    if is_plausible_install_dir(&registered) {
        return registered;
    }
    for candidate in [
        dir_from_file_path(display_icon),
        dir_from_file_path(install_source),
        dir_from_command(uninstall_string),
        dir_from_command(quiet_uninstall_string),
    ] {
        if let Some(dir) = candidate {
            if is_plausible_install_dir(&dir) {
                return dir;
            }
        }
    }
    // 注册表登记过路径但该目录当前不存在（软件被移动/卸载残留）时，
    // 仍返回登记值，至少保留原始信息而不是空白。
    registered
}

/// 扫描本机已安装软件。整个函数只读注册表，不写任何键。
pub fn scan_installed_apps(include_system: bool) -> InstalledAppsResult {
    let mut apps = Vec::new();
    let mut scanned_count = 0usize;

    for &(hive, path, is_wow64) in UNINSTALL_KEYS {
        let root = if hive == 0 {
            HKEY_LOCAL_MACHINE
        } else {
            HKEY_CURRENT_USER
        };
        let Ok(parent) = RegKey::predef(root).open_subkey_with_flags(path, KEY_READ) else {
            continue;
        };

        for subkey_name in parent.enum_keys().filter_map(|item| item.ok()) {
            scanned_count += 1;
            let Ok(subkey) = parent.open_subkey_with_flags(&subkey_name, KEY_READ) else {
                continue;
            };

            let name = read_string(&subkey, "DisplayName");
            if name.is_empty() {
                // 没有 DisplayName 的条目不是面向用户的软件，直接跳过。
                continue;
            }
            // Windows 安装更新隐藏条目标记为 ReleaseType=Update，不应出现在卸载列表。
            let release_type = read_string(&subkey, "ReleaseType");
            if release_type.eq_ignore_ascii_case("update") {
                continue;
            }

            let publisher = read_string(&subkey, "Publisher");
            let version = read_string(&subkey, "DisplayVersion");
            let install_location = read_string(&subkey, "InstallLocation");
            let uninstall_string = read_string(&subkey, "UninstallString");
            let quiet_uninstall_string = read_string(&subkey, "QuietUninstallString");
            let install_date = read_string(&subkey, "InstallDate");
            let install_source = read_string(&subkey, "InstallSource");
            // DisplayIcon 常形如 "C:\path\app.exe,0"，图标提取只需要路径部分。
            let display_icon_raw = read_string(&subkey, "DisplayIcon");
            let display_icon = display_icon_raw
                .split(',')
                .next()
                .unwrap_or("")
                .trim_matches('"')
                .trim()
                .to_string();
            let comments = read_string(&subkey, "Comments");

            // InstallLocation 常缺失，用图标/安装来源/卸载命令兜底推断真实安装目录。
            // 传 display_icon_raw 而非预处理后的 display_icon：clean_path_candidate
            // 已能统一处理引号包裹 / 逗号索引 / 环境变量，避免二次解析破坏格式。
            let resolved_install_location = infer_install_location(
                &install_location,
                &display_icon_raw,
                &install_source,
                &uninstall_string,
                &quiet_uninstall_string,
            );

            let system_component = is_system_component(&name, &publisher);
            if system_component && !include_system {
                continue;
            }
            // 既没有卸载命令也没有安装目录的条目无法执行卸载，展示出来也没有意义。
            if uninstall_string.is_empty() && resolved_install_location.is_empty() {
                continue;
            }

            let kind = detect_kind(if quiet_uninstall_string.is_empty() {
                &uninstall_string
            } else {
                &quiet_uninstall_string
            });

            // EstimatedSize 单位是 KB，转成字节与前端 formatSize 对齐。
            let estimated_size = subkey
                .get_value::<u32, _>("EstimatedSize")
                .unwrap_or(0) as u64
                * 1024;

            apps.push(InstalledApp {
                registry_key: subkey_name,
                registry_hive: hive,
                is_wow64,
                name,
                publisher,
                version,
                install_location: resolved_install_location,
                uninstall_string,
                quiet_uninstall_string,
                kind,
                estimated_size,
                is_system_component: system_component,
                install_date,
                install_source,
                display_icon,
                comments,
                is_portable: false,
            });
        }
    }

    // 按名称排序，便于用户在长列表里定位；大小写不敏感。
    apps.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    InstalledAppsResult {
        apps,
        scanned_count,
    }
}

/// 校验安装目录是否安全可清理。返回 false 时调用方必须拒绝操作。
///
/// 根目录、Program Files 根目录、Windows 目录一律拒绝：
/// 这些位置的删除会破坏系统或其它程序，即使注册表声称属于目标软件。
pub fn is_safe_install_location(location: &str) -> bool {
    if location.is_empty() {
        return false;
    }
    let path = Path::new(location);
    if !path.is_absolute() {
        return false;
    }
    let lower = location.to_ascii_lowercase().replace('/', "\\");
    let dangerous = [
        "c:\\",
        "c:\\program files",
        "c:\\program files (x86)",
        "c:\\windows",
        "c:\\users",
        "c:\\programdata",
    ];
    !dangerous.iter().any(|item| lower.trim_end_matches('\\') == *item)
}
