// ============================================================================
// 系统托盘内存监控
//
// 设计原则：
// - 托盘图标直接绘制物理内存占用百分比，颜色随占用率变化，不依赖图片资源。
// - 左键单击 = 弹出悬浮「内存加速面板」（tray-popup 窗口，列出可勾选进程）；
//   双击 = 一键清理内存；右键菜单 = 显示主窗口/清理/退出。
//   （按用户反馈调整：单击只弹出勾选面板，由用户决定关谁；双击才直接释放。）
// - 后台定时刷新图标与提示；清理是同步 WinAPI 调用，必须放到阻塞线程，
//   否则会卡住托盘事件循环，导致界面失去响应。
// - 菜单与提示跟随应用语言，由前端在初始化与语言切换时同步 locale。
// ============================================================================

use std::sync::Mutex;
use std::time::{Duration, Instant};

use tauri::{
    image::Image,
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent},
    AppHandle, Emitter, LogicalPosition, Manager,
};

use crate::commands::{clean_memory, get_memory_snapshot, MemoryCleanResult, MemorySnapshot};

/// 托盘图标边长。系统托盘按 32x32 采样，再缩放到任务栏实际尺寸。
const ICON_SIZE: u32 = 32;
/// 内存刷新间隔。百分比无需秒级跳变，3 秒兼顾实时感与开销。
const REFRESH_INTERVAL: Duration = Duration::from_secs(3);
/// 清理结果在提示里停留的时间，之后恢复为百分比显示。
const RESULT_TOOLTIP_SECONDS: u64 = 5;
/// 前端监听此事件弹出清理结果提示。
pub const TRAY_CLEAN_EVENT: &str = "tray-memory-cleaned";
/// Windows 双击托盘会先发两次单击，用时间戳区分"单击显示窗口"与"双击清理"。
static LAST_DOUBLE_CLICK: Mutex<Option<Instant>> = Mutex::new(None);
/// 单击后等待双击的判定窗口；超过该时长仍未出现双击才显示窗口。
const DOUBLE_CLICK_WAIT: Duration = Duration::from_millis(300);

/// 5x7 数字点阵，每行的低 5 位从左到右对应 5 个像素。
const DIGIT_FONT: [[u8; 7]; 10] = [
    [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110], // 0
    [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110], // 1
    [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111], // 2
    [0b11111, 0b00010, 0b00100, 0b00010, 0b00001, 0b10001, 0b01110], // 3
    [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010], // 4
    [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110], // 5
    [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110], // 6
    [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000], // 7
    [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110], // 8
    [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100], // 9
];

/// 托盘状态。菜单项与图标句柄必须长期持有，否则会被销毁导致托盘消失。
pub struct TrayState {
    icon: TrayIcon<tauri::Wry>,
    show_item: MenuItem<tauri::Wry>,
    clean_item: MenuItem<tauri::Wry>,
    quit_item: MenuItem<tauri::Wry>,
    /// 菜单与提示当前语言，由前端同步。
    locale: Mutex<String>,
    /// 最近一次清理结果的提示文本及其生成时间。
    result_tooltip: Mutex<Option<(String, Instant)>>,
}

/// 把一个 5x7 字形的点亮像素写入 RGBA 缓冲区。
fn draw_digit(rgba: &mut [u8], digit: u8, x0: usize, y0: usize, scale: usize, color: (u8, u8, u8)) {
    let glyph = DIGIT_FONT[digit as usize];
    for (row, bits) in glyph.iter().enumerate() {
        for col in 0..5 {
            if bits & (1 << (4 - col)) == 0 {
                continue;
            }
            for dy in 0..scale {
                for dx in 0..scale {
                    let x = x0 + col * scale + dx;
                    let y = y0 + row * scale + dy;
                    if x >= ICON_SIZE as usize || y >= ICON_SIZE as usize {
                        continue;
                    }
                    let offset = (y * ICON_SIZE as usize + x) * 4;
                    rgba[offset..offset + 4].copy_from_slice(&[color.0, color.1, color.2, 255]);
                }
            }
        }
    }
}

