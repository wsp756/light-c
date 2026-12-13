// ============================================================================
// 内存管理命令（参考 Mem Reduct 的能力边界，用 Rust 独立实现）
//
// 设计原则：
// - 不搬运 GPL 代码，只按公开 Windows API 自行实现等价能力。
// - 读取用 GlobalMemoryStatusEx；清理用 undocumented 的 NtSetSystemInformation
//   （SystemMemoryListInformation），这是 Mem Reduct 公开的清理原理。
// - 清理系统级缓存需要管理员权限，命令层如实返回权限状态，不静默失败。
// ============================================================================

use serde::{Deserialize, Serialize};

/// 内存快照：物理内存与提交内存的使用情况，全部为字节。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemorySnapshot {
    /// 物理内存总量
    pub total_physical: u64,
    /// 物理内存可用量
    pub available_physical: u64,
    /// 物理内存占用百分比（0-100）
    pub physical_load_percent: u32,
    /// 提交内存总量（页面文件 + 物理）
    pub total_commit: u64,
    /// 提交内存可用量
    pub available_commit: u64,
    /// 提交内存占用百分比（0-100）
    pub commit_load_percent: u32,
}

/// 清理结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryCleanResult {
    /// 清理前可用物理内存
    pub available_before: u64,
    /// 清理后可用物理内存
    pub available_after: u64,
    /// 实际释放量（清理后 - 清理前），可能因系统繁忙为 0 或负数取 0
    pub freed_bytes: u64,
    /// 是否拥有管理员权限
    pub is_admin: bool,
    /// 是否有任意一项清理成功执行
    pub executed: bool,
}

/// 可清理的内存区域开关，对应 NtSetSystemInformation 的各类命令。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryCleanOptions {
    pub empty_working_sets: bool,
    pub flush_modified_list: bool,
    pub purge_standby_list: bool,
    pub purge_low_priority_standby: bool,
}

impl Default for MemoryCleanOptions {
    fn default() -> Self {
        Self {
            empty_working_sets: true,
            flush_modified_list: false,
            purge_standby_list: true,
            purge_low_priority_standby: false,
        }
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use super::*;
    use std::ffi::c_void;

    #[repr(C)]
    struct MemoryStatusEx {
        length: u32,
        memory_load: u32,
        total_physical: u64,
        available_physical: u64,
        total_page_file: u64,
        available_page_file: u64,
        total_virtual: u64,
        available_virtual: u64,
        available_extended_virtual: u64,
    }

    impl MemoryStatusEx {
        fn empty() -> Self {
            Self {
                length: std::mem::size_of::<Self>() as u32,
                memory_load: 0,
                total_physical: 0,
                available_physical: 0,
                total_page_file: 0,
                available_page_file: 0,
                total_virtual: 0,
                available_virtual: 0,
                available_extended_virtual: 0,
            }
        }
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalMemoryStatusEx(buffer: *mut MemoryStatusEx) -> i32;
    }

    // SystemMemoryListInformation = 80，命令码来自公开的 Windows Native API 约定。
    const SYSTEM_MEMORY_LIST_INFORMATION: i32 = 80;
    const MEMORY_EMPTY_WORKING_SETS: i32 = 0;
    const MEMORY_FLUSH_MODIFIED_LIST: i32 = 1;
    const MEMORY_PURGE_STANDBY_LIST: i32 = 3;
    const MEMORY_PURGE_LOW_PRIORITY_STANDBY_LIST: i32 = 4;

    #[link(name = "ntdll")]
    extern "system" {
        fn NtSetSystemInformation(
            information_class: i32,
            information: *mut c_void,
            information_length: u32,
        ) -> i32;
    }

    /// 直接调用 Native API 清理指定的内存列表。
    /// 单个命令失败不影响其余命令，返回是否至少成功一项。
    fn issue_memory_command(command: i32) -> bool {
        let mut value = command;
        // SAFETY: value 是栈上的 i32，生命周期覆盖整个调用；长度与类型匹配。
        let status = unsafe {
            NtSetSystemInformation(
                SYSTEM_MEMORY_LIST_INFORMATION,
                &mut value as *mut i32 as *mut c_void,
                std::mem::size_of::<i32>() as u32,
            )
        };
        // NTSTATUS >= 0 表示成功。
        status >= 0
    }

    pub fn read_snapshot() -> Result<MemorySnapshot, String> {
        let mut status = MemoryStatusEx::empty();
        // SAFETY: status 已正确初始化且 length 设为结构体大小。
        let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
        if ok == 0 {
            return Err("读取内存状态失败".to_string());
        }

        // 提交上限取 pagefile 总量；可用提交量用 total - (total - available) 的口径，
        // 与任务管理器的“提交”一致，避免把虚拟地址空间误导成可释放内存。
        let total_commit = status.total_page_file;
        let commit_in_use = status.total_page_file.saturating_sub(status.available_page_file);
        let commit_load = if total_commit == 0 {
            0
        } else {
            ((commit_in_use as u64 * 100) / total_commit).min(100) as u32
        };

        Ok(MemorySnapshot {
            total_physical: status.total_physical,
            available_physical: status.available_physical,
            physical_load_percent: status.memory_load.min(100),
            total_commit,
            available_commit: status.available_page_file,
            commit_load_percent: commit_load,
        })
    }

    pub fn clean(options: &MemoryCleanOptions) -> Result<(MemorySnapshot, MemorySnapshot, bool), String> {
        let before = read_snapshot()?;

        let mut executed = false;
        let mut commands: Vec<i32> = Vec::new();
        if options.empty_working_sets {
            commands.push(MEMORY_EMPTY_WORKING_SETS);
        }
        if options.flush_modified_list {
            commands.push(MEMORY_FLUSH_MODIFIED_LIST);
        }
        if options.purge_standby_list {
            commands.push(MEMORY_PURGE_STANDBY_LIST);
        }
        if options.purge_low_priority_standby {
            commands.push(MEMORY_PURGE_LOW_PRIORITY_STANDBY_LIST);
        }

        if !crate::system_slim::check_admin() && !commands.is_empty() {
            return Err("清理系统内存缓存需要管理员权限，请先以管理员身份运行".to_string());
        }

        for command in commands {
            if issue_memory_command(command) {
                executed = true;
            }
        }

        // 系统回收缓存需要一点时间，稍等再读，避免报告 0 让用户以为没生效。
        std::thread::sleep(std::time::Duration::from_millis(300));
        let after = read_snapshot()?;
        Ok((before, after, executed))
    }
}

#[cfg(not(target_os = "windows"))]
mod platform {
    use super::*;

    pub fn read_snapshot() -> Result<MemorySnapshot, String> {
        Err("内存管理仅支持 Windows".to_string())
    }

    pub fn clean(_options: &MemoryCleanOptions) -> Result<(MemorySnapshot, MemorySnapshot, bool), String> {
        Err("内存管理仅支持 Windows".to_string())
    }
}

/// 读取当前内存快照。
#[tauri::command]
pub fn get_memory_snapshot() -> Result<MemorySnapshot, String> {
    platform::read_snapshot()
}

/// 按选项清理内存缓存，返回清理前后的对比。
#[tauri::command]
pub fn clean_memory(options: Option<MemoryCleanOptions>) -> Result<MemoryCleanResult, String> {
    let options = options.unwrap_or_default();
    let is_admin = crate::system_slim::check_admin();
    let (before, after, executed) = platform::clean(&options)?;
    Ok(MemoryCleanResult {
        available_before: before.available_physical,
        available_after: after.available_physical,
        freed_bytes: after.available_physical.saturating_sub(before.available_physical),
        is_admin,
        executed,
    })
}
