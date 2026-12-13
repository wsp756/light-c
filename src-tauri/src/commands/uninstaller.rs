// ============================================================================
// 软件卸载命令
//
// 补齐 light-c 在「已安装软件」域的三块缺口：调用官方卸载器、隔离区还原、
// 安装追踪。设计上刻意不搬 RID Uninstaller 的 GPL 依赖：RID 是 MIT 许可证，
// 但它的 ETW 安装追踪实现依赖额外 crate，本项目改用「安装前后快照对比」
// 的可验证方案，并在 UI 中如实说明这是启发式追踪，不是事件级精确追踪。
// ============================================================================

use crate::data_dir::get_data_dir;
use crate::scanner::{
    auto_scan_portable_apps_blocking, is_safe_install_location, scan_installed_apps,
    scan_portable_apps_blocking, InstalledApp, InstalledAppsResult, LeftoverScanResult,
    LeftoverScanner, PortableScanResult, UninstallerKind,
};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
#[cfg(target_os = "windows")]
use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ};
#[cfg(target_os = "windows")]
use winreg::RegKey;

/// 隔离区根目录名，放在 light-c 数据目录下，随便携版一起迁移。
const QUARANTINE_DIR: &str = "uninstaller_quarantine";
const SNAPSHOT_DIR: &str = "uninstaller_snapshots";

/// 卸载执行结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UninstallResult {
    /// 卸载器是否正常启动
    pub started: bool,
    /// 卸载器退出码；静默卸载成功通常为 0
    pub exit_code: Option<i32>,
    /// 实际执行的命令（脱敏后展示给用户确认）
    pub command: String,
    /// 提示信息（含能力边界说明）
    pub message: String,
}

/// 隔离区条目
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuarantineEntry {
    /// 批次 ID（时间戳）
    pub batch_id: String,
    /// 软件名称
    pub app_name: String,
    /// 原路径
    pub original_path: String,
    /// 隔离区内的路径
    pub quarantine_path: String,
    /// 条目类型：file / directory / registry
    pub entry_type: String,
}

/// 安装追踪快照
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstallSnapshot {
    pub app_name: String,
    pub created_at: i64,
    /// 安装目录下记录的相对路径列表
    pub paths: Vec<String>,
    /// 根路径，快照只在这个根下对比
    pub root: String,
}

/// 追踪对比结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TraceDiffResult {
    /// 安装后新增的路径
    pub added_paths: Vec<String>,
    /// 安装后消失的路径
    pub removed_paths: Vec<String>,
    /// 说明追踪方式是快照对比而非事件级追踪
    pub message: String,
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

fn quarantine_root() -> PathBuf {
    get_data_dir().join(QUARANTINE_DIR)
}

fn snapshot_root() -> PathBuf {
    get_data_dir().join(SNAPSHOT_DIR)
}

/// 扫描已安装软件。include_system 为 true 时包含系统组件。
#[tauri::command]
pub async fn scan_installed_software(
    include_system: Option<bool>,
) -> Result<InstalledAppsResult, String> {
    let include = include_system.unwrap_or(false);
    tokio::task::spawn_blocking(move || scan_installed_apps(include))
        .await
        .map_err(|error| format!("扫描已安装软件失败: {}", error))
}

/// 让用户选择一个「软件容器目录」（其下每个子目录是一个便携软件）。
#[tauri::command]
pub async fn pick_portable_folder(app: tauri::AppHandle) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let result = app
        .dialog()
        .file()
        .set_title("选择便携软件所在文件夹")
        .blocking_pick_folder();
    Ok(result.map(|p| p.to_string()))
}

/// 扫描便携软件：由用户指定容器目录，发现其中未登记注册表的绿色软件。
#[tauri::command]
pub async fn scan_portable_apps(root: String) -> Result<PortableScanResult, String> {
    tokio::task::spawn_blocking(move || scan_portable_apps_blocking(&root))
        .await
        .map_err(|error| format!("扫描便携软件失败: {}", error))?
}

/// 自动扫描便携软件：参考 BCU，自动遍历 Program Files、常见便携目录、
/// 已登记软件推断出的自定义仓库与固定盘符，不依赖注册表登记。
#[tauri::command]
pub async fn auto_scan_portable_apps(include_removable: Option<bool>) -> Result<PortableScanResult, String> {
    let include_removable = include_removable.unwrap_or(false);
    tokio::task::spawn_blocking(move || auto_scan_portable_apps_blocking(include_removable))
        .await
        .map_err(|error| format!("自动扫描便携软件失败: {}", error))?
}