/// 按占用率生成托盘图标：两位百分比数字 + 底部占用进度条。
/// 占用率越高颜色越醒目，浅色/深色任务栏下都能看清。
fn render_memory_icon(percent: u32) -> Image<'static> {
    let mut rgba = vec![0u8; (ICON_SIZE * ICON_SIZE * 4) as usize];
    let color = if percent >= 85 {
        (248, 113, 113) // 红：告急
    } else if percent >= 60 {
        (251, 191, 36) // 橙：偏高
    } else {
        (52, 211, 153) // 绿：正常
    };

    // "100" 三位数时用 1 倍缩放，其余用 2 倍，保证都在图标内居中显示。
    let text = percent.to_string();
    let scale = if text.len() >= 3 { 1usize } else { 2usize };
    let char_width = 5 * scale + scale; // 字形宽度 + 字间距
    let total_width = text.len() * char_width - scale;
    let x0 = (ICON_SIZE as usize).saturating_sub(total_width) / 2;
    let y0 = ((ICON_SIZE as usize) - 7 * scale) / 2;

    for (index, byte) in text.bytes().enumerate() {
        if let Some(digit) = byte.checked_sub(b'0') {
            if digit < 10 {
                draw_digit(&mut rgba, digit, x0 + index * char_width, y0, scale, color);
            }
        }
    }

    // 底部 3 像素进度条，直观显示占用比例。
    let bar_width = (ICON_SIZE as usize * percent as usize / 100).min(ICON_SIZE as usize);
    for x in 0..bar_width {
        for y in (ICON_SIZE as usize - 3)..ICON_SIZE as usize {
            let offset = (y * ICON_SIZE as usize + x) * 4;
            rgba[offset..offset + 4].copy_from_slice(&[color.0, color.1, color.2, 255]);
        }
    }

    Image::new_owned(rgba, ICON_SIZE, ICON_SIZE)
}

