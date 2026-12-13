// ============================================================================
// 全局热键占用检测命令（Hotkey Detective 类能力的 Rust 独立实现）
//
// 【能力与边界，务必如实呈现给前端】
// Windows 没有公开 API 能枚举“哪个进程注册了哪个全局热键”。本模块采用
// RegisterHotKey 试探注册法：对给定组合尝试注册，若系统返回占用错误，
// 即可确定该组合被占用，但无法得知占用者进程名。这是本实现相对 DLL 注入
// 方案（Hotkey Detective）放弃的能力，换取不注入、不触发杀软、无需管理员。
//
// 试探注册用消息专用窗口，注册成功立即注销，不干扰用户已有热键。
// ============================================================================

use serde::{Deserialize, Serialize};

/// 单个组合键的检测结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HotkeyProbeResult {
    /// 回显的组合，便于前端对应行
    pub modifiers: u32,
    pub virtual_key: u32,
    /// 是否被占用
    pub occupied: bool,
    /// 可执行的检测说明（占用 / 空闲 / 不支持）
    pub message: String,
}

/// 修饰键常量，与 winapi 的 MOD_* 保持一致。
pub const MOD_ALT: u32 = 0x0001;
pub const MOD_CONTROL: u32 = 0x0002;
pub const MOD_SHIFT: u32 = 0x0004;
pub const MOD_WIN: u32 = 0x0008;

#[cfg(target_os = "windows")]
mod platform {
    use super::*;
    use winapi::um::winuser::{RegisterHotKey, UnregisterHotKey};

    // ERROR_HOTKEY_ALREADY_REGISTERED = 1409
    const ERROR_HOTKEY_ALREADY_REGISTERED: u32 = 1409;

    /// 试探一个组合键是否被系统占用。
    ///
    /// RegisterHotKey 的 hWnd 传 NULL 时热键归属当前线程，无需创建窗口；
    /// 注册成功立即注销，不会真正占用该组合。
    pub fn probe(modifiers: u32, virtual_key: u32) -> HotkeyProbeResult {
        // SAFETY: hWnd = NULL 合法；id 用 1，注册与注销成对出现。
        let ok = unsafe { RegisterHotKey(std::ptr::null_mut(), 1, modifiers, virtual_key) };
        if ok != 0 {
            unsafe { UnregisterHotKey(std::ptr::null_mut(), 1); }
            HotkeyProbeResult {
                modifiers,
                virtual_key,
                occupied: false,
                message: "该组合当前空闲".to_string(),
            }
        } else {
            let error = unsafe { winapi::um::errhandlingapi::GetLastError() };
            if error == ERROR_HOTKEY_ALREADY_REGISTERED {
                HotkeyProbeResult {
                    modifiers,
                    virtual_key,
                    occupied: true,
                    message: "该组合已被占用".to_string(),
                }
            } else {
                HotkeyProbeResult {
                    modifiers,
                    virtual_key,
                    occupied: false,
                    message: format!("检测失败（错误码 {}）", error),
                }
            }
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod platform {
    use super::*;
    pub fn probe(modifiers: u32, virtual_key: u32) -> HotkeyProbeResult {
        HotkeyProbeResult {
            modifiers,
            virtual_key,
            occupied: false,
            message: "热键检测仅支持 Windows".to_string(),
        }
    }
}

/// 检测一个组合键是否被占用。modifiers 用 MOD_ALT/CONTROL/SHIFT/WIN 按位组合，
/// virtual_key 为 Windows 虚拟键码（如 0x41 = A）。
#[tauri::command]
pub fn probe_hotkey(modifiers: u32, virtual_key: u32) -> HotkeyProbeResult {
    // 拒绝无修饰键的组合：单键不构成全局热键，RegisterHotKey 也会失败。
    if modifiers == 0 {
        return HotkeyProbeResult {
            modifiers,
            virtual_key,
            occupied: false,
            message: "请至少选择一个修饰键（Ctrl / Alt / Shift / Win）".to_string(),
        };
    }
    platform::probe(modifiers, virtual_key)
}

/// 批量检测常用组合，返回所有被占用的项。
/// 常用组合来自修饰键两两组合 + 功能键 F1-F12，覆盖绝大多数系统热键场景。
#[tauri::command]
pub fn scan_common_hotkeys() -> Vec<HotkeyProbeResult> {
    let modifier_sets: [u32; 4] = [
        MOD_CONTROL | MOD_ALT,
        MOD_CONTROL | MOD_SHIFT,
        MOD_ALT | MOD_SHIFT,
        MOD_CONTROL | MOD_ALT | MOD_SHIFT,
    ];
    // F1(0x70) 到 F12(0x7B)
    let function_keys: Vec<u32> = (0x70..=0x7B).collect();
    let mut results = Vec::new();
    for modifiers in modifier_sets {
        for key in &function_keys {
            let probe = platform::probe(modifiers, *key);
            if probe.occupied {
                results.push(probe);
            }
        }
    }
    results
}