/// 收集安装目录下的文件路径，用于快照对比。
///
/// 限制深度和数量：安装目录可能有几十万个文件，全量递归会让 UI 卡死。
/// 这里只记录相对路径，且最多 5000 条，超出部分忽略并在 message 中提示。
fn collect_paths(root: &Path) -> Vec<String> {
    fn walk(base: &Path, current: &Path, out: &mut Vec<String>, depth: u8) {
        if out.len() >= 5000 || depth > 6 {
            return;
        }
        let Ok(entries) = fs::read_dir(current) else {
            return;
        };
        for entry in entries.flatten() {
            if out.len() >= 5000 {
                return;
            }
            let path = entry.path();
            let Ok(relative) = path.strip_prefix(base) else {
                continue;
            };
            out.push(relative.to_string_lossy().replace('\\', "/"));
            if path.is_dir() {
                walk(base, &path, out, depth + 1);
            }
        }
    }

    let mut result = Vec::new();
    walk(root, root, &mut result, 0);
    result.sort();
    result
}

/// 安装前快照：记录目标目录当前的文件路径集合。
#[tauri::command]
pub async fn take_install_snapshot(
    app_name: String,
    root_path: String,
) -> Result<InstallSnapshot, String> {
    let root = PathBuf::from(&root_path);
    if !root.is_dir() {
        return Err(format!("目录不存在或不是文件夹: {}", root_path));
    }
    if !is_safe_install_location(&root_path) {
        return Err("该目录受保护，不允许创建追踪快照".to_string());
    }

    let paths = tokio::task::spawn_blocking(move || collect_paths(&root)).await
        .map_err(|error| format!("生成快照失败: {}", error))?;

    let snapshot = InstallSnapshot {
        app_name,
        created_at: now_millis(),
        paths,
        root: root_path,
    };

    // 快照落盘，供安装后对比。文件名用时间戳 + 名称哈希的简单组合，避免非法字符。
    // 闭包需要拥有数据，因此先克隆出落盘副本，原始 snapshot 留给调用方返回。
    let dir = snapshot_root();
    let snapshot_copy = snapshot.clone();
    tokio::task::spawn_blocking(move || -> Result<(), String> {
        fs::create_dir_all(&dir).map_err(|e| format!("创建快照目录失败: {}", e))?;
        let safe_name: String = snapshot_copy
            .app_name
            .chars()
            .map(|c| if c.is_alphanumeric() { c } else { '_' })
            .collect();
        let file = dir.join(format!("{}_{}.json", snapshot_copy.created_at, safe_name));
        let content = serde_json::to_string_pretty(&snapshot_copy)
            .map_err(|e| format!("序列化快照失败: {}", e))?;
        fs::write(file, content).map_err(|e| format!("写入快照失败: {}", e))
    })
    .await
    .map_err(|error| format!("保存快照任务失败: {}", error))??;

    Ok(snapshot)
}

/// 安装后对比：找出新增与消失的路径。
///
/// 能力边界：这是基于文件系统的快照差异，不是 ETW 事件级追踪。
/// 它无法捕获注册表改动，也无法识别安装过程中被覆盖后内容未变的文件。
#[tauri::command]
pub async fn diff_install_snapshot(snapshot: InstallSnapshot) -> Result<TraceDiffResult, String> {
    let root = PathBuf::from(&snapshot.root);
    if !root.is_dir() {
        return Err(format!("目录不存在或不是文件夹: {}", snapshot.root));
    }
    let current = tokio::task::spawn_blocking(move || collect_paths(&root)).await
        .map_err(|error| format!("生成对比快照失败: {}", error))?;

    let before: HashSet<&str> = snapshot.paths.iter().map(|item| item.as_str()).collect();
    let after: HashSet<&str> = current.iter().map(|item| item.as_str()).collect();

    let mut added: Vec<String> = after.difference(&before).map(|item| item.to_string()).collect();
    let mut removed: Vec<String> = before.difference(&after).map(|item| item.to_string()).collect();
    added.sort();
    removed.sort();

    Ok(TraceDiffResult {
        added_paths: added,
        removed_paths: removed,
        message: if snapshot.paths.len() >= 5000 || current.len() >= 5000 {
            "快照达到 5000 条上限，结果可能不完整".to_string()
        } else {
            "快照对比仅记录文件系统变化，不含注册表，也不等于事件级追踪".to_string()
        },
    })
}

/// 根据卸载器类型生成静默卸载命令。
///
/// 返回 (可执行程序, 参数列表)。注册表里的 UninstallString 常是
/// `"C:\path\uninstall.exe" /flag` 这种带引号的完整命令行，需要拆分。
fn build_uninstall_command(app: &InstalledApp) -> Result<(String, Vec<String>), String> {
    // 注册表提供的静默命令优先级最高：发布者已经写明了正确的静默参数。
    let raw = if app.quiet_uninstall_string.is_empty() {
        &app.uninstall_string
    } else {
        &app.quiet_uninstall_string
    };
    if raw.is_empty() {
        return Err("该软件没有提供卸载命令，可能无法卸载".to_string());
    }

    // 解析带引号路径：第一个引号对内的内容是可执行文件，其余是参数。
    let (program, existing_args) = split_command_line(raw);

    // 已经是静默命令时不再追加参数，避免参数冲突。
    let lower = raw.to_ascii_lowercase();
    if lower.contains("/qn") || lower.contains("/verysilent") || lower.contains("/silent") {
        return Ok((program, existing_args));
    }

    let extra: Vec<String> = match app.kind {
        UninstallerKind::Msi => {
            // MSI 卸载靠产品 GUID；msiexec /x 后跟原始命令里的 GUID，这里保留原有参数并追加 /qn。
            vec!["/qn".to_string(), "/norestart".to_string()]
        }
        UninstallerKind::InnoSetup => vec!["/VERYSILENT".to_string(), "/NORESTART".to_string()],
        UninstallerKind::Nsis => vec!["/S".to_string()],
        UninstallerKind::Other => Vec::new(),
    };

    let mut args = existing_args;
    args.extend(extra);
    Ok((program, args))
}