/// 把字节数格式化为简洁的 GB 文本，供托盘提示使用。
fn format_gb(bytes: u64) -> String {
    format!("{:.1}", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
}

/// 生成"当前占用"提示文本。
fn memory_tooltip(locale: &str, snapshot: &MemorySnapshot) -> String {
    let used = snapshot.total_physical.saturating_sub(snapshot.available_physical);
    let pct = snapshot.physical_load_percent;
    let used_gb = format_gb(used);
    let total_gb = format_gb(snapshot.total_physical);
    match locale {
        "en" => format!("LightC Memory {pct}% · Used {used_gb}/{total_gb} GB · Click for quick boost · Double-click to clean"),
        "ja" => format!("LightC メモリ {pct}% · 使用中 {used_gb}/{total_gb} GB · クリックで加速パネル · ダブルクリックでクリア"),
        "zh-TW" => format!("LightC 記憶體 {pct}% · 已用 {used_gb}/{total_gb} GB · 左鍵開啟加速面板 · 雙擊清理"),
        _ => format!("LightC 内存 {pct}% · 已用 {used_gb}/{total_gb} GB · 单击打开加速面板 · 双击清理"),
    }
}

/// 生成"清理结果"提示文本。权限不足时明确告知，不伪装成成功。
fn clean_result_tooltip(locale: &str, result: &MemoryCleanResult) -> String {
    if !result.is_admin || !result.executed {
        return match locale {
            "en" => "LightC · Cleanup needs administrator rights".to_string(),
            "ja" => "LightC · クリアには管理者権限が必要です".to_string(),
            "zh-TW" => "LightC · 清理需要管理員權限".to_string(),
            _ => "LightC · 清理需要管理员权限".to_string(),
        };
    }
    let freed_mb = result.freed_bytes as f64 / (1024.0 * 1024.0);
    match locale {
        "en" => format!("LightC · Freed {freed_mb:.0} MB · Memory cleaned"),
        "ja" => format!("LightC · {freed_mb:.0} MB を解放しました"),
        "zh-TW" => format!("LightC · 已釋放 {freed_mb:.0} MB"),
        _ => format!("LightC · 已释放 {freed_mb:.0} MB"),
    }
}

/// 菜单文本按语言返回：显示窗口 / 清理 / 退出。
fn menu_labels(locale: &str) -> (&'static str, &'static str, &'static str) {
    match locale {
        "en" => ("Show Window", "Clean Memory", "Exit"),
        "ja" => ("ウィンドウを表示", "メモリをクリア", "終了"),
        "zh-TW" => ("顯示主視窗", "清理記憶體", "退出"),
        _ => ("显示主窗口", "清理内存", "退出"),
    }
}

/// 读取托盘提示：清理结果在有效期内优先显示，其余时间显示占用百分比。
fn current_tooltip(state: &TrayState, snapshot: &MemorySnapshot) -> String {
    if let Ok(guard) = state.result_tooltip.lock() {
        if let Some((text, created_at)) = guard.as_ref() {
            if created_at.elapsed() < Duration::from_secs(RESULT_TOOLTIP_SECONDS) {
                return text.clone();
            }
        }
    }
    let locale = state.locale.lock().map(|v| v.clone()).unwrap_or_else(|_| "zh".to_string());
    memory_tooltip(&locale, snapshot)
}

/// 显示并聚焦主窗口。窗口可能是隐藏（最小化到托盘）或最小化状态。
fn show_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

/// 悬浮加速面板的尺寸，与 tauri.conf.json 中 tray-popup 的配置一致。
const POPUP_WIDTH: f64 = 390.0;
const POPUP_HEIGHT: f64 = 620.0;
/// 面板与屏幕右/下边缘的间距（逻辑像素），留出任务栏空间。
const POPUP_MARGIN_RIGHT: f64 = 12.0;
const POPUP_MARGIN_BOTTOM: f64 = 56.0;

/// 把悬浮面板定位到主显示器托盘上方（右下角），然后显示并聚焦。
///
/// 任务栏高度无法跨平台精确获得，用固定底部边距近似；面板本身无边框、置顶、
/// 不进任务栏，定位失败时退回居中，仍保证面板可见可用。
fn show_tray_popup(app: &AppHandle) {
    let Some(window) = app.get_webview_window("tray-popup") else {
        return;
    };
    // 用显示器逻辑坐标计算右下角位置。DPI 缩放由 LogicalPosition 交给 Tauri 处理。
    if let Ok(Some(monitor)) = app.primary_monitor() {
        let size = monitor.size();
        let scale = monitor.scale_factor();
        let logical_width = size.width as f64 / scale;
        let logical_height = size.height as f64 / scale;
        let x = (logical_width - POPUP_WIDTH - POPUP_MARGIN_RIGHT).max(0.0);
        let y = (logical_height - POPUP_HEIGHT - POPUP_MARGIN_BOTTOM).max(0.0);
        let _ = window.set_position(LogicalPosition::new(x, y));
    }
    let _ = window.show();
    let _ = window.set_focus();
}

/// 隐藏悬浮面板（面板内按钮调用），不销毁窗口以便下次秒开。
#[tauri::command]
pub fn hide_tray_popup(app: AppHandle) {
    if let Some(window) = app.get_webview_window("tray-popup") {
        let _ = window.hide();
    }
}

/// 在阻塞线程执行内存清理，并把结果写入托盘提示、广播给前端。
fn perform_clean(app: &AppHandle) {
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        let result = tokio::task::spawn_blocking(clean_memory_with_defaults).await;
        let locale = handle
            .try_state::<TrayState>()
            .and_then(|state| state.locale.lock().ok().map(|v| v.clone()))
            .unwrap_or_else(|| "zh".to_string());

        let message = match result {
            Ok(Ok(clean_result)) => {
                let text = clean_result_tooltip(&locale, &clean_result);
                if let Some(state) = handle.try_state::<TrayState>() {
                    if let Ok(mut guard) = state.result_tooltip.lock() {
                        *guard = Some((text.clone(), Instant::now()));
                    }
                    if let Ok(snapshot) = get_memory_snapshot() {
                        let _ = state.icon.set_tooltip(Some(&text));
                        let _ = state.icon.set_icon(Some(render_memory_icon(snapshot.physical_load_percent)));
                    }
                }
                let _ = handle.emit(TRAY_CLEAN_EVENT, &clean_result);
                text
            }
            Ok(Err(error)) => error,
            Err(error) => format!("清理内存失败: {error}"),
        };
        log::info!("托盘清理内存: {message}");
    });
}

/// 供阻塞线程调用：使用默认清理范围。
fn clean_memory_with_defaults() -> Result<MemoryCleanResult, String> {
    clean_memory(None)
}

