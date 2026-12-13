// ============================================================================
// 弹窗拦截命令（PopupKiller 类能力的 Rust 独立实现）
//
// 设计原则：
// - 不注入 DLL、不装驱动，只用 EnumWindows 枚举顶层窗口 + WM_CLOSE 关闭，
//   这与 LightC 的轻量定位一致，也避免触发杀软告警。
// - 规则持久化在数据目录的 JSON 中，跟随便携版迁移。
// - 后台守护线程由 OnceLock 持有，start/stop 严格幂等。
// ============================================================================

use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

/// 匹配方式：包含 / 精确 / 前缀。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PopupMatchMode {
    Contains,
    Exact,
    Prefix,
}

/// 规则来源：手动添加 / 智能扫描生成。旧规则文件没有该字段，用 default 兼容。
fn default_rule_source() -> String {
    "manual".to_string()
}

/// 一条拦截规则：按窗口标题或类名匹配，命中后发送关闭消息。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PopupRule {
    pub id: String,
    /// 用户可读的规则名
    pub name: String,
    /// true = 按窗口标题匹配，false = 按窗口类名匹配
    pub by_title: bool,
    pub pattern: String,
    pub match_mode: PopupMatchMode,
    pub enabled: bool,
    /// "manual" | "auto"。auto 规则由智能扫描基于已安装软件生成。
    #[serde(default = "default_rule_source")]
    pub source: String,
    /// 自动规则专用：要求窗口标题除命中 pattern 外还必须含推广特征词。
    /// 这是防止"按软件名误关正常主窗口"的关键护栏。
    #[serde(default)]
    pub require_promo: bool,
}

/// 推广特征词。自动规则只在窗口标题同时含这些词时才命中，
/// 避免把用户主动打开的软件主窗口当成弹窗关掉。
const PROMO_KEYWORDS: &[&str] = &[
    "广告", "推广", "推荐", "资讯", "优惠", "活动", "热点", "新闻", "推送",
    "福利", "红包", "抽奖", "免费领", "每日精选", "内容推荐", "升级提醒", "弹窗",
    "advertisement", "promotion", "sponsored", "recommend", "popup",
];

/// 规则是否带有推广特征（大小写不敏感，中文 contains 天然生效）。
fn has_promo_keyword(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    PROMO_KEYWORDS.iter().any(|keyword| lower.contains(keyword))
}

/// 拦截记录。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PopupHit {
    /// Unix 毫秒时间戳
    pub time: u64,
    pub title: String,
    pub class_name: String,
    /// 命中的规则名
    pub rule_name: String,
    /// 关闭消息是否投递成功
    pub closed: bool,
}

/// 守护线程状态。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PopupBlockerStatus {
    pub running: bool,
    pub rule_count: usize,
    pub hit_count: usize,
    /// 轮询间隔（毫秒）
    pub interval_ms: u64,
}

/// 当前可见的顶层窗口，供“抓取窗口生成规则”用。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PopupWindow {
    pub title: String,
    pub class_name: String,
}

struct BlockerState {
    rules: Vec<PopupRule>,
    hits: Vec<PopupHit>,
}

// 全局状态：running 用原子量便于线程内快速判断；规则与命中记录用互斥锁保护。
static RUNNING: AtomicBool = AtomicBool::new(false);
static STATE: Mutex<Option<BlockerState>> = Mutex::new(None);

fn rules_file() -> std::path::PathBuf {
    crate::data_dir::get_data_dir().join("popup_blocker_rules.json")
}

fn load_rules_from_disk() -> Vec<PopupRule> {
    let path = rules_file();
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    serde_json::from_str(&text).unwrap_or_default()
}

fn save_rules_to_disk(rules: &[PopupRule]) -> Result<(), String> {
    let path = rules_file();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建数据目录失败: {}", e))?;
    }
    let text = serde_json::to_string_pretty(rules).map_err(|e| format!("序列化规则失败: {}", e))?;
    std::fs::write(&path, text).map_err(|e| format!("保存规则失败: {}", e))
}

fn ensure_state() {
    let mut guard = STATE.lock().unwrap();
    if guard.is_none() {
        *guard = Some(BlockerState {
            rules: load_rules_from_disk(),
            hits: Vec::new(),
        });
    }
}

fn match_text(mode: PopupMatchMode, pattern: &str, value: &str) -> bool {
    if pattern.is_empty() {
        return false;
    }
    match mode {
        PopupMatchMode::Exact => value == pattern,
        PopupMatchMode::Contains => value.contains(pattern),
        PopupMatchMode::Prefix => value.starts_with(pattern),
    }
}

/// 规则是否命中窗口。标题与类名二选一参与匹配。
fn rule_matches(rule: &PopupRule, title: &str, class_name: &str) -> bool {
    if !rule.enabled {
        return false;
    }
    let target = if rule.by_title { title } else { class_name };
    if !match_text(rule.match_mode, &rule.pattern, target) {
        return false;
    }
    // 自动规则护栏：仅匹配软件名还不够（正常主窗口也含软件名），
    // 必须标题里同时出现推广特征词才真正命中，避免误关用户正在用的程序。
    if rule.require_promo && !has_promo_keyword(title) {
        return false;
    }
    true
}

