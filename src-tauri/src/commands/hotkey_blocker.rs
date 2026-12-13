// ============================================================================
// 热键黑名单（腾讯电脑管家式「删除热键 + 加入黑名单」的用户态实现）
//
// 【能力边界，必须如实呈现给前端】
// Windows 的全局热键是进程运行时通过 RegisterHotKey 向系统注册的，系统没有
// 公开 API 让 A 进程注销 B 进程已注册的热键。腾讯管家能做到「阻止重新注册」
// 依赖内核驱动拦截 RegisterHotKey 调用。
//
// 本项目是普通用户态应用，采用等效且安全的方式：**占位式黑名单**。
// 用 RegisterHotKey 把黑名单中的组合键在专门线程上「占住」且不释放，
// 这样其他软件（微信、搜狗等）启动或重新注册同一组合时会失败
// （ERROR_HOTKEY_ALREADY_REGISTERED），达到「该应用无法再注册该快捷键」的效果。
//
// 限制（界面必须说明）：
// - 只在 LightC 运行期间生效（托盘常驻，关主窗口不影响）；
// - 只能抢占当前空闲的组合；若某软件已注册在先，需重启该软件后才会被拦住；
// - 组合被占用后任何程序（含用户自己）都无法再用，直到从黑名单移除。
// 不注入、不挂钩、不需要管理员权限，不触发杀软。
// ============================================================================

use serde::{Deserialize, Serialize};

/// 单个组合键的黑名单操作结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HotkeyBlockResult {
    pub modifiers: u32,
    pub virtual_key: u32,
    /// 是否成功占位（true = 已阻止其他软件注册）
    pub blocked: bool,
    /// 结果说明
    pub message: String,
}

#[cfg(target_os = "windows")]
mod platform {
    use super::*;
    use std::sync::mpsc::{channel, Receiver, Sender};
    use std::sync::{Mutex, OnceLock};
    use std::time::Duration;
    use winapi::um::winuser::{PeekMessageW, RegisterHotKey, UnregisterHotKey, MSG, PM_REMOVE};

    const ERROR_HOTKEY_ALREADY_REGISTERED: u32 = 1409;
    const WM_HOTKEY_ID_BASE: i32 = 0x5C00; // 自定义 id 起点，避免与其它模块冲突

    enum Command {
        /// 用给定组合替换当前黑名单；通过 reply 返回每个组合的占位结果
        Sync {
            combos: Vec<(u32, u32)>,
            reply: Sender<Vec<HotkeyBlockResult>>,
        },
        /// 清空
        Clear { reply: Sender<()> },
    }

    static SENDER: OnceLock<Mutex<Option<Sender<Command>>>> = OnceLock::new();

    /// 在应用启动时调用：拉起持有热键注册的专用线程 + 消息泵。
    /// 全局热键归属注册线程，线程退出即自动释放，因此用常驻线程持有。
    pub fn init_blocker() {
        let slot = SENDER.get_or_init(|| Mutex::new(None));
        if slot.lock().map(|g| g.is_some()).unwrap_or(false) {
            return; // 已初始化
        }
        let (tx, rx) = channel();
        if let Ok(mut guard) = slot.lock() {
            *guard = Some(tx);
        }
        std::thread::Builder::new()
            .name("lightc-hotkey-blocker".to_string())
            .spawn(move || worker(rx))
            .ok();
    }

    fn send(cmd: Command) -> bool {
        let slot = SENDER.get_or_init(|| Mutex::new(None));
        slot.lock()
            .ok()
            .and_then(|g| g.as_ref().cloned())
            .map(|tx| tx.send(cmd).is_ok())
            .unwrap_or(false)
    }

    /// 同步黑名单：替换全部占位组合，返回每个组合的占位结果。
    pub fn sync(combos: Vec<(u32, u32)>) -> Vec<HotkeyBlockResult> {
        let (tx, rx) = channel();
        if !send(Command::Sync { combos: combos.clone(), reply: tx }) {
            return combos
                .into_iter()
                .map(|(m, v)| HotkeyBlockResult {
                    modifiers: m,
                    virtual_key: v,
                    blocked: false,
                    message: "热键黑名单服务未启动".to_string(),
                })
                .collect();
        }
        rx.recv().unwrap_or_default()
    }