/// 拆分 Windows 命令行：支持引号包裹的路径和反斜杠转义。
fn split_command_line(raw: &str) -> (String, Vec<String>) {
    let mut chars = raw.trim().chars().peekable();
    let mut program = String::new();
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut is_program = true;

    while let Some(ch) = chars.next() {
        if ch == '"' {
            in_quotes = !in_quotes;
            continue;
        }
        if ch.is_whitespace() && !in_quotes {
            if is_program {
                program = std::mem::take(&mut current);
                is_program = false;
            } else if !current.is_empty() {
                args.push(std::mem::take(&mut current));
            }
            continue;
        }
        current.push(ch);
    }
    if is_program {
        program = current;
    } else if !current.is_empty() {
        args.push(current);
    }
    (program, args)
}

/// 调用官方卸载器。默认静默执行，并等待进程结束。
#[tauri::command]
pub async fn run_uninstaller(app: InstalledApp, silent: Option<bool>) -> Result<UninstallResult, String> {
    let use_silent = silent.unwrap_or(true);
    let (program, args) = if use_silent {
        build_uninstall_command(&app)?
    } else {
        let (program, args) = split_command_line(&app.uninstall_string);
        if program.is_empty() {
            return Err("该软件没有提供卸载命令".to_string());
        }
        (program, args)
    };

    // 对 MSI 类型补 msiexec 可执行程序：注册表里有时只写 `MsiExec.exe /I{GUID}`。
    if app.kind == UninstallerKind::Msi && program.to_ascii_lowercase().contains("msiexec") {
        // 保留原样，由系统 PATH 解析 msiexec。
    }

    let mut command = Command::new(&program);
    command.args(&args);
    // 不显示卸载器窗口（静默模式下）；卸载器多半是 GUI 程序， detachment 会让它正常退出。
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        if use_silent {
            command.creation_flags(CREATE_NO_WINDOW);
        }
    }

    let display_command = format!("{} {}", program, args.join(" "));
    let status = tokio::task::spawn_blocking(move || command.status())
        .await
        .map_err(|error| format!("卸载任务失败: {}", error))?
        .map_err(|error| format!("无法启动卸载器: {}", error))?;

    Ok(UninstallResult {
        started: true,
        exit_code: status.code(),
        command: display_command,
        message: if status.success() {
            "卸载器执行完成。建议再扫描一次残留。".to_string()
        } else {
            format!("卸载器退出码 {}，可能未完全卸载，建议检查残留。", status.code().unwrap_or(-1))
        },
    })
}

/// 卸载后扫描残留。复用现有 LeftoverScanner，再按软件名做启发式过滤。
///
/// 能力边界：现有扫描器是全局扫描，无法按软件精确归属。这里把名称
/// 相关的条目排在前面，其余条目也一并返回，由用户在界面上自行判断。
#[tauri::command]
pub async fn scan_residual(app_name: String) -> Result<LeftoverScanResult, String> {
    let name = app_name.clone();
    let mut result = tokio::task::spawn_blocking(move || LeftoverScanner::new().scan())
        .await
        .map_err(|error| format!("残留扫描失败: {}", error))?;

    // 名称命中的条目排前面，方便用户先处理最相关的项。
    let needle = name.to_ascii_lowercase();
    result.leftovers.sort_by_key(|entry| !entry.app_name.to_ascii_lowercase().contains(&needle));
    Ok(result)
}

