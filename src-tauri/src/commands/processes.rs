// ============================================================================
// 进程列表与内存释放（参考任务管理器 / 手机内存加速的交互）
//
// 能力边界：
// - 用 CreateToolhelp32Snapshot 枚举进程，用 Psapi GetProcessMemoryInfo 读工作集，
//   得到"每个进程占了多少内存"，让用户可以勾选释放。
// - 结束进程用 OpenProcess + TerminateProcess，只结束用户勾选的进程。
// - Protected 进程（系统关键进程 / 受保护进程 / 自身）一律禁止结束：
//   结束 csrss / wininit / services / lsass 会直接蓝屏，这是不可挽回的损失。
//   所以这里既有黑名单，也在打开进程失败时如实跳过，绝不强行 Terminate。
// ============================================================================

use serde::{Deserialize, Serialize};

/// 单个进程条目。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessInfo {
    /// 进程 ID
    pub pid: u32,
    /// 可执行文件/进程名
    pub name: String,
    /// 工作集大小（字节），即任务管理器"内存"列
    pub working_set: u64,
    /// 是否允许结束（系统关键进程为 false）
    pub can_terminate: bool,
    /// 是否为当前应用自身（Self 不能结束自己）
    pub is_self: bool,
    /// 可执行文件完整路径，供托盘面板提取真实图标；取不到时为空串
    pub exe_path: String,
    /// CPU 占用率（占全部逻辑处理器的百分比，0~100）；两次采样算不出时为 0
    pub cpu_percent: f32,
}

/// 结束进程的结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminateResult {
    pub succeeded: Vec<u32>,
    pub failed: Vec<u32>,
    /// 被安全策略拒绝结束的 PID（系统关键进程等）
    pub skipped: Vec<u32>,
}

