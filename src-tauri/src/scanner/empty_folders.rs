// ============================================================================
// 空文件夹扫描器
//
// 扫描用户常用目录（桌面/文档/下载/图片/音乐/视频）与临时目录下的空文件夹。
// 与垃圾文件扫描刻意分离：空目录没有文件大小，删除时的安全口径也不同 ——
// 删除前会重新确认目录仍然为空且位于允许范围内，并使用 remove_dir（而非
// remove_dir_all），即使扫描后有程序往里写了文件也不会误删内容。
// ============================================================================

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;
use walkdir::WalkDir;

/// 单个空文件夹条目
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmptyFolderEntry {
    /// 完整路径
    pub path: String,
    /// 目录名
    pub name: String,
}

/// 空文件夹扫描结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmptyFolderScanResult {
    pub folders: Vec<EmptyFolderEntry>,
    /// 实际扫描的根目录（展示给用户，便于理解覆盖范围）
    pub roots: Vec<String>,
    pub scan_duration_ms: u64,
}

/// 空文件夹删除结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmptyFolderDeleteResult {
    pub deleted: Vec<String>,
    pub failed: Vec<EmptyFolderDeleteError>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmptyFolderDeleteError {
    pub path: String,
    pub reason: String,
}

/// 空文件夹扫描的最大递归深度。过深会让一次扫描扫遍整个用户盘，收益很低。
const MAX_SCAN_DEPTH: usize = 8;

/// 这些目录名即使位于用户目录下也不扫描：应用依赖它们存在，或里面是程序数据。
const SKIP_DIR_NAMES: &[&str] = &[
    "appdata",          // 应用配置，很多空目录是程序刻意保留的
    "node_modules",     // 依赖目录
    ".git",             // 版本库元数据
    ".svn",
    ".hg",
    "$recycle.bin",
    "system volume information",
];

/// 规范化字符串：统一分隔符与大小写，便于前缀/名单比较。
fn normalized(path: &Path) -> String {
    path.to_string_lossy().replace('/', "\\").to_ascii_lowercase()
}

/// 路径是否落在用户主目录下（防止通过环境变量注入扫描系统目录）。
fn is_under_home(path: &Path) -> bool {
    let Ok(home) = std::env::var("USERPROFILE") else {
        return false;
    };
    let home = PathBuf::from(home);
    let Ok(canonical) = path.canonicalize() else {
        return normalized(path).starts_with(&normalized(&home));
    };
    canonical.starts_with(home)
}

/// 默认扫描根目录：只取用户明确的数据目录与临时目录，不扫描整个用户主目录，
/// 避免把应用刻意保留的空目录（AppData 下）也列入清理清单。
fn default_scan_roots() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();

    if let Ok(home) = std::env::var("USERPROFILE") {
        let home = PathBuf::from(home);
        for name in [
            "Desktop",
            "Documents",
            "Downloads",
            "Pictures",
            "Music",
            "Videos",
        ] {
            let candidate = home.join(name);
            if candidate.is_dir() {
                roots.push(candidate);
            }
        }
    }

    for key in ["TEMP", "TMP"] {
        if let Ok(value) = std::env::var(key) {
            let candidate = PathBuf::from(value);
            if candidate.is_dir() {
                roots.push(candidate);
            }
        }
    }

    // 去重（TEMP 与 TMP 常指向同一目录）。
    roots.sort();
    roots.dedup();
    roots
}

/// 判断一个目录是否允许出现在清理清单中。
fn is_scan_candidate(path: &Path, roots: &[PathBuf]) -> bool {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if name.is_empty() || SKIP_DIR_NAMES.contains(&name.as_str()) {
        return false;
    }

    // 不能是某个扫描根本身 —— 删掉根目录会波及用户数据。
    let norm = normalized(path);
    if roots.iter().any(|root| normalized(root) == norm) {
        return false;
    }

    // 只处理用户主目录或临时目录下的路径。
    if !is_under_home(path) && !is_temp_path(path) {
        return false;
    }

    // 跳过隐藏目录与系统目录：这些通常是程序或系统维护用的。
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
        const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if let Ok(meta) = fs::symlink_metadata(path) {
            let attrs = meta.file_attributes();
            if attrs & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM | FILE_ATTRIBUTE_REPARSE_POINT)
                != 0
            {
                return false;
            }
        }
    }

    true
}