/// 把文件/目录移入隔离区。返回移入的条目列表。
///
/// 只处理真实存在的路径，且拒绝系统根目录。移动失败的路径会记录在 errors 里，
/// 由调用方展示给用户，而不是静默跳过。
#[tauri::command]
pub async fn quarantine_paths(
    app_name: String,
    paths: Vec<String>,
) -> Result<Vec<QuarantineEntry>, String> {
    let batch_id = now_millis().to_string();
    let target_root = quarantine_root().join(&batch_id);
    let batch_for_entries = batch_id.clone();
    let result = tokio::task::spawn_blocking(move || -> Result<Vec<QuarantineEntry>, String> {
        fs::create_dir_all(&target_root).map_err(|e| format!("创建隔离区失败: {}", e))?;
        let mut entries = Vec::new();

        for path in &paths {
            let source = PathBuf::from(path);
            if !source.exists() {
                continue;
            }
            // 安全护栏：拒绝系统根目录与 Apps 根目录，避免把整个用户目录移走。
            let normalized = path.replace('/', "\\").to_ascii_lowercase();
            let lower_trimmed = normalized.trim_end_matches('\\');
            if matches!(
                lower_trimmed,
                "c:\\" | "c:\\users" | "c:\\program files" | "c:\\program files (x86)" | "c:\\windows"
            ) {
                continue;
            }

            let file_name = source
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_else(|| "item".to_string());
            let destination = target_root.join(&file_name);
            // 同名冲突时追加序号，避免覆盖前一批隔离内容。
            let destination = unique_path(&destination);
            fs::rename(&source, &destination).map_err(|error| {
                format!("移动 {} 失败: {}", source.display(), error)
            })?;

            let entry_type = if source.is_dir() {
                "directory"
            } else {
                "file"
            };
            entries.push(QuarantineEntry {
                batch_id: batch_for_entries.clone(),
                app_name: app_name.clone(),
                original_path: path.clone(),
                quarantine_path: destination.to_string_lossy().to_string(),
                entry_type: entry_type.to_string(),
            });
        }
        Ok(entries)
    })
    .await
    .map_err(|error| format!("隔离任务失败: {}", error))??;

    // 把本批次清单落盘，供还原和清空使用。
    let manifest_path = quarantine_root().join(&batch_id).join("manifest.json");
    let manifest = serde_json::to_string_pretty(&result)
        .map_err(|error| format!("序列化隔离清单失败: {}", error))?;
    fs::write(manifest_path, manifest).map_err(|error| format!("写入隔离清单失败: {}", error))?;

    Ok(result)
}

/// 冲突路径去重：在文件名前追加递增序号。
fn unique_path(path: &Path) -> PathBuf {
    if !path.exists() {
        return path.to_path_buf();
    }
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let extension = path.extension().map(|ext| ext.to_string_lossy().to_string());
    for index in 1..1000 {
        let name = match &extension {
            Some(ext) => format!("{}_{}.{}", stem, index, ext),
            None => format!("{}_{}", stem, index),
        };
        let candidate = parent.join(name);
        if !candidate.exists() {
            return candidate;
        }
    }
    // 极端情况下退化为带时间戳的名字，避免无限循环。
    parent.join(format!("{}_{}", stem, now_millis()))
}

/// 列出所有隔离批次
#[tauri::command]
pub async fn list_quarantine() -> Result<Vec<QuarantineEntry>, String> {
    tokio::task::spawn_blocking(|| -> Result<Vec<QuarantineEntry>, String> {
        let root = quarantine_root();
        if !root.exists() {
            return Ok(Vec::new());
        }
        let mut all = Vec::new();
        for batch in fs::read_dir(&root).map_err(|e| format!("读取隔离区失败: {}", e))?.flatten() {
            let manifest = batch.path().join("manifest.json");
            if !manifest.is_file() {
                continue;
            }
            let content = fs::read_to_string(&manifest)
                .map_err(|e| format!("读取隔离清单失败: {}", e))?;
            let entries: Vec<QuarantineEntry> = serde_json::from_str(&content)
                .map_err(|e| format!("解析隔离清单失败: {}", e))?;
            all.extend(entries);
        }
        all.sort_by(|a, b| b.batch_id.cmp(&a.batch_id));
        Ok(all)
    })
    .await
    .map_err(|error| format!("读取隔离区任务失败: {}", error))?
}

/// 还原一个隔离批次：把该批次所有条目移回原路径。
#[tauri::command]
pub async fn restore_quarantine_batch(batch_id: String) -> Result<usize, String> {
    tokio::task::spawn_blocking(move || -> Result<usize, String> {
        let batch_dir = quarantine_root().join(&batch_id);
        let manifest = batch_dir.join("manifest.json");
        if !manifest.is_file() {
            return Err("隔离批次不存在".to_string());
        }
        let content = fs::read_to_string(&manifest)
            .map_err(|e| format!("读取隔离清单失败: {}", e))?;
        let entries: Vec<QuarantineEntry> = serde_json::from_str(&content)
            .map_err(|e| format!("解析隔离清单失败: {}", e))?;

        let mut restored = 0;
        for entry in entries {
            let source = PathBuf::from(&entry.quarantine_path);
            let destination = PathBuf::from(&entry.original_path);
            if !source.exists() {
                continue;
            }
            // 原路径的父目录可能已被卸载器删除，还原时重建它。
            if let Some(parent) = destination.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("重建原目录失败: {}", e))?;
            }
            fs::rename(&source, &destination)
                .map_err(|e| format!("还原 {} 失败: {}", entry.original_path, e))?;
            restored += 1;
        }
        // 还原成功后删除批次目录，避免重复还原时报错。
        fs::remove_dir_all(&batch_dir)
            .map_err(|e| format!("清理隔离批次失败: {}", e))?;
        Ok(restored)
    })
    .await
    .map_err(|error| format!("还原任务失败: {}", error))?
}

