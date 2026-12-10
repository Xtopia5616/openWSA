//! 让客机分辨率跟随宿主窗口（Windows Subsystem for Android 的行为）。
//!
//! crosvm 的显示窗口是用户拖动的那个窗口，客机固定按 `mode=windowed[w,h]` 渲染。窗口
//! 形状一变，宿主只能把整帧等比缩放，界面跟着变大变小、看不到更多内容。这里轮询窗口
//! 客户区，尺寸稳定后做两件事：
//!
//! 1. 通过命令通道让客机代理把主屏分辨率改成同一个尺寸（代理走
//!    `IWindowManager.setForcedDisplaySize`，等价 `wm size`，只是不写持久化设置）；
//! 2. 通过 crosvm 控制通道发 `gpu resize-display`，让宿主侧的投影框切到新尺寸。
//!
//! 密度保持预设值（Phone 为 320）：窗口变大 → 客机分辨率变大 → 同一块屏放得下更多 dp，
//! 界面元素在宿主上仍是原来的物理大小，看到的是更多内容，而不是被整体放大。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::thread;
use std::thread::JoinHandle;
use std::time::Duration;
use std::time::Instant;

use super::commands;
use super::run_crosvm_control;

/// 轮询间隔：窗口拖动时 WM_SIZE 很密，这里只做粗采样，真正的去抖靠下面的稳定窗口。
const POLL_INTERVAL: Duration = Duration::from_millis(200);
/// 尺寸保持不变多久才认为用户松手了。
const SETTLE: Duration = Duration::from_millis(500);
/// 小于这个像素差视为抖动，不重设客机分辨率（避免拖动过程中反复触发）。
const MIN_DELTA: u32 = 2;
/// 客机接受的分辨率范围（与客机代理的校验保持一致）。
const MIN_SIZE: u32 = 200;
const MAX_SIZE: u32 = 8192;

pub struct DisplaySyncConfig {
    /// crosvm 进程号：主显窗口属于它。
    pub pid: u32,
    /// 客机命令管道（启动器自己的命令服务端）。
    pub command_pipe: String,
    /// crosvm 控制管道（`gpu resize-display` 的目标）。
    pub control_pipe: String,
    pub crosvm: PathBuf,
    pub log_path: PathBuf,
}

impl Clone for DisplaySyncConfig {
    fn clone(&self) -> Self {
        Self {
            pid: self.pid,
            command_pipe: self.command_pipe.clone(),
            control_pipe: self.control_pipe.clone(),
            crosvm: self.crosvm.clone(),
            log_path: self.log_path.clone(),
        }
    }
}

/// 启动同步线程。拿不到窗口时线程自己退出，不影响 VM 运行。
pub fn spawn(cfg: DisplaySyncConfig, stop: Arc<AtomicBool>) -> JoinHandle<()> {
    thread::Builder::new()
        .name("openwsa-display-sync".into())
        .spawn(move || run(&cfg, stop))
        .expect("failed to spawn the display sync thread")
}

fn run(cfg: &DisplaySyncConfig, stop: Arc<AtomicBool>) {
    let mut last_seen: Option<((u32, u32), Instant)> = None;
    let mut applied: Option<(u32, u32)> = None;
    let mut log_budget = 60u32;

    // 窗口在客机启动过程中才建立；`run-mp` 还会再起一个主 VM 进程，窗口属于它而不是
    // 启动器 spawn 的那个进程，所以先按进程树把窗口所属的 pid 认出来。
    let mut window_pid = None;
    for _ in 0..50 {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        if let Some(pid) = resolve_window_pid(cfg.pid) {
            window_pid = Some(pid);
            break;
        }
        thread::sleep(POLL_INTERVAL);
    }
    let Some(window_pid) = window_pid else {
        log(
            cfg,
            &mut log_budget,
            "no crosvm display window, display sync disabled",
        );
        return;
    };
    log(
        cfg,
        &mut log_budget,
        &format!("following the display window of pid {window_pid}"),
    );

    while !stop.load(Ordering::Relaxed) {
        let Some(size) = current_client_size(window_pid) else {
            thread::sleep(POLL_INTERVAL);
            continue;
        };
        if !(MIN_SIZE..=MAX_SIZE).contains(&size.0) || !(MIN_SIZE..=MAX_SIZE).contains(&size.1) {
            thread::sleep(POLL_INTERVAL);
            continue;
        }
        match last_seen {
            Some((previous, _)) if previous == size => (),
            _ => last_seen = Some((size, Instant::now())),
        }
        let settled = last_seen
            .map(|(_, since)| since.elapsed() >= SETTLE)
            .unwrap_or(false);
        let changed = applied
            .map(|applied| {
                applied.0.abs_diff(size.0) >= MIN_DELTA || applied.1.abs_diff(size.1) >= MIN_DELTA
            })
            .unwrap_or(true);
        if settled && changed {
            apply(cfg, size, &mut log_budget);
            applied = Some(size);
        }
        thread::sleep(POLL_INTERVAL);
    }
}