#[cfg(target_os = "windows")]
mod platform {
    use super::*;
    use std::collections::HashMap;
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::time::{Duration, Instant};
    use winapi::shared::minwindef::{DWORD, FALSE, FILETIME, TRUE};
    use winapi::um::handleapi::CloseHandle;
    use winapi::um::processthreadsapi::{
        GetCurrentProcessId, GetProcessTimes, OpenProcess, TerminateProcess,
    };
    use winapi::um::winbase::QueryFullProcessImageNameW;
    use winapi::um::psapi::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use winapi::um::tlhelp32::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
    };
    use winapi::um::winnt::{
        HANDLE, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ, PROCESS_TERMINATE,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };

    /// 系统关键进程名单（小写）：结束这些进程会蓝屏或破坏系统稳定性，一律拒绝。
    const CRITICAL_PROCESSES: &[&str] = &[
        "system", "system idle process", "registry",
        "smss.exe", "csrss.exe", "wininit.exe", "services.exe", "lsass.exe",
        "lsass", "winlogon.exe", "fontdrvhost.exe", "dwm.exe",
        "svchost.exe", "sihost.exe", "ctfmon.exe", "taskmgr.exe",
        "explorer.exe", "audiodg.exe", "shellexperiencehost.exe",
        "securityhealthservice.exe", "msmpeng.exe", "searchindexer.exe",
    ];

    fn is_critical(name: &str) -> bool {
        let lower = name.to_ascii_lowercase();
        CRITICAL_PROCESSES.iter().any(|critical| lower == *critical)
    }

    fn from_wide(value: &[u16]) -> String {
        let end = value.iter().position(|&c| c == 0).unwrap_or(value.len());
        OsString::from_wide(&value[..end]).to_string_lossy().to_string()
    }

    /// 读取单个进程的工作集大小；读不到返回 0（权限不足或进程刚退出）。
    fn working_set_of(pid: DWORD) -> u64 {
        // PROCESS_QUERY_INFORMATION | PROCESS_VM_READ 足以读内存计数器。
        let handle = unsafe { OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, FALSE, pid) };
        if handle.is_null() {
            return 0;
        }
        let mut counters: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
        let ok = unsafe {
            GetProcessMemoryInfo(
                handle as HANDLE,
                &mut counters,
                std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as DWORD,
            )
        };
        unsafe { CloseHandle(handle) };
        if ok == TRUE {
            counters.WorkingSetSize as u64
        } else {
            0
        }
    }

    /// FILETIME 转成 100ns 滴答数，用于计算进程累计 CPU 时间。
    fn filetime_ticks(value: &FILETIME) -> u64 {
        ((value.dwHighDateTime as u64) << 32) | value.dwLowDateTime as u64
    }

    /// 读取进程累计 CPU 时间（内核态 + 用户态，单位 100ns）。
    /// GetProcessTimes 只需要 PROCESS_QUERY_LIMITED_INFORMATION 权限。
    fn cpu_ticks(handle: HANDLE) -> Option<u64> {
        let mut creation: FILETIME = unsafe { std::mem::zeroed() };
        let mut exit: FILETIME = unsafe { std::mem::zeroed() };
        let mut kernel: FILETIME = unsafe { std::mem::zeroed() };
        let mut user: FILETIME = unsafe { std::mem::zeroed() };
        let ok = unsafe {
            GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user)
        };
        if ok == TRUE {
            Some(filetime_ticks(&kernel) + filetime_ticks(&user))
        } else {
            None
        }
    }

    /// 两次采样之间 sleep 的时长。太短会把 CPU 波动放大成 100%，太长界面会卡。
    const CPU_SAMPLE_MS: u64 = 220;

    /// 采样全部进程的 CPU 占用率：打开一次句柄，sleep 后再读一次累计时间差。
    /// 分母是「墙钟时间 × 逻辑处理器数」，与任务管理器的百分比口径一致。
    fn sample_cpu_percent(pids: &[DWORD]) -> HashMap<DWORD, f32> {
        let mut samples: Vec<(DWORD, HANDLE, u64)> = Vec::new();
        for &pid in pids {
            let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid) };
            if handle.is_null() {
                continue;
            }
            match cpu_ticks(handle) {
                Some(ticks) => samples.push((pid, handle, ticks)),
                None => unsafe { CloseHandle(handle); },
            }
        }

        let started = Instant::now();
        std::thread::sleep(Duration::from_millis(CPU_SAMPLE_MS));
        let elapsed = started.elapsed().as_secs_f64();
        let cores = std::thread::available_parallelism()
            .map(|count| count.get() as f64)
            .unwrap_or(1.0);

        let mut result = HashMap::new();
        for (pid, handle, first) in samples {
            if let Some(second) = cpu_ticks(handle) {
                if second >= first && elapsed > 0.0 && cores > 0.0 {
                    let cpu_seconds = (second - first) as f64 / 10_000_000.0;
                    let percent = (cpu_seconds / (elapsed * cores) * 100.0).min(100.0);
                    result.insert(pid, percent as f32);
                }
            }
            unsafe { CloseHandle(handle) };
        }
        result
    }

    /// 读取进程可执行文件完整路径；权限不足/系统进程/已退出时返回空串。
    /// 托盘面板据此提取真实图标，取不到时前端降级到内置图标。
    fn exe_path_of(pid: DWORD) -> String {
        let handle = unsafe {
            OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid)
        };
        if handle.is_null() {
            return String::new();
        }
        let mut buffer = [0u16; 1024];
        let mut length = buffer.len() as DWORD;
        let ok = unsafe {
            QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut length)
        };
        unsafe { CloseHandle(handle) };
        if ok == FALSE || length == 0 || length as usize > buffer.len() {
            return String::new();
        }
        from_wide(&buffer[..length as usize])
    }

    /// 枚举全部进程及其内存/CPU 占用，按内存降序排列。
    pub fn list_processes() -> Vec<ProcessInfo> {
        let self_pid = unsafe { GetCurrentProcessId() };
        let mut entries: Vec<(DWORD, String)> = Vec::new();
        // SAFETY: snapshot 句柄在使用后关闭；结构体 size 字段按文档设置。
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snapshot == winapi::um::handleapi::INVALID_HANDLE_VALUE {
                return Vec::new();
            }
            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as DWORD;
            if Process32FirstW(snapshot, &mut entry) == TRUE {
                loop {
                    let name = from_wide(&entry.szExeFile);
                    if !name.is_empty() {
                        entries.push((entry.th32ProcessID, name));
                    }
                    if Process32NextW(snapshot, &mut entry) != TRUE {
                        break;
                    }
                }
            }
            CloseHandle(snapshot);
        }

        // CPU 必须两次采样：先拿全部 PID 的一次快照，再统一 sleep 后二次采样，
        // 避免「边枚举边 sleep」导致早采样的进程分母虚高。
        let pids: Vec<DWORD> = entries.iter().map(|(pid, _)| *pid).collect();
        let cpu = sample_cpu_percent(&pids);

        let mut result: Vec<ProcessInfo> = entries
            .into_iter()
            .map(|(pid, name)| {
                let is_self = pid == self_pid;
                let critical = is_critical(&name);
                ProcessInfo {
                    pid,
                    name,
                    working_set: working_set_of(pid),
                    can_terminate: !is_self && !critical && pid > 4,
                    is_self,
                    exe_path: exe_path_of(pid),
                    cpu_percent: cpu.get(&pid).copied().unwrap_or(0.0),
                }
            })
            .collect();
        result.sort_by(|a, b| b.working_set.cmp(&a.working_set));
        result
    }

    /// 结束指定 PID。返回成功 / 失败 / 安全跳过的分组。
    pub fn terminate_processes(pids: &[u32]) -> TerminateResult {
        let self_pid = unsafe { GetCurrentProcessId() };
        let processes = list_processes();
        let mut succeeded = Vec::new();
        let mut failed = Vec::new();
        let mut skipped = Vec::new();

        for &pid in pids {
            let info = processes.iter().find(|p| p.pid == pid);
            // 二次校验：即便前端传了系统关键进程的 PID，这里也拒绝。
            let safe = match info {
                Some(p) => p.can_terminate,
                None => false, // 列表里没有 = 查不到或已退出，不冒险
            };
            if pid == self_pid || !safe {
                skipped.push(pid);
                continue;
            }
            // PROCESS_TERMINATE 权限足够；句柄失败说明权限不足或进程已退出。
            let handle = unsafe { OpenProcess(PROCESS_TERMINATE, FALSE, pid) };
            if handle.is_null() {
                failed.push(pid);
                continue;
            }
            let ok = unsafe { TerminateProcess(handle, 1) };
            unsafe { CloseHandle(handle) };
            if ok == TRUE {
                succeeded.push(pid);
            } else {
                failed.push(pid);
            }
        }
        TerminateResult { succeeded, failed, skipped }
    }
}

#[cfg(not(target_os = "windows"))]
mod platform {
    use super::*;
    pub fn list_processes() -> Vec<ProcessInfo> { Vec::new() }
    pub fn terminate_processes(pids: &[u32]) -> TerminateResult {
        TerminateResult { succeeded: Vec::new(), failed: pids.to_vec(), skipped: Vec::new() }
    }
}

/// 列出进程及其内存占用。
#[tauri::command]
pub fn list_processes() -> Vec<ProcessInfo> {
    platform::list_processes()
}

/// 结束选中的进程以释放内存（带系统关键进程保护）。
#[tauri::command]
pub fn terminate_processes(pids: Vec<u32>) -> TerminateResult {
    platform::terminate_processes(&pids)
}