/// 永久清空一个隔离批次。这是不可撤销操作，前端必须二次确认后再调用。
#[tauri::command]
pub async fn empty_quarantine_batch(batch_id: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || -> Result<(), String> {
        let batch_dir = quarantine_root().join(&batch_id);
        if !batch_dir.exists() {
            return Ok(());
        }
        fs::remove_dir_all(&batch_dir)
            .map_err(|e| format!("清空隔离批次失败: {}", e))
    })
    .await
    .map_err(|error| format!("清空任务失败: {}", error))?
}

// ============================================================================
// 强力卸载（腾讯管家式：官方卸载器 + 残留永久清除）
//
// 流程：先跑软件自带卸载器 → 扫描与该软件名称相关的注册表项、用户目录、
// 临时文件 → 用户逐项确认 → 永久删除（不进隔离区、不保留）。
//
// 安全边界（比"按名字删"更严）：
// 1. 删除前对前端回传的每条路径重新做匹配校验，不接受任意路径；
// 2. 系统根目录、用户目录本身、LightC 自己的数据目录永远拒绝；
// 3. 泛化词（microsoft / software / system …）不参与名称匹配，避免误伤；
// 4. 这是启发式扫描，不承诺"绝对无残留"——UI 会如实说明。
// ============================================================================

/// 强力卸载扫描到的单个目标。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForceUninstallTarget {
    /// 注册表路径（HKCU\... / HKLM\...）或文件/目录绝对路径
    pub path: String,
    /// registry / directory / file
    pub kind: String,
    /// 命中原因，便于用户逐项判断
    pub reason: String,
    /// 文件或目录的估算字节数，注册表项为 0
    pub size: u64,
}

/// 强力卸载扫描结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForceUninstallScan {
    pub app_name: String,
    pub targets: Vec<ForceUninstallTarget>,
    pub registry_count: usize,
    pub file_count: usize,
    pub total_size: u64,
    /// 能力边界说明
    pub warning: String,
}

/// 强力卸载执行结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForceUninstallResult {
    pub official_started: bool,
    pub official_message: String,
    pub deleted_paths: Vec<String>,
    pub deleted_registry: Vec<String>,
    pub failed_paths: Vec<String>,
    pub failed_registry: Vec<String>,
    pub message: String,
}

/// 泛化词不参与路径匹配：这些词命中率太高，会把无关软件的系统共享目录算进来。
const GENERIC_TOKENS: &[&str] = &[
    "microsoft", "windows", "software", "application", "applications",
    "program", "package", "studio", "system", "setup", "install", "installer",
    "update", "common", "shared", "client", "service", "services", "tools", "tool",
    "documents", "downloads", "desktop", "pictures", "music", "videos",
    "appdata", "local", "roaming", "cache", "temp", "data",
];

/// 从软件名和发布者中提取可用于路径匹配的有效片段（排除泛化词）。
/// 英文片段要求长度≥3，避免 "ab"、"of" 这类短词误匹配无关目录；
/// 中文片段允许长度≥2（"微信"、"QQ"、"酷狗" 等中文软件名多为两字），
/// 否则便携软件的关联用户数据会完全匹配不到。
fn name_tokens(app: &InstalledApp) -> Vec<String> {
    let mut tokens = Vec::new();
    for raw in [&app.name, &app.publisher] {
        for part in raw.to_ascii_lowercase().split(|c: char| !c.is_alphanumeric()) {
            if part.is_empty() || GENERIC_TOKENS.contains(&part) {
                continue;
            }
            let has_cjk = part.chars().any(|c| !c.is_ascii());
            let min_len = if has_cjk { 2 } else { 3 };
            if part.chars().count() >= min_len {
                tokens.push(part.to_string());
            }
        }
    }
    tokens.sort();
    tokens.dedup();
    tokens
}

fn matches_tokens(name: &str, tokens: &[String]) -> bool {
    let lower = name.to_ascii_lowercase();
    tokens.iter().any(|token| lower.contains(token))
}

/// 系统根目录 / 用户根目录 / 本程序数据目录一律拒绝删除。
fn is_forbidden_delete_path(path: &Path) -> bool {
    let lower = path.to_string_lossy().replace('/', "\\").to_ascii_lowercase();
    let trimmed = lower.trim_end_matches('\\').to_string();
    if matches!(
        trimmed.as_str(),
        "c:\\" | "c:\\users" | "c:\\windows" | "c:\\program files" | "c:\\program files (x86)" | "c:\\programdata"
    ) {
        return true;
    }
    // 直接拦住用户目录本身（C:\Users\Administrator），而不只是 C:\Users。
    if let Some(home) = dirs::home_dir() {
        let home_lower = home.to_string_lossy().replace('/', "\\").to_ascii_lowercase();
        let home_trimmed = home_lower.trim_end_matches('\\');
        if trimmed == home_trimmed {
            return true;
        }
    }
    // 绝不允许误删本程序自己的隔离区 / 快照 / 配置数据。
    let data = get_data_dir().to_string_lossy().replace('/', "\\").to_ascii_lowercase();
    let data_trimmed = data.trim_end_matches('\\');
    trimmed == data_trimmed || trimmed.starts_with(&format!("{}\\", data_trimmed))
}