/// 启动托盘监控。失败只记录日志，不阻断主程序启动。
pub fn setup_tray(app: &AppHandle) -> Result<(), String> {
    let locale = "zh".to_string();
    let (show_text, clean_text, quit_text) = menu_labels(&locale);

    let show_item = MenuItem::with_id(app, "tray_show", show_text, true, None::<&str>)
        .map_err(|e| format!("创建托盘菜单失败: {e}"))?;
    let clean_item = MenuItem::with_id(app, "tray_clean", clean_text, true, None::<&str>)
        .map_err(|e| format!("创建托盘菜单失败: {e}"))?;
    let quit_item = MenuItem::with_id(app, "tray_quit", quit_text, true, None::<&str>)
        .map_err(|e| format!("创建托盘菜单失败: {e}"))?;
    let menu = Menu::with_items(app, &[&show_item, &clean_item, &quit_item])
        .map_err(|e| format!("创建托盘菜单失败: {e}"))?;

    let initial_snapshot = get_memory_snapshot().ok();
    let initial_percent = initial_snapshot
        .as_ref()
        .map(|s| s.physical_load_percent)
        .unwrap_or(0);
    let initial_tooltip = initial_snapshot
        .as_ref()
        .map(|s| memory_tooltip(&locale, s))
        .unwrap_or_else(|| "LightC".to_string());

    let builder = TrayIconBuilder::new()
        .icon(render_memory_icon(initial_percent))
        .tooltip(initial_tooltip)
        .menu(&menu)
        // 左键点击由我们处理为清理，不让系统自动弹出菜单；菜单只走右键。
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "tray_show" => show_main_window(app),
            "tray_clean" => perform_clean(app),
            "tray_quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| match event {
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } => {
                // 延迟执行：若这次单击属于双击的前一半，计数会被 DoubleClick 递增，
                // 届时放弃弹面板 —— 双击只清理一次，不闪面板、不重复弹窗。
                let handle = tray.app_handle().clone();
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(DOUBLE_CLICK_WAIT).await;
                    let is_double_click = LAST_DOUBLE_CLICK
                        .lock()
                        .ok()
                        .and_then(|guard| guard.filter(|at| at.elapsed() < DOUBLE_CLICK_WAIT * 2))
                        .is_some();
                    if !is_double_click {
                        show_tray_popup(&handle);
                    }
                });
            }
            TrayIconEvent::DoubleClick {
                button: MouseButton::Left,
                ..
            } => {
                if let Ok(mut guard) = LAST_DOUBLE_CLICK.lock() {
                    *guard = Some(Instant::now());
                }
                // 双击 = 一键释放内存（在阻塞线程执行，不卡托盘事件循环）。
                perform_clean(tray.app_handle());
            }
            _ => {}
        });

    let icon = builder.build(app).map_err(|e| format!("创建托盘图标失败: {e}"))?;

    app.manage(TrayState {
        icon,
        show_item,
        clean_item,
        quit_item,
        locale: Mutex::new(locale),
        result_tooltip: Mutex::new(None),
    });

    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        let mut ticker = tokio::time::interval(REFRESH_INTERVAL);
        loop {
            ticker.tick().await;
            let Some(state) = handle.try_state::<TrayState>() else {
                continue;
            };
            let Ok(snapshot) = get_memory_snapshot() else {
                continue;
            };
            let tooltip = current_tooltip(&state, &snapshot);
            let _ = state.icon.set_tooltip(Some(&tooltip));
            let _ = state.icon.set_icon(Some(render_memory_icon(snapshot.physical_load_percent)));
        }
    });

    Ok(())
}

/// 前端同步当前语言，更新托盘菜单与提示（Tauri 命令入口）。
#[tauri::command]
pub fn sync_tray_locale(app: AppHandle, locale: String) {
    set_tray_locale(&app, &locale);
}

/// 前端同步当前语言，更新托盘菜单与提示。
pub fn set_tray_locale(app: &AppHandle, locale: &str) {
    let Some(state) = app.try_state::<TrayState>() else {
        return;
    };
    let normalized = match locale {
        "en" | "ja" | "zh-TW" => locale,
        _ => "zh",
    };
    if let Ok(mut guard) = state.locale.lock() {
        *guard = normalized.to_string();
    }
    let (show_text, clean_text, quit_text) = menu_labels(normalized);
    let _ = state.show_item.set_text(show_text);
    let _ = state.clean_item.set_text(clean_text);
    let _ = state.quit_item.set_text(quit_text);
    if let Ok(snapshot) = get_memory_snapshot() {
        let _ = state.icon.set_tooltip(Some(&memory_tooltip(normalized, &snapshot)));
    }
}