fn apply(cfg: &DisplaySyncConfig, size: (u32, u32), log_budget: &mut u32) {
    let (width, height) = size;
    log(
        cfg,
        log_budget,
        &format!("window client {width}x{height}: resizing the guest display"),
    );
    let request = commands::display_size_request(width, height);
    if let Err(err) = commands::send_request(&cfg.command_pipe, &request) {
        log(cfg, log_budget, &format!("DISPLAY_SIZE failed: {err}"));
        return;
    }
    // 客机应用新模式要一点时间：先让它跑起来，再把宿主投影框切过去，
    // 免得中间那一帧被拉伸。
    thread::sleep(Duration::from_millis(250));
    let args = vec![
        "gpu".to_string(),
        "resize-display".to_string(),
        cfg.control_pipe.clone(),
        "--display-id".to_string(),
        "0".to_string(),
        "--width".to_string(),
        width.to_string(),
        "--height".to_string(),
        height.to_string(),
    ];
    match run_crosvm_control(&cfg.crosvm, &args) {
        Ok(out) if !out.trim().is_empty() => {
            log(cfg, log_budget, &format!("resize-display: {}", out.trim()))
        }
        Ok(_) => (),
        Err(err) => log(cfg, log_budget, &format!("resize-display failed: {err}")),
    }
}

fn log(cfg: &DisplaySyncConfig, budget: &mut u32, line: &str) {
    if *budget == 0 {
        return;
    }
    *budget -= 1;
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&cfg.log_path)
        .and_then(|mut file| {
            use std::io::Write;
            writeln!(file, "[display-sync] {line}")
        });
}

/// 主显窗口的客户区尺寸（物理像素）。窗口最小化或还没创建时返回 `None`。
fn current_client_size(window_pid: u32) -> Option<(u32, u32)> {
    let parents = HashMap::new();
    scan_windows(WindowPidFilter::Exact(window_pid), &parents)
        .best
        .map(|(width, height)| (width as u32, height as u32))
}

/// 找出属于 `vmm_pid` 进程树的显示窗口，返回窗口所属进程的 pid。
fn resolve_window_pid(vmm_pid: u32) -> Option<u32> {
    let parents = process_parents();
    scan_windows(WindowPidFilter::Descendant(vmm_pid), &parents).window_pid
}

enum WindowPidFilter {
    Exact(u32),
    /// 进程树里的任意进程（crosvm `run-mp` 的主 VM 进程是启动器 spawn 的子进程）。
    Descendant(u32),
}

struct EnumParams<'a> {
    pid_filter: WindowPidFilter,
    parents: &'a HashMap<u32, u32>,
    best: Option<(i32, i32)>,
    best_area: i64,
    window_pid: Option<u32>,
}

fn scan_windows(pid_filter: WindowPidFilter, parents: &HashMap<u32, u32>) -> EnumParams<'_> {
    let mut params = EnumParams {
        pid_filter,
        parents,
        best: None,
        best_area: 0,
        window_pid: None,
    };
    // SAFETY: 回调只写 params 里的字段，调用期间 params 一直有效。
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::EnumWindows(
            Some(enum_window_proc),
            &mut params as *mut EnumParams as isize,
        );
    }
    params
}