/// 估算目录大小；限制文件数与深度，避免强力扫描卡住 UI。
fn path_size(path: &Path) -> u64 {
    fn walk(dir: &Path, total: &mut u64, count: &mut usize, depth: u8) {
        if *count > 20000 || depth > 4 {
            return;
        }
        let Ok(entries) = fs::read_dir(dir) else { return; };
        for entry in entries.flatten() {
            if *count > 20000 {
                return;
            }
            *count += 1;
            let path = entry.path();
            if let Ok(meta) = entry.metadata() {
                if meta.is_file() {
                    *total += meta.len();
                } else if meta.is_dir() {
                    walk(&path, total, count, depth + 1);
                }
            }
        }
    }

    let mut total = 0;
    let mut count = 0;
    if path.is_dir() {
        walk(path, &mut total, &mut count, 0);
    } else if let Ok(meta) = fs::metadata(path) {
        total = meta.len();
    }
    total
}

#[cfg(target_os = "windows")]
fn reg_key_exists(root: &str, subpath: &str) -> bool {
    let hive = match root {
        "HKCU" => HKEY_CURRENT_USER,
        "HKLM" => HKEY_LOCAL_MACHINE,
        _ => return false,
    };
    RegKey::predef(hive)
        .open_subkey_with_flags(subpath, KEY_READ)
        .is_ok()
}

/// 该软件在注册表中的标准卸载项（按注册表键精确定位，不靠名称猜测）。
#[cfg(target_os = "windows")]
fn uninstall_registry_paths(app: &InstalledApp) -> Vec<String> {
    // 便携软件没有注册表卸载项；registry_key 是 "portable:<路径>" 标记，不能当真实键名。
    if app.registry_key.is_empty() || app.is_portable {
        return Vec::new();
    }
    let hive = if app.registry_hive == 1 { "HKCU" } else { "HKLM" };
    let mut candidates = vec![format!(
        r"{}\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\{}",
        hive, app.registry_key
    )];
    if app.is_wow64 || hive == "HKCU" {
        candidates.push(format!(
            r"{}\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\{}",
            hive, app.registry_key
        ));
    }
    // 这里只生成候选，不做存在性过滤：官方卸载器跑完后键可能已被删，
    // 但「这个键属于该软件」这一事实不能丢，否则二次校验会把它挡掉。
    candidates
}

#[cfg(not(target_os = "windows"))]
fn uninstall_registry_paths(_app: &InstalledApp) -> Vec<String> {
    Vec::new()
}

#[cfg(not(target_os = "windows"))]
fn reg_key_exists(_root: &str, _subpath: &str) -> bool {
    false
}

/// 扫描 HKCU/HKLM\Software 下一级与软件名匹配的注册项。
#[cfg(target_os = "windows")]
fn name_matched_registry_paths(tokens: &[String]) -> Vec<String> {
    let roots = [
        (HKEY_CURRENT_USER, "HKCU", "Software"),
        (HKEY_LOCAL_MACHINE, "HKLM", "SOFTWARE"),
    ];
    let mut paths = Vec::new();
    for (hive, label, base) in roots {
        let Ok(key) = RegKey::predef(hive).open_subkey_with_flags(base, KEY_READ) else {
            continue;
        };
        for name in key.enum_keys().filter_map(Result::ok) {
            if matches_tokens(&name, tokens) {
                paths.push(format!("{}\\{}\\{}", label, base, name));
            }
        }
    }
    paths
}

#[cfg(not(target_os = "windows"))]
fn name_matched_registry_paths(_tokens: &[String]) -> Vec<String> {
    Vec::new()
}

/// 收集可能藏有该软件残留的一级目录根：用户目录、AppData、ProgramData、临时目录。
fn residue_scan_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(home) = dirs::home_dir() {
        roots.push(home.clone());
        roots.push(home.join("AppData").join("Local"));
        roots.push(home.join("AppData").join("Roaming"));
        roots.push(home.join("AppData").join("LocalLow"));
        roots.push(home.join("AppData").join("Local").join("Temp"));
    }
    if let Some(local) = dirs::data_local_dir() {
        roots.push(local);
    }
    if let Some(roaming) = dirs::data_dir() {
        roots.push(roaming);
    }
    roots.push(PathBuf::from(r"C:\ProgramData"));
    roots.push(PathBuf::from(r"C:\Windows\Temp"));
    if let Ok(temp) = std::env::var("TEMP") {
        if !temp.is_empty() {
            roots.push(PathBuf::from(temp));
        }
    }
    roots
}