fn is_temp_path(path: &Path) -> bool {
    let norm = normalized(path);
    ["temp", "tmp"].iter().any(|key| {
        std::env::var(key)
            .map(|value| normalized(&PathBuf::from(value)))
            .map(|root| norm.starts_with(&root))
            .unwrap_or(false)
    })
}

/// 目录是否为空：read_dir 没有任何条目才算空（隐藏文件也算条目）。
fn is_empty_dir(path: &Path) -> bool {
    match fs::read_dir(path) {
        Ok(mut entries) => entries.next().is_none(),
        Err(_) => false,
    }
}

/// 扫描空文件夹。
pub fn scan_empty_folders() -> EmptyFolderScanResult {
    let started = Instant::now();
    let roots = default_scan_roots();
    let mut folders = Vec::new();

    for root in &roots {
        let walker = WalkDir::new(root)
            .max_depth(MAX_SCAN_DEPTH)
            .follow_links(false)
            .into_iter()
            .filter_entry(|entry| {
                // 根目录本身不参与 is_scan_candidate（它不在清理清单里），
                // 但仍要让它进入遍历；其余目录按规则过滤。
                entry.path() == root || is_scan_candidate(entry.path(), &roots)
            });

        for entry in walker.filter_map(|item| item.ok()) {
            let path = entry.path();
            if !entry.file_type().is_dir() || path == root {
                continue;
            }
            if !is_scan_candidate(path, &roots) {
                continue;
            }
            if is_empty_dir(path) {
                folders.push(EmptyFolderEntry {
                    path: path.to_string_lossy().to_string(),
                    name: path
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_default(),
                });
            }
        }
    }

    // 按路径长度倒序：层级深的排在前面，删除时由深到浅，避免父目录因含空子目录而不能删。
    folders.sort_by(|a, b| b.path.len().cmp(&a.path.len()).then_with(|| a.path.cmp(&b.path)));

    EmptyFolderScanResult {
        roots: roots
            .iter()
            .map(|p| p.to_string_lossy().to_string())
            .collect(),
        folders,
        scan_duration_ms: started.elapsed().as_millis() as u64,
    }
}

/// 删除空文件夹：逐项重新校验，确认仍然为空且位于允许范围后，用 remove_dir 删除。
/// 即便扫描后目录里又出现了文件，remove_dir 也会失败，不会连带删除其中的内容。
pub fn delete_empty_folders(paths: Vec<String>) -> EmptyFolderDeleteResult {
    let roots = default_scan_roots();
    let mut deleted = Vec::new();
    let mut failed = Vec::new();

    let mut unique: Vec<String> = Vec::new();
    for path in paths {
        let key = normalized(Path::new(&path));
        if !unique.iter().any(|p| normalized(Path::new(p)) == key) {
            unique.push(path);
        }
    }

    for path in unique {
        let target = PathBuf::from(&path);
        if !is_scan_candidate(&target, &roots) {
            failed.push(EmptyFolderDeleteError {
                path,
                reason: "目录不在允许清理的范围内".to_string(),
            });
            continue;
        }
        if !target.is_dir() {
            failed.push(EmptyFolderDeleteError {
                path,
                reason: "目录不存在或不是文件夹".to_string(),
            });
            continue;
        }
        if !is_empty_dir(&target) {
            failed.push(EmptyFolderDeleteError {
                path,
                reason: "目录已不为空，已跳过".to_string(),
            });
            continue;
        }
        match fs::remove_dir(&target) {
            Ok(()) => deleted.push(path),
            Err(error) => failed.push(EmptyFolderDeleteError {
                path,
                reason: format!("删除失败: {}", error),
            }),
        }
    }

    EmptyFolderDeleteResult { deleted, failed }
}