    /// 清空黑名单。
    pub fn clear() {
        let (tx, rx) = channel();
        if send(Command::Clear { reply: tx }) {
            let _ = rx.recv();
        }
    }

    /// 工作线程：独占所有热键注册，跑消息泵消费 WM_HOTKEY，避免队列堆积。
    fn worker(rx: Receiver<Command>) {
        let mut registered: Vec<(u32, u32)> = Vec::new();
        let mut msg: MSG = unsafe { std::mem::zeroed() };
        loop {
            // 非阻塞处理命令
            match rx.try_recv() {
                Ok(Command::Sync { combos, reply }) => {
                    // 先释放旧的
                    for (idx, _) in registered.iter().enumerate() {
                        unsafe { UnregisterHotKey(std::ptr::null_mut(), WM_HOTKEY_ID_BASE + idx as i32); }
                    }
                    registered.clear();
                    let mut results = Vec::with_capacity(combos.len());
                    for combo in combos.iter().copied() {
                        let id = WM_HOTKEY_ID_BASE + registered.len() as i32;
                        let ok = unsafe {
                            RegisterHotKey(std::ptr::null_mut(), id, combo.0, combo.1)
                        };
                        if ok != 0 {
                            registered.push(combo);
                        }
                        let error = if ok == 0 { unsafe { winapi::um::errhandlingapi::GetLastError() } } else { 0 };
                        let (blocked, message) = if ok != 0 {
                            (true, "已占用该组合，其他软件无法再注册".to_string())
                        } else if error == ERROR_HOTKEY_ALREADY_REGISTERED {
                            (false, "该组合正被占用，需先关闭占用它的软件或重启后再加入黑名单".to_string())
                        } else {
                            (false, format!("注册失败（错误码 {}）", error))
                        };
                        results.push(HotkeyBlockResult {
                            modifiers: combo.0,
                            virtual_key: combo.1,
                            blocked,
                            message,
                        });
                    }
                    let _ = reply.send(results);
                }
                Ok(Command::Clear { reply }) => {
                    for (idx, _) in registered.iter().enumerate() {
                        unsafe { UnregisterHotKey(std::ptr::null_mut(), WM_HOTKEY_ID_BASE + idx as i32); }
                    }
                    registered.clear();
                    let _ = reply.send(());
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => break,
            }
            // 消费本线程消息队列里的 WM_HOTKEY（用户按下被占位组合时触发），
            // 不做任何动作——目的只是阻止消息堆积与影响其它窗口。
            while unsafe { PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
                // msg.message == WM_HOTKEY 时无需任何动作，仅清空队列。
                let _ = (&msg.wParam, &msg.lParam);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        // 线程退出前释放所有注册（虽然退出时系统也会自动释放）
        for (idx, _) in registered.iter().enumerate() {
            unsafe { UnregisterHotKey(std::ptr::null_mut(), WM_HOTKEY_ID_BASE + idx as i32); }
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod platform {
    use super::*;
    pub fn init_blocker() {}
    pub fn sync(combos: Vec<(u32, u32)>) -> Vec<HotkeyBlockResult> {
        combos
            .into_iter()
            .map(|(m, v)| HotkeyBlockResult {
                modifiers: m,
                virtual_key: v,
                blocked: false,
                message: "仅 Windows 支持热键黑名单".to_string(),
            })
            .collect()
    }
    pub fn clear() {}
}

/// 初始化热键黑名单服务（应用启动时调用一次）。
pub fn init_hotkey_blocker() {
    platform::init_blocker();
}

/// 同步黑名单：用给定组合替换当前所有占位。参数每项为 [modifiers, virtualKey]。
#[tauri::command]
pub fn sync_hotkey_blacklist(combos: Vec<[u32; 2]>) -> Vec<HotkeyBlockResult> {
    let pairs: Vec<(u32, u32)> = combos
        .into_iter()
        .filter(|pair| pair[0] != 0) // 无修饰键不构成全局热键
        .map(|pair| (pair[0], pair[1]))
        .collect();
    platform::sync(pairs)
}

/// 清空热键黑名单。
#[tauri::command]
pub fn clear_hotkey_blacklist() {
    platform::clear();
}