/// 扫描目标（阻塞线程池内执行）：注册表 + 文件残留。
fn scan_force_targets_blocking(app: &InstalledApp) -> Result<ForceUninstallScan, String> {
    let tokens = name_tokens(app);
    let mut targets: Vec<ForceUninstallTarget> = Vec::new();

    for path in uninstall_registry_paths(app) {
        let (root, subpath) = path.split_once('\\').unwrap_or(("", ""));
        if !reg_key_exists(root, subpath) {
            continue;
        }
        targets.push(ForceUninstallTarget {
            path,
            kind: "registry".to_string(),
            reason: "该软件在注册表中的卸载登记项".to_string(),
            size: 0,
        });
    }
    for path in name_matched_registry_paths(&tokens) {
        targets.push(ForceUninstallTarget {
            path,
            kind: "registry".to_string(),
            reason: "注册表软件项名称与该程序匹配".to_string(),
            size: 0,
        });
    }

    // 安装目录本身是最高置信度目标，单独加入（不依赖名称匹配）。
    if is_safe_install_location(&app.install_location) {
        let path = PathBuf::from(&app.install_location);
        if path.is_dir() {
            targets.push(ForceUninstallTarget {
                path: path.to_string_lossy().to_string(),
                kind: "directory".to_string(),
                reason: if app.is_portable {
                    "便携软件程序目录".to_string()
                } else {
                    "注册表登记的安装目录".to_string()
                },
                size: path_size(&path),
            });
        }
    }

    // 用户目录 / AppData / ProgramData / 临时目录：只看一级条目，避免全盘递归。
    for root in residue_scan_roots() {
        let Ok(entries) = fs::read_dir(&root) else { continue; };
        for entry in entries.flatten() {
            let path = entry.path();
            if is_forbidden_delete_path(&path) {
                continue;
            }
            let leaf = entry.file_name().to_string_lossy().to_string();
            if !matches_tokens(&leaf, &tokens) {
                continue;
            }
            let kind = if path.is_dir() { "directory" } else { "file" };
            let reason = if root.to_string_lossy().to_ascii_lowercase().contains("temp") {
                "临时目录中与该程序名称相关的残留"
            } else {
                "用户/共享目录中与该程序名称相关的残留"
            };
            targets.push(ForceUninstallTarget {
                path: path.to_string_lossy().to_string(),
                kind: kind.to_string(),
                reason: reason.to_string(),
                size: path_size(&path),
            });
        }
    }

    // 同一路径可能从多个根扫到，按路径去重（Windows 路径大小写不敏感）。
    let mut seen = HashSet::new();
    targets.retain(|target| seen.insert(target.path.to_ascii_lowercase()));
    targets.sort_by(|a, b| {
        let order = |kind: &str| match kind { "registry" => 0, "directory" => 1, _ => 2 };
        order(&a.kind).cmp(&order(&b.kind)).then(b.size.cmp(&a.size))
    });

    let registry_count = targets.iter().filter(|t| t.kind == "registry").count();
    let file_count = targets.len() - registry_count;
    let total_size = targets.iter().map(|t| t.size).sum();

    Ok(ForceUninstallScan {
        app_name: app.name.clone(),
        targets,
        registry_count,
        file_count,
        total_size,
        warning: "强力卸载是启发式扫描：只删除名称明确相关的项目和官方卸载器登记的卸载项，不保证清除所有隐藏痕迹。删除不可撤销，请逐项核对。".to_string(),
    })
}

/// 扫描强力卸载候选（前端在确认前展示，用户可取消勾选）。
#[tauri::command]
pub async fn scan_force_uninstall_targets(app: InstalledApp) -> Result<ForceUninstallScan, String> {
    tokio::task::spawn_blocking(move || scan_force_targets_blocking(&app))
        .await
        .map_err(|error| format!("扫描任务失败: {}", error))?
}

/// 删除注册表项。路径形如 HKCU\Software\XXX，root 只允许 HKCU / HKLM。
#[cfg(target_os = "windows")]
fn delete_registry_path(path: &str) -> Result<(), String> {
    let (root, subpath) = path.split_once('\\').ok_or_else(|| "注册表路径格式错误".to_string())?;
    let hive = match root {
        "HKCU" => HKEY_CURRENT_USER,
        "HKLM" => HKEY_LOCAL_MACHINE,
        _ => return Err("不支持的注册表根键".to_string()),
    };
    if subpath.is_empty() || subpath.len() < 4 {
        return Err("拒绝删除过短的注册表路径".to_string());
    }
    RegKey::predef(hive)
        .delete_subkey_all(subpath)
        .map_err(|error| format!("删除注册表项失败: {}", error))
}

#[cfg(not(target_os = "windows"))]
fn delete_registry_path(_path: &str) -> Result<(), String> {
    Err("此功能仅支持 Windows".to_string())
}