#[cfg(target_os = "windows")]
mod platform {
    use super::*;
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use winapi::shared::windef::HWND;
    use winapi::um::winuser::{
        EnumWindows, GetClassNameW, GetWindowTextLengthW, GetWindowTextW, IsWindowVisible,
        PostMessageW, WM_CLOSE,
    };

    fn to_wide(value: &str) -> Vec<u16> {
        std::ffi::OsStr::new(value).encode_wide().chain(std::iter::once(0)).collect()
    }

    fn from_wide(value: &[u16]) -> String {
        let end = value.iter().position(|&c| c == 0).unwrap_or(value.len());
        OsString::from_wide(&value[..end]).to_string_lossy().to_string()
    }

    /// 枚举所有可见且有标题的顶层窗口。回调只收集数据，不做关闭动作。
    pub fn list_windows() -> Vec<PopupWindow> {
        let mut result: Vec<PopupWindow> = Vec::new();
        unsafe extern "system" fn callback(hwnd: HWND, lparam: isize) -> i32 {
            if hwnd.is_null() || IsWindowVisible(hwnd) == 0 {
                return 1;
            }
            let length = GetWindowTextLengthW(hwnd);
            if length <= 0 {
                return 1;
            }
            let mut title = vec![0u16; (length as usize) + 1];
            GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32);
            let mut class = vec![0u16; 256];
            let class_len = GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32) as usize;
            let windows = &mut *(lparam as *mut Vec<PopupWindow>);
            windows.push(PopupWindow {
                title: from_wide(&title),
                class_name: from_wide(&class[..class_len.min(class.len())]),
            });
            1
        }
        // SAFETY: callback 只在枚举期间使用 lparam 指向的 Vec，生命周期完全覆盖。
        unsafe {
            EnumWindows(Some(callback), &mut result as *mut Vec<PopupWindow> as isize);
        }
        result
    }

    /// 对标题精确匹配的窗口发送关闭消息，供前端“关闭这个窗口”使用。
    /// 用 Finder 结构体通过 lparam 传入期望标题并回传命中的句柄。
    pub fn close_window_by_title(title: &str) -> bool {
        struct Finder {
            expected: Vec<u16>,
            found: Option<HWND>,
        }
        unsafe extern "system" fn callback(hwnd: HWND, lparam: isize) -> i32 {
            if IsWindowVisible(hwnd) == 0 {
                return 1;
            }
            let length = GetWindowTextLengthW(hwnd);
            if length <= 0 {
                return 1;
            }
            let mut title = vec![0u16; (length as usize) + 1];
            GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32);
            let finder = &mut *(lparam as *mut Finder);
            if title == finder.expected {
                finder.found = Some(hwnd);
                return 0; // 找到即停止枚举
            }
            1
        }
        let mut finder = Finder {
            expected: to_wide(title),
            found: None,
        };
        // SAFETY: callback 只在枚举期间使用 lparam 指向的 Finder，生命周期完全覆盖。
        unsafe {
            EnumWindows(Some(callback), &mut finder as *mut Finder as isize);
            if let Some(hwnd) = finder.found {
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
                true
            } else {
                false
            }
        }
    }

    /// 守护线程：周期枚举窗口，命中的规则发送 WM_CLOSE 并记录。
    pub fn spawn_guard(interval_ms: u64) {
        std::thread::spawn(move || {
            while RUNNING.load(Ordering::Relaxed) {
                let rules: Vec<PopupRule> = {
                    let guard = STATE.lock().unwrap();
                    guard.as_ref().map(|s| s.rules.clone()).unwrap_or_default()
                };

                let windows = list_windows();
                for window in &windows {
                    for rule in &rules {
                        if rule_matches(rule, &window.title, &window.class_name) {
                            // 重新枚举一遍拿到 hwnd 关闭；这里用标题精确匹配定位。
                            let closed = close_window_by_title(&window.title);
                            let hit = PopupHit {
                                time: std::time::SystemTime::now()
                                    .duration_since(std::time::UNIX_EPOCH)
                                    .map(|d| d.as_millis() as u64)
                                    .unwrap_or(0),
                                title: window.title.clone(),
                                class_name: window.class_name.clone(),
                                rule_name: rule.name.clone(),
                                closed,
                            };
                            let mut guard = STATE.lock().unwrap();
                            if let Some(state) = guard.as_mut() {
                                state.hits.push(hit);
                                if state.hits.len() > 200 {
                                    state.hits.remove(0);
                                }
                            }
                            break;
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(interval_ms));
            }
        });
    }
}

#[cfg(not(target_os = "windows"))]
mod platform {
    use super::*;
    pub fn list_windows() -> Vec<PopupWindow> { Vec::new() }
    pub fn close_window_by_title(_title: &str) -> bool { false }
    pub fn spawn_guard(_interval_ms: u64) {}
}

/// 统计每条规则名的命中次数，供前端展示"已拦截 N 次"。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PopupRuleHitCount {
    pub rule_name: String,
    pub count: usize,
}

