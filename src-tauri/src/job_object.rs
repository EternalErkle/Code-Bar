//! Windows Job Object：让 PTY 里派生出的整棵进程树跟着会话一起死。
//!
//! 背景：ConPTY 起的 shell（比如 `pwsh`/`cmd`）自己又会 spawn 子进程（比如用户在
//! 终端里跑的 `python xxx.py`）。`portable_pty::Child::kill()` 只 TerminateProcess
//! 顶层的 shell，不会波及它的子孙进程——Windows 没有 POSIX 那种"进程组"概念，
//! 子进程杀死父进程后会被 init 收养，在 Windows 上则是直接被孤立，继续跑。
//! 结果就是关掉 Code Bar 之后，Task Manager 里还挂着几个孤儿 python.exe。
//!
//! 解法：每个 PTY 会话开一个 Job Object，把 shell 进程扔进去，并设置
//! `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`。这样只要满足以下任一条件，
//! 整棵进程树（shell 及其派生的所有子进程，只要没自己脱离 Job）会被内核一次杀光：
//!   1. 显式调用 `TerminateJobObject`（用户在前端点击关闭某个终端标签）
//!   2. Job Object 的最后一个句柄被关闭（我们把句柄保存在 AppHandle 状态里，
//!      应用退出、状态被清空时 Rust 自动 drop，触发这条)
//!
//! 仅 Windows 有效；macOS/Linux 上 PTY 本身通过 setsid() 建立了独立进程组，
//! `pty.rs` 用 killpg 处理整组，不需要这个模块。

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectBasicAccountingInformation,
    JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
    TerminateJobObject, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE};

/// 一个 PTY 会话的 Job Object 句柄。丢弃时内核会杀光 Job 里剩余的进程。
pub struct JobHandle(HANDLE);

// HANDLE 是内核对象句柄，没有线程亲和性；下面用到的 Job API 都可以并发调用。
unsafe impl Send for JobHandle {}
unsafe impl Sync for JobHandle {}

impl Drop for JobHandle {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}

fn last_error(step: &str) -> String {
    format!("{step}: {}", std::io::Error::last_os_error())
}

impl JobHandle {
    /// 创建 Job Object 并把给定进程放进去。
    /// 调用方应记录失败但继续运行：缺少 Job 只影响清理，不影响会话本身。
    pub fn attach(pid: u32) -> Result<Self, String> {
        unsafe {
            let raw = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if raw.is_null() {
                return Err(last_error("CreateJobObjectW"));
            }
            let job = JobHandle(raw);

            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const core::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ) == 0
            {
                return Err(last_error("SetInformationJobObject"));
            }

            let process = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
            if process.is_null() {
                return Err(last_error("OpenProcess"));
            }
            let assigned = AssignProcessToJobObject(job.0, process);
            // 先取错误信息：CloseHandle 会覆盖 GetLastError
            let error = last_error("AssignProcessToJobObject");
            CloseHandle(process);
            if assigned == 0 {
                return Err(error);
            }
            Ok(job)
        }
    }

    /// 终结 Job 里的整棵进程树。对已经清空的 Job 是空操作。
    pub fn terminate(&self) {
        unsafe {
            TerminateJobObject(self.0, 1);
        }
    }

    /// Job 里仍存活的进程数。查询失败时返回 0，避免调用方无限等待。
    pub fn active_processes(&self) -> u32 {
        unsafe {
            let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = std::mem::zeroed();
            if QueryInformationJobObject(
                self.0,
                JobObjectBasicAccountingInformation,
                &mut info as *mut _ as *mut core::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                std::ptr::null_mut(),
            ) == 0
            {
                eprintln!("[job_object] {}", last_error("QueryInformationJobObject"));
                return 0;
            }
            info.ActiveProcesses
        }
    }
}