/// 删除文件/目录，占用时短暂重试 3 次。
fn remove_path_with_retry(path: &Path) -> io::Result<()> {
    let mut last = None;
    for _ in 0..3 {
        let result = if path.is_dir() {
            fs::remove_dir_all(path)
        } else {
            fs::remove_file(path)
        };
        match result {
            Ok(()) => return Ok(()),
            Err(error) => {
                last = Some(error);
                std::thread::sleep(Duration::from_millis(120));
            }
        }
    }
    Err(last.unwrap_or_else(|| io::Error::new(io::ErrorKind::Other, "未知错误")))
}

/// 前端回传的路径二次校验：只接受安装目录子树、或一级名称命中 token 的路径。
fn file_target_is_allowed(path: &str, app: &InstalledApp, tokens: &[String]) -> bool {
    let target = PathBuf::from(path);
    if is_forbidden_delete_path(&target) {
        return false;
    }
    let normalized = path.replace('/', "\\").to_ascii_lowercase();
    let normalized = normalized.trim_end_matches('\\').to_string();
    let install = app.install_location.replace('/', "\\").to_ascii_lowercase();
    let install = install.trim_end_matches('\\').to_string();
    if !install.is_empty()
        && (normalized == install || normalized.starts_with(&format!("{}\\", install)))
    {
        return true;
    }
    let leaf = target
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default();
    matches_tokens(&leaf, tokens)
}

/// 注册表路径二次校验：官方卸载项精确匹配，其余要求末级名称命中 token。
fn registry_target_is_allowed(
    path: &str,
    tokens: &[String],
    official: &HashSet<String>,
) -> bool {
    if official.contains(path) {
        return true;
    }
    let (root, subpath) = match path.split_once('\\') {
        Some(parts) => parts,
        None => return false,
    };
    if !matches!(root, "HKCU" | "HKLM") || subpath.len() < 4 {
        return false;
    }
    let leaf = subpath.rsplit('\\').next().unwrap_or("");
    // HKCU\Software\XXX 这种两级路径也要能删，所以末级命中即可。
    matches_tokens(leaf, tokens)
}

/// 强力卸载：先调用官方卸载器，再永久删除用户确认过的残留（不进隔离区）。
#[tauri::command]
pub async fn force_uninstall(
    app: InstalledApp,
    paths: Vec<String>,
    registry_paths: Vec<String>,
) -> Result<ForceUninstallResult, String> {
    let tokens = name_tokens(&app);
    let official: HashSet<String> = uninstall_registry_paths(&app).into_iter().collect();

    // 第一步：官方卸载器。便携软件没有卸载器，跳过并如实标注；
    // 普通软件没有卸载命令时仍继续清理残留，同样如实标注。
    let uninstall = if app.is_portable {
        UninstallResult {
            started: false,
            exit_code: None,
            command: String::new(),
            message: "便携软件无官方卸载器，直接删除程序目录及关联数据。".to_string(),
        }
    } else {
        match run_uninstaller(app.clone(), Some(true)).await {
            Ok(result) => result,
            Err(message) => UninstallResult {
                started: false,
                exit_code: None,
                command: String::new(),
                message,
            },
        }
    };

    let mut deleted_registry = Vec::new();
    let mut failed_registry = Vec::new();
    for path in registry_paths {
        if !registry_target_is_allowed(&path, &tokens, &official) {
            failed_registry.push(format!("{}（安全校验未通过，已跳过）", path));
            continue;
        }
        let (root, subpath) = path.split_once('\\').unwrap_or(("", ""));
        // 官方卸载器已经删掉的键不必再报失败，视为清理完成。
        if !reg_key_exists(root, subpath) {
            continue;
        }
        match delete_registry_path(&path) {
            Ok(()) => deleted_registry.push(path),
            Err(error) => failed_registry.push(format!("{}（{}）", path, error)),
        }
    }

    let mut deleted_paths = Vec::new();
    let mut failed_paths = Vec::new();
    for path in paths {
        if !file_target_is_allowed(&path, &app, &tokens) {
            failed_paths.push(format!("{}（安全校验未通过，已跳过）", path));
            continue;
        }
        let target = PathBuf::from(&path);
        if !target.exists() {
            continue;
        }
        match remove_path_with_retry(&target) {
            Ok(()) => deleted_paths.push(path),
            Err(error) => failed_paths.push(format!("{}（{}）", path, error)),
        }
    }

    let message = format!(
        "官方卸载器：{}。已永久删除 {} 个文件/目录、{} 个注册表项；失败 {} 项。",
        uninstall.message,
        deleted_paths.len(),
        deleted_registry.len(),
        failed_paths.len() + failed_registry.len(),
    );

    Ok(ForceUninstallResult {
        official_started: uninstall.started,
        official_message: uninstall.message,
        deleted_paths,
        deleted_registry,
        failed_paths,
        failed_registry,
        message,
    })
}