/// 智能扫描：基于本机已安装软件生成候选拦截规则。
///
/// 设计要点：
/// - 每个软件生成一条"标题包含软件名"的自动规则，用户无需手动想关键词。
/// - 自动规则带 `require_promo=true` 护栏：只有标题同时含推广特征词才命中，
///   因此不会误关用户主动打开的软件主窗口。
/// - 生成结果不直接落盘，由前端合并进现有规则后统一保存，避免覆盖用户手动规则。
/// - 过滤掉名称过短（易误匹配）和系统组件。
#[tauri::command]
pub fn suggest_popup_rules() -> Vec<PopupRule> {
    let installed = crate::scanner::scan_installed_apps(false);
    let mut seen = std::collections::HashSet::new();
    let mut rules = Vec::new();
    for app in installed.apps {
        let name = app.name.trim();
        // 名称太短（如 "7z"）容易产生海量误匹配，跳过。
        if name.chars().count() < 3 {
            continue;
        }
        if !seen.insert(name.to_ascii_lowercase()) {
            continue;
        }
        rules.push(PopupRule {
            id: format!("auto-{}", name.to_ascii_lowercase()),
            name: name.to_string(),
            by_title: true,
            pattern: name.to_string(),
            match_mode: PopupMatchMode::Contains,
            enabled: true,
            source: "auto".to_string(),
            require_promo: true,
        });
    }
    rules
}

/// 按规则名聚合命中次数。
#[tauri::command]
pub fn get_popup_rule_hit_counts() -> Vec<PopupRuleHitCount> {
    let guard = STATE.lock().unwrap();
    let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    if let Some(state) = guard.as_ref() {
        for hit in &state.hits {
            *counts.entry(hit.rule_name.clone()).or_insert(0) += 1;
        }
    }
    let mut result: Vec<PopupRuleHitCount> = counts
        .into_iter()
        .map(|(rule_name, count)| PopupRuleHitCount { rule_name, count })
        .collect();
    result.sort_by(|a, b| b.count.cmp(&a.count));
    result
}

/// 列出当前可见窗口。
#[tauri::command]
pub fn list_popup_windows() -> Vec<PopupWindow> {
    platform::list_windows()
}

/// 列出全部规则。
#[tauri::command]
pub fn list_popup_rules() -> Vec<PopupRule> {
    ensure_state();
    let guard = STATE.lock().unwrap();
    guard.as_ref().map(|s| s.rules.clone()).unwrap_or_default()
}

/// 保存整套规则（前端增删后整体回传），同时落盘。
#[tauri::command]
pub fn save_popup_rules(rules: Vec<PopupRule>) -> Result<(), String> {
    save_rules_to_disk(&rules)?;
    ensure_state();
    let mut guard = STATE.lock().unwrap();
    if let Some(state) = guard.as_mut() {
        state.rules = rules;
    }
    Ok(())
}

/// 启动拦截守护线程，幂等。
#[tauri::command]
pub fn start_popup_blocker(interval_ms: Option<u64>) -> PopupBlockerStatus {
    ensure_state();
    let interval = interval_ms.unwrap_or(800).clamp(200, 5000);
    if !RUNNING.swap(true, Ordering::AcqRel) {
        platform::spawn_guard(interval);
    }
    let guard = STATE.lock().unwrap();
    PopupBlockerStatus {
        running: RUNNING.load(Ordering::Relaxed),
        rule_count: guard.as_ref().map(|s| s.rules.len()).unwrap_or(0),
        hit_count: guard.as_ref().map(|s| s.hits.len()).unwrap_or(0),
        interval_ms: interval,
    }
}

/// 停止拦截守护线程，幂等。
#[tauri::command]
pub fn stop_popup_blocker() -> PopupBlockerStatus {
    RUNNING.store(false, Ordering::Release);
    let guard = STATE.lock().unwrap();
    PopupBlockerStatus {
        running: false,
        rule_count: guard.as_ref().map(|s| s.rules.len()).unwrap_or(0),
        hit_count: guard.as_ref().map(|s| s.hits.len()).unwrap_or(0),
        interval_ms: 800,
    }
}

/// 读取当前状态与拦截记录。
#[tauri::command]
pub fn get_popup_blocker_status() -> PopupBlockerStatus {
    let guard = STATE.lock().unwrap();
    PopupBlockerStatus {
        running: RUNNING.load(Ordering::Relaxed),
        rule_count: guard.as_ref().map(|s| s.rules.len()).unwrap_or(0),
        hit_count: guard.as_ref().map(|s| s.hits.len()).unwrap_or(0),
        interval_ms: 800,
    }
}

/// 读取拦截记录（最近 200 条）。
#[tauri::command]
pub fn list_popup_hits() -> Vec<PopupHit> {
    let guard = STATE.lock().unwrap();
    guard.as_ref().map(|s| s.hits.clone()).unwrap_or_default()
}

/// 关闭指定标题的窗口（前端手动关闭用）。
#[tauri::command]
pub fn close_popup_window(title: String) -> bool {
    platform::close_window_by_title(&title)
}