/// pid → 父 pid。只用来判断窗口属于哪棵进程树。
fn process_parents() -> HashMap<u32, u32> {
    use windows_sys::Win32::System::Diagnostics::ToolHelp::CreateToolhelp32Snapshot;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::PROCESSENTRY32W;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::Process32FirstW;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::Process32NextW;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::TH32CS_SNAPPROCESS;

    let mut parents = HashMap::new();
    // SAFETY: 快照句柄只在本函数里使用，读完即关；结构体按文档置 null 并写 cbSize。
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
            return parents;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snapshot, &mut entry);
        while ok != 0 {
            parents.insert(entry.th32ProcessID, entry.th32ParentProcessID);
            ok = Process32NextW(snapshot, &mut entry);
        }
        windows_sys::Win32::Foundation::CloseHandle(snapshot);
    }
    parents
}

fn is_descendant(pid: u32, ancestor: u32, parents: &HashMap<u32, u32>) -> bool {
    let mut current = pid;
    for _ in 0..16 {
        if current == ancestor {
            return true;
        }
        match parents.get(&current) {
            Some(parent) if *parent != 0 && *parent != current => current = *parent,
            _ => return false,
        }
    }
    false
}

unsafe extern "system" fn enum_window_proc(
    hwnd: windows_sys::Win32::Foundation::HWND,
    lparam: windows_sys::Win32::Foundation::LPARAM,
) -> windows_sys::core::BOOL {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetClientRect;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
    use windows_sys::Win32::UI::WindowsAndMessaging::IsIconic;
    use windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible;

    // SAFETY: lparam 来自 `scan_windows`，指向该函数栈上的 `EnumParams`，调用期间有效。
    let params = unsafe { &mut *(lparam as *mut EnumParams) };
    let mut owner = 0u32;
    // SAFETY: hwnd 由系统传给回调，调用是只读查询。
    unsafe { GetWindowThreadProcessId(hwnd, &mut owner) };
    let matched = match params.pid_filter {
        WindowPidFilter::Exact(pid) => owner == pid,
        WindowPidFilter::Descendant(pid) => is_descendant(owner, pid, params.parents),
    };
    if !matched {
        return 1;
    }
    // SAFETY: 只读查询。
    if unsafe { IsWindowVisible(hwnd) } == 0 || unsafe { IsIconic(hwnd) } != 0 {
        return 1;
    }
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: 只读查询，rect 是本帧的局部变量。
    if unsafe { GetClientRect(hwnd, &mut rect) } == 0 {
        return 1;
    }
    let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
    let area = i64::from(width.max(0)) * i64::from(height.max(0));
    // 主显窗口按客机分辨率建立，进程里其它窗口都是 1x1，取客户区最大的那个。
    if area > params.best_area {
        params.best_area = area;
        params.best = Some((width, height));
        params.window_pid = Some(owner);
    }
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiny_size_changes_are_treated_as_jitter() {
        let applied = (900u32, 1000u32);
        let same = (901u32, 1001u32);
        assert!(applied.0.abs_diff(same.0) < MIN_DELTA);
        assert!(applied.1.abs_diff(same.1) < MIN_DELTA);
        let resized = (1024u32, 1000u32);
        assert!(applied.0.abs_diff(resized.0) >= MIN_DELTA);
    }

    #[test]
    fn display_size_request_carries_both_dimensions() {
        assert_eq!(
            commands::display_size_request(900, 1000),
            "{\"op\":\"DISPLAY_SIZE\",\"width\":900,\"height\":1000}"
        );
    }

    #[test]
    fn descendants_are_matched_through_the_parent_chain() {
        let mut parents = HashMap::new();
        parents.insert(11, 10);
        parents.insert(10, 1);
        assert!(is_descendant(11, 1, &parents));
        assert!(is_descendant(10, 1, &parents));
        assert!(!is_descendant(12, 1, &parents));
        assert!(!is_descendant(11, 99, &parents));
    }
}
