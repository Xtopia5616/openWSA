//! 多窗口宿主侧：每个应用窗口一个 Win32 窗口、一块帧缓冲与一条输入事件队列。
//!
//! 协议见 [客机代理协议](../../../../docs/design/guest-agent.md) 3.1：
//!
//! - 客机用 `WINDOW_CREATE` 建可信虚拟显示，`ImageReader` 取帧，`FRAME_POLL` 把脏区载荷
//!   推到数据通道（请求带载荷、应答 `accepted` 表示接收，见协议文档的说明）。
//! - 本模块只做三件事：建窗口、把 RGBA 载荷转成 BGRA 贴到窗口、把键鼠事件排进
//!   `EVENT_POLL` 队列。帧流不经过 gfxstream，也不要求运行期新增 scanout。
//! - 建显失败、15 秒一直没有首帧、或窗口被关闭时，按 [ADR-0022] 回退：关掉宿主窗口，
//!   把应用重新起回 `Display 0`。
//!
//! [ADR-0022]: ../../../../docs/adr/0022-per-app-window-frame-transport.md

use std::collections::BTreeMap;
use std::collections::VecDeque;
use std::mem::size_of;
use std::path::PathBuf;
use std::ptr;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::Once;
use std::sync::OnceLock;
use std::sync::Weak;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicI32;
use std::sync::atomic::AtomicIsize;
use std::sync::atomic::AtomicU32;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::thread;
use std::time::Duration;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::Foundation::LPARAM;
use windows_sys::Win32::Foundation::LRESULT;
use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::Foundation::WPARAM;
use windows_sys::Win32::Graphics::Gdi::BI_RGB;
use windows_sys::Win32::Graphics::Gdi::BITMAPINFO;
use windows_sys::Win32::Graphics::Gdi::BITMAPINFOHEADER;
use windows_sys::Win32::Graphics::Gdi::BLACK_BRUSH;
use windows_sys::Win32::Graphics::Gdi::BeginPaint;
use windows_sys::Win32::Graphics::Gdi::DIB_RGB_COLORS;
use windows_sys::Win32::Graphics::Gdi::EndPaint;
use windows_sys::Win32::Graphics::Gdi::FillRect;
use windows_sys::Win32::Graphics::Gdi::GetStockObject;
use windows_sys::Win32::Graphics::Gdi::HALFTONE;
use windows_sys::Win32::Graphics::Gdi::HBRUSH;
use windows_sys::Win32::Graphics::Gdi::InvalidateRect;
use windows_sys::Win32::Graphics::Gdi::PAINTSTRUCT;
use windows_sys::Win32::Graphics::Gdi::SRCCOPY;
use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
use windows_sys::Win32::Graphics::Gdi::SetBrushOrgEx;
use windows_sys::Win32::Graphics::Gdi::SetStretchBltMode;
use windows_sys::Win32::Graphics::Gdi::StretchDIBits;
use windows_sys::Win32::Graphics::Gdi::UpdateWindow;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetCapture;
use windows_sys::Win32::UI::WindowsAndMessaging::AdjustWindowRectEx;
use windows_sys::Win32::UI::WindowsAndMessaging::CREATESTRUCTW;
use windows_sys::Win32::UI::WindowsAndMessaging::CS_HREDRAW;
use windows_sys::Win32::UI::WindowsAndMessaging::CS_VREDRAW;
use windows_sys::Win32::UI::WindowsAndMessaging::CW_USEDEFAULT;
use windows_sys::Win32::UI::WindowsAndMessaging::CreateWindowExW;
use windows_sys::Win32::UI::WindowsAndMessaging::DefWindowProcW;
use windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::DispatchMessageW;
use windows_sys::Win32::UI::WindowsAndMessaging::GWLP_USERDATA;
use windows_sys::Win32::UI::WindowsAndMessaging::GetClientRect;
use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;
use windows_sys::Win32::UI::WindowsAndMessaging::GetMessageW;
use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW;
use windows_sys::Win32::UI::WindowsAndMessaging::IDC_ARROW;
use windows_sys::Win32::UI::WindowsAndMessaging::KillTimer;
use windows_sys::Win32::UI::WindowsAndMessaging::LoadCursorW;
use windows_sys::Win32::UI::WindowsAndMessaging::MSG;
use windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW;
use windows_sys::Win32::UI::WindowsAndMessaging::PostQuitMessage;
use windows_sys::Win32::UI::WindowsAndMessaging::RegisterClassExW;
use windows_sys::Win32::UI::WindowsAndMessaging::SIZE_MINIMIZED;
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOW;
use windows_sys::Win32::UI::WindowsAndMessaging::SetTimer;
use windows_sys::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW;
use windows_sys::Win32::UI::WindowsAndMessaging::ShowWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::TranslateMessage;
use windows_sys::Win32::UI::WindowsAndMessaging::WM_ACTIVATE;
use windows_sys::Win32::UI::WindowsAndMessaging::WM_CAPTURECHANGED;
use windows_sys::Win32::UI::WindowsAndMessaging::WM_CLOSE;
use windows_sys::Win32::UI::WindowsAndMessaging::WM_CREATE;
use windows_sys::Win32::UI::WindowsAndMessaging::WM_DESTROY;
use windows_sys::Win32::UI::WindowsAndMessaging::WM_DROPFILES;
use windows_sys::Win32::UI::WindowsAndMessaging::WM_KEYDOWN;
use windows_sys::Win32::UI::WindowsAndMessaging::WM_KEYUP;
use windows_sys::Win32::UI::WindowsAndMessaging::WM_LBUTTONDOWN;
use windows_sys::Win32::UI::WindowsAndMessaging::WM_LBUTTONUP;
use windows_sys::Win32::UI::WindowsAndMessaging::WM_MBUTTONDOWN;
use windows_sys::Win32::UI::WindowsAndMessaging::WM_MBUTTONUP;
use windows_sys::Win32::UI::WindowsAndMessaging::WM_MOUSEHWHEEL;
use windows_sys::Win32::UI::WindowsAndMessaging::WM_MOUSEMOVE;
use windows_sys::Win32::UI::WindowsAndMessaging::WM_MOUSEWHEEL;
use windows_sys::Win32::UI::WindowsAndMessaging::WM_NCDESTROY;
use windows_sys::Win32::UI::WindowsAndMessaging::WM_PAINT;
use windows_sys::Win32::UI::WindowsAndMessaging::WM_RBUTTONDOWN;
use windows_sys::Win32::UI::WindowsAndMessaging::WM_RBUTTONUP;
use windows_sys::Win32::UI::WindowsAndMessaging::WM_SETFOCUS;
use windows_sys::Win32::UI::WindowsAndMessaging::WM_SIZE;
use windows_sys::Win32::UI::WindowsAndMessaging::WM_TIMER;
use windows_sys::Win32::UI::WindowsAndMessaging::WM_XBUTTONDOWN;
use windows_sys::Win32::UI::WindowsAndMessaging::WM_XBUTTONUP;
use windows_sys::Win32::UI::WindowsAndMessaging::WNDCLASSEXW;
use windows_sys::Win32::UI::WindowsAndMessaging::WS_OVERLAPPEDWINDOW;

use super::bridge::BridgeState;
use super::bridge::HostCommand;

#[link(name = "shell32")]
unsafe extern "system" {
    fn DragAcceptFiles(hwnd: HWND, accept: i32);
    fn DragQueryFileW(hdrop: isize, ifile: u32, filename: *mut u16, cch: u32) -> u32;
    fn DragFinish(hdrop: isize);
}

#[link(name = "imm32")]
unsafe extern "system" {
    fn ImmGetContext(hwnd: HWND) -> isize;
    fn ImmReleaseContext(hwnd: HWND, himc: isize) -> i32;
    fn ImmGetCompositionStringW(
        himc: isize,
        index: u32,
        lpbuf: *mut core::ffi::c_void,
        dwbuflen: u32,
    ) -> i32;
}

const WM_IME_COMPOSITION_MSG: u32 = 0x010F;
const WM_IME_CHAR_MSG: u32 = 0x0286;
const GCS_RESULTSTR: u32 = 0x0800;
const WA_INACTIVE: usize = 0;
const VK_PROCESSKEY: u32 = 0xE5;
const VK_PACKET: u32 = 0xE7;

/// 多窗口模式的应用窗口默认客户区尺寸与像素密度（96 DPI 基准；实际按显示器缩放放大）。
///
/// 宽高比跟主显示（`--display phone` 的 720×1600，0.45）一致：应用窗口是"另一块手机屏"，
/// 比例跟主屏不同会让应用布局横过来一块（2026-12-05 实测：480×800 的 0.6 比例看着偏宽）。
/// 432×960 @240 dpi 对应 288×640 dp，在 100% 缩放下是个得体的窗口，200% 时放大到
/// 864×1920 物理像素、dp 不变。
pub const APP_WINDOW_WIDTH: u32 = 432;
pub const APP_WINDOW_HEIGHT: u32 = 960;
pub const APP_WINDOW_DPI: u32 = 240;

/// 当前系统 DPI 相对 96 的缩放（1.0 = 100%）。启动器已声明 per-monitor DPI 感知，
/// 窗口客户区就是物理像素，虚拟显示按同一物理尺寸创建才能 1:1 贴图、不发糊。
pub fn system_dpi_scale() -> f64 {
    // SAFETY: GetDpiForSystem 是只读查询。
    let dpi = unsafe { windows_sys::Win32::UI::HiDpi::GetDpiForSystem() };
    if dpi == 0 { 1.0 } else { f64::from(dpi) / 96.0 }
}

/// 把 96 DPI 基准的窗口尺寸换算成当前显示器的物理像素尺寸与对应像素密度。
pub fn scaled_app_window(scale: f64) -> (u32, u32, u32) {
    let factor = if scale > 0.0 { scale } else { 1.0 };
    let width = ((f64::from(APP_WINDOW_WIDTH) * factor).round() as u32).max(APP_WINDOW_WIDTH);
    let height = ((f64::from(APP_WINDOW_HEIGHT) * factor).round() as u32).max(APP_WINDOW_HEIGHT);
    let dpi = ((f64::from(APP_WINDOW_DPI) * factor).round() as u32).max(APP_WINDOW_DPI);
    (width, height, dpi)
}

/// 单条连接上排队等待 `EVENT_POLL` 取走的输入事件上限；超出时丢最旧的。
const MAX_EVENTS: usize = 512;
/// 建显命令一直没回结果时的容忍时间：客机代理没起来或回包丢了，窗口会一直黑屏。
const NO_ATTACH_FALLBACK: Duration = Duration::from_secs(20);
/// 虚拟显示建好后一直没有首帧的容忍时间；超过就按 ADR-0022 回退 `Display 0`。
/// 从 `APP_LAUNCH` 成功算起，给冷启动（dex2oat/TCG）留出时间，避免把“起得慢”当成帧流坏了。
const NO_FRAME_FALLBACK: Duration = Duration::from_secs(30);
/// 窗口缩放停止后多久才下发 `WINDOW_RESIZE`，避免拖动时反复重建虚拟显示。
const RESIZE_DEBOUNCE_MS: u32 = 150;
const RESIZE_TIMER_ID: usize = 1;
const WINDOW_CLASS: &str = "OpenWSAAppWindow";

/// Windows 滚轮一格是 120；高精度滚轮/触摸板会给出更小的增量，按格累计后再下发。
const WHEEL_DELTA: i32 = 120;
/// 未按键时的 hover 事件按这个间隔合并：坐标只要最新的一份，没必要把每个 WM_MOUSEMOVE 都排队。
const HOVER_MIN_INTERVAL_MS: u64 = 8;

/// Android `MotionEvent.BUTTON_*` 位。协议里的 `button`/`buttons` 都用这组值。
const BUTTON_PRIMARY: u32 = 1;
const BUTTON_SECONDARY: u32 = 2;
const BUTTON_TERTIARY: u32 = 4;
const BUTTON_BACK: u32 = 8;
const BUTTON_FORWARD: u32 = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowMode {
    Single,
    Multi,
}

impl WindowMode {
    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_lowercase().as_str() {
            "single" => Some(Self::Single),
            "multi" => Some(Self::Multi),
            _ => None,
        }
    }

    pub fn is_multi(self) -> bool {
        matches!(self, Self::Multi)
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Single => "single",
            Self::Multi => "multi",
        }
    }
}

/// 客机 `FRAME_POLL` 请求头里的帧元数据。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameHeader {
    pub window_id: u64,
    pub seq: u64,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    /// `[x, y, w, h]`，脏区在整帧里的像素坐标。
    pub rect: [u32; 4],
}

/// 一条待客机 `EVENT_POLL` 取走的输入事件。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WindowEvent {
    Pointer {
        window_id: u64,
        action: &'static str,
        x: i32,
        y: i32,
        button: u32,
        /// 事件发生后仍按住的键位；`move`/`hover` 用来区分拖动与悬停。
        buttons: u32,
    },
    Key {
        window_id: u64,
        keycode: i32,
        down: bool,
    },
    Wheel {
        window_id: u64,
        x: i32,
        y: i32,
        delta: i32,
        /// `false` 为竖向滚轮（`AXIS_VSCROLL`），`true` 为横向（`AXIS_HSCROLL`）。
        horizontal: bool,
    },
    Focus {
        window_id: u64,
    },
}

impl WindowEvent {
    pub fn to_json(&self) -> String {
        match self {
            Self::Pointer {
                window_id,
                action,
                x,
                y,
                button,
                buttons,
            } => format!(
                "{{\"window_id\":{window_id},\"kind\":\"pointer\",\"action\":\"{action}\",\"x\":{x},\"y\":{y},\"button\":{button},\"buttons\":{buttons}}}"
            ),
            Self::Key {
                window_id,
                keycode,
                down,
            } => format!(
                "{{\"window_id\":{window_id},\"kind\":\"key\",\"keycode\":{keycode},\"down\":{down}}}"
            ),
            Self::Wheel {
                window_id,
                x,
                y,
                delta,
                horizontal,
            } => {
                let axis = if *horizontal { "x" } else { "y" };
                format!(
                    "{{\"window_id\":{window_id},\"kind\":\"wheel\",\"x\":{x},\"y\":{y},\"delta\":{delta},\"axis\":\"{axis}\"}}"
                )
            }
            Self::Focus { window_id } => {
                format!("{{\"window_id\":{window_id},\"kind\":\"focus\"}}")
            }
        }
    }
}

#[derive(Default)]
struct FrameStore {
    width: u32,
    height: u32,
    /// BGRA，`StretchDIBits` 直接贴。
    pixels: Vec<u8>,
    last_seq: u64,
}

struct WindowShared {
    id: u64,
    package: String,
    activity: String,
    display_id: AtomicU32,
    hwnd: AtomicIsize,
    frame: Mutex<FrameStore>,
    /// Android `MotionEvent.BUTTON_*` 位掩码；左键走触摸，右键/中键走鼠标。
    buttons: AtomicU32,
    /// 最近一次下发 hover 的毫秒时间戳，用来合并未按键的移动。
    hover_ms: AtomicU64,
    /// 竖向/横向滚轮的不足一格增量，凑满 `WHEEL_DELTA` 再下发。
    wheel_y: AtomicI32,
    wheel_x: AtomicI32,
    frames: AtomicU64,
    /// 窗口在宿主建出来的时刻；连同 `attached_ms` 用来发现“建显命令没有回结果”。
    created_ms: AtomicU64,
    /// 客机回报建显成功的时刻。
    attached_ms: AtomicU64,
    /// 客机回报 `APP_LAUNCH` 成功的时刻；首帧超时从这里起算。
    launched_ms: AtomicU64,
    fallback_done: AtomicBool,
    client_width: AtomicU32,
    client_height: AtomicU32,
    /// 客机虚拟显示的像素尺寸；输入坐标从窗口客户区映射到这里。
    frame_width: AtomicU32,
    frame_height: AtomicU32,
    manager: Mutex<Weak<WindowHost>>,
}

struct WindowCtx {
    shared: Arc<WindowShared>,
}

/// 多窗口宿主：窗口注册表、输入事件队列与回退定时器。
pub struct WindowHost {
    width: u32,
    height: u32,
    dpi: u32,
    headless: bool,
    log_dir: Option<PathBuf>,
    windows: Mutex<BTreeMap<u64, Arc<WindowShared>>>,
    events: Mutex<VecDeque<WindowEvent>>,
    next_id: AtomicU64,
    state: Mutex<Option<Arc<Mutex<BridgeState>>>>,
    /// `APP_LAUNCH` 命令 id → 窗口 id，用来把启动失败映射回窗口。
    pending_launches: Mutex<BTreeMap<u64, u64>>,
    /// 应用窗口上拖入的文件；由控制通道的 `EVENT_POLL` 线程取走并走现有的
    /// `FileReceive`/`ApkInstall` 流程（与 crosvm 主窗口拖放一致）。
    drops: Mutex<VecDeque<(u64, Vec<PathBuf>)>>,
    self_ref: OnceLock<Weak<WindowHost>>,
}

impl WindowHost {
    pub fn new(
        width: u32,
        height: u32,
        dpi: u32,
        log_dir: Option<PathBuf>,
        headless: bool,
    ) -> Arc<Self> {
        let host = Arc::new(Self {
            width,
            height,
            dpi,
            headless,
            log_dir,
            windows: Mutex::new(BTreeMap::new()),
            events: Mutex::new(VecDeque::new()),
            next_id: AtomicU64::new(0),
            state: Mutex::new(None),
            pending_launches: Mutex::new(BTreeMap::new()),
            drops: Mutex::new(VecDeque::new()),
            self_ref: OnceLock::new(),
        });
        let _ = host.self_ref.set(Arc::downgrade(&host));
        if !headless {
            let weak = Arc::downgrade(&host);
            let _ = thread::Builder::new()
                .name("openwsa-window-monitor".into())
                .spawn(move || {
                    loop {
                        thread::sleep(Duration::from_millis(250));
                        let Some(host) = weak.upgrade() else {
                            return;
                        };
                        host.check_fallbacks();
                    }
                });
        }
        host
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn dpi(&self) -> u32 {
        self.dpi
    }

    /// 让窗口管理器在创建/关闭窗口时能把命令排进桥接队列。
    pub fn attach_state(&self, state: Arc<Mutex<BridgeState>>) {
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = Some(state);
    }

    /// 新建一个宿主窗口，返回窗口 id。真正的 Win32 窗口在独立线程里建。
    pub fn create(&self, package: &str, activity: &str) -> Result<u64, String> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
        let shared = Arc::new(WindowShared {
            id,
            package: package.to_string(),
            activity: activity.to_string(),
            display_id: AtomicU32::new(0),
            hwnd: AtomicIsize::new(0),
            frame: Mutex::new(FrameStore::default()),
            buttons: AtomicU32::new(0),
            hover_ms: AtomicU64::new(0),
            wheel_y: AtomicI32::new(0),
            wheel_x: AtomicI32::new(0),
            frames: AtomicU64::new(0),
            created_ms: AtomicU64::new(now_ms()),
            attached_ms: AtomicU64::new(0),
            launched_ms: AtomicU64::new(0),
            fallback_done: AtomicBool::new(false),
            client_width: AtomicU32::new(self.width),
            client_height: AtomicU32::new(self.height),
            frame_width: AtomicU32::new(0),
            frame_height: AtomicU32::new(0),
            manager: Mutex::new(self.self_ref.get().cloned().unwrap_or_default()),
        });
        self.windows
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, Arc::clone(&shared));
        self.log(&format!("create window {id} package={package}"));
        if !self.headless {
            let width = self.width;
            let height = self.height;
            let title = if activity.is_empty() {
                package.to_string()
            } else {
                format!("{package} ({activity})")
            };
            let thread_shared = Arc::clone(&shared);
            let (notify, created) = std::sync::mpsc::channel();
            if let Err(err) = thread::Builder::new()
                .name(format!("openwsa-window-{id}"))
                .spawn(move || spawn_window_thread(thread_shared, width, height, title, notify))
            {
                self.on_window_closed(id);
                return Err(format!("window_thread:{err}"));
            }
            match created.recv_timeout(Duration::from_secs(2)) {
                Ok(true) => {}
                Ok(false) | Err(_) => {
                    self.on_window_closed(id);
                    return Err("window_create_failed".to_string());
                }
            }
        }
        Ok(id)
    }

    /// 数据通道 `FRAME_POLL`：把客机推来的脏区写进窗口帧缓冲。
    pub fn accept_frame(&self, header: &FrameHeader, payload: &[u8]) -> bool {
        if !frame_header_is_valid(header, payload.len()) {
            return false;
        }
        let Some(shared) = self.window(header.window_id) else {
            return false;
        };
        {
            let mut frame = shared.frame.lock().unwrap_or_else(|e| e.into_inner());
            if header.seq <= frame.last_seq {
                return false;
            }
            if frame.width != header.width || frame.height != header.height {
                frame.width = header.width;
                frame.height = header.height;
                frame.pixels = vec![0u8; header.width as usize * header.height as usize * 4];
            }
            let [x, y, w, h] = header.rect;
            let stride = header.stride as usize;
            let rect_w = w as usize;
            for row in 0..h as usize {
                let src_start = row * stride;
                let src = &payload[src_start..src_start + rect_w * 4];
                let dst_start = ((y as usize + row) * header.width as usize + x as usize) * 4;
                let dst = &mut frame.pixels[dst_start..dst_start + rect_w * 4];
                for pixel in 0..rect_w {
                    // 客机 ImageReader 给的是 R,G,B,A；DIB 要 B,G,R,A（A 统一写 255）。
                    dst[pixel * 4] = src[pixel * 4 + 2];
                    dst[pixel * 4 + 1] = src[pixel * 4 + 1];
                    dst[pixel * 4 + 2] = src[pixel * 4];
                    dst[pixel * 4 + 3] = 255;
                }
            }
            frame.last_seq = header.seq;
        }
        shared.frame_width.store(header.width, Ordering::SeqCst);
        shared.frame_height.store(header.height, Ordering::SeqCst);
        shared.frames.fetch_add(1, Ordering::SeqCst);
        let hwnd = shared.hwnd.load(Ordering::SeqCst);
        if hwnd != 0 {
            let hwnd = hwnd as HWND;
            // SAFETY: hwnd 是窗口线程写入的有效句柄；窗口销毁后 InvalidateRect 只返回失败。
            unsafe {
                InvalidateRect(hwnd, ptr::null(), 0);
            }
        }
        true
    }

    pub fn drain_events(&self, max: usize) -> Vec<String> {
        let mut queue = self.events.lock().unwrap_or_else(|e| e.into_inner());
        let count = max.min(queue.len());
        queue.drain(..count).map(|event| event.to_json()).collect()
    }

    pub fn has_windows(&self) -> bool {
        !self
            .windows
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
    }

    /// 处理客机对 `WINDOW_CREATE` / `WINDOW_RESIZE` / `WINDOW_CLOSE` 的 `CMD_RESULT`。
    ///
    /// 建显成功：记下 `display_id` 并把 `APP_LAUNCH` 排进命令队列；失败：关窗并回退
    /// `Display 0`。同一个窗口只处理一次成功结果，后续 resize/close 的结果被忽略。
    pub fn on_command_result(
        &self,
        window_id: u64,
        ok: bool,
        display_id: Option<u32>,
        error: &str,
    ) {
        let Some(shared) = self.window(window_id) else {
            return;
        };
        if ok {
            let Some(display_id) = display_id.filter(|id| *id > 0) else {
                return;
            };
            if shared.display_id.swap(display_id, Ordering::SeqCst) == 0 {
                shared.attached_ms.store(now_ms(), Ordering::SeqCst);
                self.log(&format!(
                    "window {window_id} attached display={display_id} package={}",
                    shared.package
                ));
                self.enqueue_launch(&shared, display_id);
                // 创建窗口时的 DPI 缩放可能让客户区与默认尺寸不同；WM_TIMER 那次 resize
                // 在显示挂载前会被跳过，这里补一次，让客机显示与客户区一致。
                let client_width = shared.client_width.load(Ordering::SeqCst);
                let client_height = shared.client_height.load(Ordering::SeqCst);
                if client_width > 0
                    && client_height > 0
                    && (client_width != self.width || client_height != self.height)
                {
                    self.request_resize(window_id, client_width, client_height);
                }
            }
        } else {
            // 只有建显失败才回退：`WINDOW_RESIZE` / `WINDOW_CLOSE` 的失败结果也带
            // window_id，若一律当建显失败，拖一次窗口就会把窗口拆掉、应用踢回主屏。
            self.log(&format!("window {window_id} failed: {error}"));
            if shared.display_id.load(Ordering::SeqCst) == 0 {
                self.fallback_to_display0(&shared);
            }
        }
    }

    /// 客机回报输入注入是否可用；只记不可用的情况（画面在、点不动时唯一线索）。
    pub fn note_input(&self, window_id: u64, available: bool) {
        if !available {
            self.log(&format!(
                "window {window_id} input injection unavailable on the guest (INJECT_EVENTS or hidden API)"
            ));
        }
    }

    /// 取走一条 `APP_LAUNCH` 结果的窗口映射（由 `CMD_RESULT` 处理）。
    pub fn take_launch_window(&self, command_id: u64) -> Option<u64> {
        self.pending_launches
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&command_id)
    }

    /// `APP_LAUNCH` 结果：成功时记下启动时刻（首帧超时从这里起算），失败时关掉这个空
    /// 窗口并按 ADR-0022 回退 `Display 0`。
    pub fn on_launch_result(&self, window_id: u64, ok: bool, error: &str) {
        let Some(shared) = self.window(window_id) else {
            return;
        };
        if ok {
            shared.launched_ms.store(now_ms(), Ordering::SeqCst);
            return;
        }
        self.log(&format!(
            "window {window_id} launch failed: {error} package={}",
            shared.package
        ));
        self.fallback_to_display0(&shared);
    }

    /// 把窗口缩放到新的客户区尺寸；由 `WM_TIMER` 去抖后调用。
    pub fn request_resize(&self, window_id: u64, width: u32, height: u32) {
        let Some(shared) = self.window(window_id) else {
            return;
        };
        if shared.display_id.load(Ordering::SeqCst) == 0 || width == 0 || height == 0 {
            return;
        }
        let Some(state) = self.state() else {
            return;
        };
        let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
        guard.enqueue(HostCommand::WindowResize {
            window_id,
            width,
            height,
            dpi: self.dpi,
        });
        self.log(&format!("window {window_id} resize {width}x{height}"));
    }

    /// 窗口被用户关闭（`WM_CLOSE`）或回退时调用：移出注册表并通知客机释放虚拟显示。
    pub fn on_window_closed(&self, window_id: u64) {
        let removed = self
            .windows
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&window_id);
        let Some(shared) = removed else {
            return;
        };
        self.log(&format!(
            "close window {window_id} package={}",
            shared.package
        ));
        let Some(state) = self.state() else {
            return;
        };
        let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
        // 先停应用再释放虚拟显示：反过来，显示一移除任务就被系统挪回 Display 0，
        // 主窗口里会先闪一下那个应用再被 force-stop。建显还没成功就没有要停的实例。
        if shared.display_id.load(Ordering::SeqCst) > 0 {
            guard.enqueue(HostCommand::AppStop {
                package: shared.package.clone(),
            });
        }
        guard.enqueue(HostCommand::WindowClose { window_id });
    }

    /// 关掉所有宿主窗口（实例退出时由进程收尾，主要给测试与显式关闭用）。
    pub fn close_all(&self) {
        let ids: Vec<u64> = self
            .windows
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .copied()
            .collect();
        for id in ids {
            self.request_close(id);
        }
    }

    fn window(&self, window_id: u64) -> Option<Arc<WindowShared>> {
        self.windows
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&window_id)
            .cloned()
    }

    fn state(&self) -> Option<Arc<Mutex<BridgeState>>> {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn request_close(&self, window_id: u64) {
        let Some(shared) = self.window(window_id) else {
            return;
        };
        let hwnd = shared.hwnd.load(Ordering::SeqCst);
        if hwnd != 0 {
            // SAFETY: hwnd 由窗口线程创建；PostMessage 只是投递，不要求同线程。
            unsafe {
                PostMessageW(hwnd as HWND, WM_CLOSE, 0, 0);
            }
        } else {
            self.on_window_closed(window_id);
        }
    }

    fn enqueue_launch(&self, shared: &WindowShared, display_id: u32) {
        let Some(state) = self.state() else {
            return;
        };
        let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
        let command_id = guard.enqueue(HostCommand::AppLaunch {
            package: shared.package.clone(),
            activity: shared.activity.clone(),
            display_id,
        });
        self.pending_launches
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(command_id, shared.id);
        drop(guard);
        self.log(&format!(
            "launch {} on display {display_id} (window {}, command {command_id})",
            shared.package, shared.id
        ));
    }

    fn fallback_to_display0(&self, shared: &WindowShared) {
        if shared.fallback_done.swap(true, Ordering::SeqCst) {
            return;
        }
        self.log(&format!(
            "window {} fallback to display 0 package={}",
            shared.id, shared.package
        ));
        // 先移出注册表，后面的 WM_CLOSE 就不会再走一次 `on_window_closed` 把命令发重。
        let removed = self
            .windows
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&shared.id)
            .is_some();
        if let Some(state) = self.state() {
            let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
            if shared.display_id.load(Ordering::SeqCst) > 0 {
                guard.enqueue(HostCommand::AppStop {
                    package: shared.package.clone(),
                });
            }
            guard.enqueue(HostCommand::WindowClose {
                window_id: shared.id,
            });
            guard.enqueue(HostCommand::AppLaunch {
                package: shared.package.clone(),
                activity: shared.activity.clone(),
                display_id: 0,
            });
        }
        if removed {
            let hwnd = shared.hwnd.load(Ordering::SeqCst);
            if hwnd != 0 {
                // SAFETY: hwnd 由窗口线程创建；PostMessage 只投递消息，不要求同线程。
                unsafe {
                    PostMessageW(hwnd as HWND, WM_CLOSE, 0, 0);
                }
            }
        }
    }

    fn check_fallbacks(&self) {
        let now = now_ms();
        let attach_limit = NO_ATTACH_FALLBACK.as_millis() as u64;
        let frame_limit = NO_FRAME_FALLBACK.as_millis() as u64;
        let stale: Vec<(Arc<WindowShared>, &'static str)> = self
            .windows
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .filter(|shared| !shared.fallback_done.load(Ordering::SeqCst))
            .filter_map(|shared| {
                let created = shared.created_ms.load(Ordering::SeqCst);
                let attached = shared.attached_ms.load(Ordering::SeqCst);
                let launched = shared.launched_ms.load(Ordering::SeqCst);
                let frames = shared.frames.load(Ordering::SeqCst);
                if frames > 0 {
                    return None;
                }
                if attached == 0 {
                    // 建显命令没有任何回结果：客机代理没起来、或数据/控制回包丢了。
                    (created > 0 && now.saturating_sub(created) >= attach_limit)
                        .then_some((Arc::clone(shared), "no attach result"))
                } else if launched > 0 {
                    (now.saturating_sub(launched) >= frame_limit)
                        .then_some((Arc::clone(shared), "no first frame"))
                } else {
                    // 显示建好了但 `APP_LAUNCH` 没有回结果：同样有界，给两倍时间。
                    (now.saturating_sub(attached) >= frame_limit.saturating_mul(2))
                        .then_some((Arc::clone(shared), "no launch result"))
                }
            })
            .collect();
        for (shared, reason) in stale {
            self.log(&format!(
                "window {} {reason}, falling back to display 0",
                shared.id
            ));
            self.fallback_to_display0(&shared);
        }
    }

    fn push_event(&self, event: WindowEvent) {
        let mut queue = self.events.lock().unwrap_or_else(|e| e.into_inner());
        if queue.len() >= MAX_EVENTS {
            queue.pop_front();
        }
        queue.push_back(event);
    }

    pub(crate) fn push_pointer(
        &self,
        window_id: u64,
        action: &'static str,
        x: i32,
        y: i32,
        button: u32,
        buttons: u32,
    ) {
        if self.window(window_id).is_some() {
            self.push_event(WindowEvent::Pointer {
                window_id,
                action,
                x,
                y,
                button,
                buttons,
            });
        }
    }

    pub(crate) fn push_key(&self, window_id: u64, keycode: i32, down: bool) {
        if self.window(window_id).is_some() {
            self.push_event(WindowEvent::Key {
                window_id,
                keycode,
                down,
            });
        }
    }

    pub(crate) fn push_wheel(&self, window_id: u64, x: i32, y: i32, delta: i32, horizontal: bool) {
        if self.window(window_id).is_some() {
            self.push_event(WindowEvent::Wheel {
                window_id,
                x,
                y,
                delta,
                horizontal,
            });
        }
    }

    pub(crate) fn push_focus(&self, window_id: u64) {
        let Some(shared) = self.window(window_id) else {
            return;
        };
        let display_id = shared.display_id.load(Ordering::SeqCst);
        if let Some(state) = self.state() {
            state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .record_app_window_focus(window_id as u32, display_id);
        }
        self.push_event(WindowEvent::Focus { window_id });
    }

    pub(crate) fn record_pointer_focus(&self, window_id: u64) {
        let Some(shared) = self.window(window_id) else {
            return;
        };
        let display_id = shared.display_id.load(Ordering::SeqCst);
        if let Some(state) = self.state() {
            state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .record_app_window_focus(window_id as u32, display_id);
        }
    }

    pub(crate) fn push_ime_commit(&self, window_id: u64, text: String) {
        if text.is_empty() {
            return;
        }
        let Some(shared) = self.window(window_id) else {
            return;
        };
        let display_id = shared.display_id.load(Ordering::SeqCst);
        if let Some(state) = self.state() {
            state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push_window_ime_commit(window_id as u32, display_id, text);
        }
    }

    pub(crate) fn push_drop(&self, window_id: u64, paths: Vec<PathBuf>) {
        if self.window(window_id).is_some() && !paths.is_empty() {
            self.drops
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push_back((window_id, paths));
        }
    }

    pub(crate) fn drain_drops(&self) -> Vec<(u64, Vec<PathBuf>)> {
        self.drops
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
            .collect()
    }

    fn log(&self, line: &str) {
        let Some(dir) = &self.log_dir else {
            return;
        };
        let _ = std::fs::create_dir_all(dir);
        let Ok(mut handle) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("windows.log"))
        else {
            return;
        };
        use std::io::Write as _;
        let _ = writeln!(handle, "{line}");
    }
}

fn spawn_window_thread(
    shared: Arc<WindowShared>,
    width: u32,
    height: u32,
    title: String,
    created: std::sync::mpsc::Sender<bool>,
) {
    // SAFETY: 窗口类只注册一次；消息循环与窗口生命周期都归本线程所有。
    unsafe {
        ensure_window_class();
        let hinst = GetModuleHandleW(ptr::null());
        let class = to_wide(WINDOW_CLASS);
        let title = to_wide(&title);
        let ctx = Box::into_raw(Box::new(WindowCtx {
            shared: Arc::clone(&shared),
        }));
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: width as i32,
            bottom: height as i32,
        };
        AdjustWindowRectEx(&mut rect, WS_OVERLAPPEDWINDOW, 0, 0);
        let hwnd = CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            rect.right - rect.left,
            rect.bottom - rect.top,
            ptr::null_mut(),
            ptr::null_mut(),
            hinst,
            ctx as *const std::ffi::c_void,
        );
        if hwnd.is_null() {
            drop(Box::from_raw(ctx));
            let _ = created.send(false);
            if let Some(host) = shared
                .manager
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .upgrade()
            {
                host.log(&format!("CreateWindowExW failed for window {}", shared.id));
                host.on_window_closed(shared.id);
            }
            return;
        }
        shared.hwnd.store(hwnd as isize, Ordering::SeqCst);
        DragAcceptFiles(hwnd, 1);
        ShowWindow(hwnd, SW_SHOW);
        UpdateWindow(hwnd);
        let _ = created.send(true);

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if let Some(host) = shared
            .manager
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .upgrade()
        {
            host.on_window_closed(shared.id);
        }
    }
}

static CLASS_ONCE: Once = Once::new();

unsafe fn ensure_window_class() {
    CLASS_ONCE.call_once(|| {
        // SAFETY: 在第一个窗口线程里注册类；hInstance 取当前进程模块。
        unsafe {
            let hinst = GetModuleHandleW(ptr::null());
            let class = to_wide(WINDOW_CLASS);
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(window_proc),
                hInstance: hinst,
                hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
                hbrBackground: GetStockObject(BLACK_BRUSH) as HBRUSH,
                lpszClassName: class.as_ptr(),
                ..std::mem::zeroed()
            };
            RegisterClassExW(&wc);
        }
    });
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: 所有指针都来自 WM_CREATE 时写入的 `WindowCtx`，或 Win32 传入的消息参数。
    unsafe {
        match msg {
            WM_CREATE => {
                let create = &*(lparam as *const CREATESTRUCTW);
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
                0
            }
            WM_NCDESTROY => {
                let ctx = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowCtx;
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                if !ctx.is_null() {
                    drop(Box::from_raw(ctx));
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_PAINT => {
                paint_window(hwnd);
                0
            }
            WM_SIZE => {
                if wparam as u32 != SIZE_MINIMIZED
                    && let Some(ctx) = window_ctx(hwnd)
                {
                    let mut rect = RECT::default();
                    GetClientRect(hwnd, &mut rect);
                    if rect.right > 0 && rect.bottom > 0 {
                        ctx.shared
                            .client_width
                            .store(rect.right as u32, Ordering::SeqCst);
                        ctx.shared
                            .client_height
                            .store(rect.bottom as u32, Ordering::SeqCst);
                        SetTimer(hwnd, RESIZE_TIMER_ID, RESIZE_DEBOUNCE_MS, None);
                    }
                }
                0
            }
            WM_TIMER => {
                if wparam == RESIZE_TIMER_ID
                    && let Some(ctx) = window_ctx(hwnd)
                {
                    KillTimer(hwnd, RESIZE_TIMER_ID);
                    let width = ctx.shared.client_width.load(Ordering::SeqCst);
                    let height = ctx.shared.client_height.load(Ordering::SeqCst);
                    if let Some(host) = ctx
                        .shared
                        .manager
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .upgrade()
                    {
                        host.request_resize(ctx.shared.id, width, height);
                    }
                }
                0
            }
            WM_MOUSEMOVE => {
                if let Some(ctx) = window_ctx(hwnd) {
                    let (x, y) = map_point(ctx, lo_word(lparam), hi_word(lparam));
                    let buttons = ctx.shared.buttons.load(Ordering::SeqCst);
                    if buttons == 0 {
                        // 未按键：只要最新位置。滚轮与右键都要靠 InputDispatcher 的 hover
                        // 窗口定位，所以鼠标在窗口里移动就得把位置同步给客机。
                        let now = now_ms();
                        let last = ctx.shared.hover_ms.load(Ordering::SeqCst);
                        if now.saturating_sub(last) >= HOVER_MIN_INTERVAL_MS {
                            ctx.shared.hover_ms.store(now, Ordering::SeqCst);
                            if let Some(host) = window_ctx_manager(ctx) {
                                host.push_pointer(ctx.shared.id, "hover", x, y, 0, 0);
                            }
                        }
                    } else if let Some(host) = window_ctx_manager(ctx) {
                        host.push_pointer(ctx.shared.id, "move", x, y, 0, buttons);
                    }
                }
                0
            }
            WM_LBUTTONDOWN | WM_LBUTTONUP => {
                handle_mouse_button(hwnd, BUTTON_PRIMARY, msg == WM_LBUTTONDOWN, lparam);
                0
            }
            WM_RBUTTONDOWN | WM_RBUTTONUP => {
                handle_mouse_button(hwnd, BUTTON_SECONDARY, msg == WM_RBUTTONDOWN, lparam);
                0
            }
            WM_MBUTTONDOWN | WM_MBUTTONUP => {
                handle_mouse_button(hwnd, BUTTON_TERTIARY, msg == WM_MBUTTONDOWN, lparam);
                0
            }
            WM_XBUTTONDOWN | WM_XBUTTONUP => {
                // wParam 高字是 XBUTTON1（后退）/XBUTTON2（前进）。
                let button = match hi_word(wparam as isize) {
                    1 => BUTTON_BACK,
                    _ => BUTTON_FORWARD,
                };
                handle_mouse_button(hwnd, button, msg == WM_XBUTTONDOWN, lparam);
                0
            }
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                if let Some(ctx) = window_ctx(hwnd)
                    && let Some(host) = window_ctx_manager(ctx)
                {
                    let mut point = windows_sys::Win32::Foundation::POINT {
                        x: lo_word(lparam),
                        y: hi_word(lparam),
                    };
                    ScreenToClient(hwnd, &mut point);
                    let (x, y) = map_point(ctx, point.x, point.y);
                    let horizontal = msg == WM_MOUSEHWHEEL;
                    let counter = if horizontal {
                        &ctx.shared.wheel_x
                    } else {
                        &ctx.shared.wheel_y
                    };
                    let total = counter
                        .load(Ordering::SeqCst)
                        .saturating_add(hi_word(wparam as isize));
                    let ticks = total / WHEEL_DELTA;
                    counter.store(total - ticks * WHEEL_DELTA, Ordering::SeqCst);
                    if ticks != 0 {
                        host.push_wheel(ctx.shared.id, x, y, ticks * WHEEL_DELTA, horizontal);
                    }
                }
                0
            }
            WM_SETFOCUS => {
                if let Some(ctx) = window_ctx(hwnd)
                    && let Some(host) = window_ctx_manager(ctx)
                {
                    host.push_focus(ctx.shared.id);
                }
                0
            }
            WM_ACTIVATE => {
                if (wparam & 0xFFFF) != WA_INACTIVE
                    && let Some(ctx) = window_ctx(hwnd)
                    && let Some(host) = window_ctx_manager(ctx)
                {
                    host.push_focus(ctx.shared.id);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_KEYDOWN | WM_KEYUP => {
                let vk = wparam as u32;
                if vk != VK_PROCESSKEY
                    && vk != VK_PACKET
                    && let Some(ctx) = window_ctx(hwnd)
                    && let Some(keycode) = vk_to_android(vk)
                    && let Some(host) = window_ctx_manager(ctx)
                {
                    host.push_key(ctx.shared.id, keycode, msg == WM_KEYDOWN);
                }
                0
            }
            WM_IME_COMPOSITION_MSG => {
                if ((lparam as u32) & GCS_RESULTSTR) != 0
                    && let Some(text) = read_ime_result_string(hwnd)
                    && let Some(ctx) = window_ctx(hwnd)
                    && let Some(host) = window_ctx_manager(ctx)
                {
                    host.push_ime_commit(ctx.shared.id, text);
                    return 0;
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_IME_CHAR_MSG => {
                if let Some(ch) = char::from_u32((wparam & 0xFFFF) as u32)
                    && !ch.is_control()
                    && let Some(ctx) = window_ctx(hwnd)
                    && let Some(host) = window_ctx_manager(ctx)
                {
                    host.push_ime_commit(ctx.shared.id, ch.to_string());
                }
                0
            }
            WM_CAPTURECHANGED => {
                // 捕获被系统收走（Alt+Tab、弹窗抢焦点等）时，客机不能停在“键还按着”的状态。
                // 逐个补 up；按键掩码先清零，避免重入时再发一遍。
                if let Some(ctx) = window_ctx(hwnd) {
                    let mask = ctx.shared.buttons.swap(0, Ordering::SeqCst);
                    if mask != 0
                        && let Some(host) = window_ctx_manager(ctx)
                    {
                        let mut point = windows_sys::Win32::Foundation::POINT::default();
                        // SAFETY: 只读取当前光标位置；失败时 point 保持 (0,0)，事件仍然有意义。
                        GetCursorPos(&mut point);
                        ScreenToClient(hwnd, &mut point);
                        let (x, y) = map_point(ctx, point.x, point.y);
                        for button in [
                            BUTTON_PRIMARY,
                            BUTTON_SECONDARY,
                            BUTTON_TERTIARY,
                            BUTTON_BACK,
                            BUTTON_FORWARD,
                        ] {
                            if mask & button != 0 {
                                host.push_pointer(ctx.shared.id, "up", x, y, button, 0);
                            }
                        }
                    }
                }
                0
            }
            WM_DROPFILES => {
                if let Some(ctx) = window_ctx(hwnd)
                    && let Some(host) = window_ctx_manager(ctx)
                {
                    let hdrop = wparam as isize;
                    let count = DragQueryFileW(hdrop, u32::MAX, ptr::null_mut(), 0);
                    let mut paths = Vec::with_capacity(count as usize);
                    for index in 0..count {
                        let len = DragQueryFileW(hdrop, index, ptr::null_mut(), 0) as usize;
                        if len == 0 {
                            continue;
                        }
                        let mut buf = vec![0u16; len + 1];
                        let written =
                            DragQueryFileW(hdrop, index, buf.as_mut_ptr(), (len + 1) as u32)
                                as usize;
                        if written > 0 {
                            paths.push(PathBuf::from(String::from_utf16_lossy(&buf[..written])));
                        }
                    }
                    DragFinish(hdrop);
                    if !paths.is_empty() {
                        host.push_drop(ctx.shared.id, paths);
                    }
                }
                0
            }
            WM_CLOSE => {
                if let Some(ctx) = window_ctx(hwnd)
                    && let Some(host) = window_ctx_manager(ctx)
                {
                    host.on_window_closed(ctx.shared.id);
                }
                DestroyWindow(hwnd);
                0
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

unsafe fn window_ctx(hwnd: HWND) -> Option<&'static WindowCtx> {
    // SAFETY: 指针只在窗口存活期间有效，调用方都在窗口线程的消息处理里。
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const WindowCtx;
        ptr.as_ref()
    }
}

/// 鼠标按键状态变化：更新掩码、按住时捕获鼠标，并把 `down`/`up` 排进事件队列。
///
/// 左键仍按触摸注入（Android 应用对触摸的兼容性最好），右键/中键/侧键走鼠标源；
/// 两个路径共用同一份按键掩码，拖动时 `move` 事件据此区分触摸拖动与鼠标拖动。
unsafe fn handle_mouse_button(hwnd: HWND, button: u32, down: bool, lparam: LPARAM) {
    // SAFETY: 调用方是窗口线程的消息处理，`hwnd` 与 `lparam` 都来自 Win32。
    let Some(ctx) = (unsafe { window_ctx(hwnd) }) else {
        return;
    };
    let before = ctx.shared.buttons.load(Ordering::SeqCst);
    let after = if down {
        before | button
    } else {
        before & !button
    };
    ctx.shared.buttons.store(after, Ordering::SeqCst);
    // SAFETY: 捕获/释放的是当前窗口句柄，成对使用；释放时鼠标必定已不在任何按键上。
    unsafe {
        if down {
            SetCapture(hwnd);
        } else if after == 0 {
            ReleaseCapture();
        }
    }
    if let Some(host) = window_ctx_manager(ctx) {
        if down {
            host.record_pointer_focus(ctx.shared.id);
        }
        let (x, y) = map_point(ctx, lo_word(lparam), hi_word(lparam));
        host.push_pointer(
            ctx.shared.id,
            if down { "down" } else { "up" },
            x,
            y,
            button,
            after,
        );
    }
}

unsafe fn read_ime_result_string(hwnd: HWND) -> Option<String> {
    // SAFETY: `hwnd` 属于当前消息线程；ImmGetContext / ImmReleaseContext 成对释放。
    unsafe {
        let himc = ImmGetContext(hwnd);
        if himc == 0 {
            return None;
        }
        let bytes = ImmGetCompositionStringW(himc, GCS_RESULTSTR, ptr::null_mut(), 0);
        if bytes <= 0 {
            ImmReleaseContext(hwnd, himc);
            return None;
        }
        let units = (bytes as usize) / size_of::<u16>();
        let mut buf = vec![0u16; units];
        let copied =
            ImmGetCompositionStringW(himc, GCS_RESULTSTR, buf.as_mut_ptr().cast(), bytes as u32);
        ImmReleaseContext(hwnd, himc);
        if copied <= 0 {
            return None;
        }
        let actual_units = ((copied as usize) / size_of::<u16>()).min(buf.len());
        let text = String::from_utf16_lossy(&buf[..actual_units]);
        (!text.is_empty()).then_some(text)
    }
}

/// 把窗口客户区坐标换算成客机虚拟显示像素坐标；两者通常相等，缩放时按帧尺寸比例映射。
fn map_point(ctx: &WindowCtx, x: i32, y: i32) -> (i32, i32) {
    let client_width = ctx.shared.client_width.load(Ordering::SeqCst).max(1);
    let client_height = ctx.shared.client_height.load(Ordering::SeqCst).max(1);
    let frame_width = ctx.shared.frame_width.load(Ordering::SeqCst);
    let frame_height = ctx.shared.frame_height.load(Ordering::SeqCst);
    if frame_width == 0 || frame_height == 0 {
        return (x, y);
    }
    let mapped_x = (i64::from(x) * i64::from(frame_width) / i64::from(client_width)) as i32;
    let mapped_y = (i64::from(y) * i64::from(frame_height) / i64::from(client_height)) as i32;
    (
        mapped_x.clamp(0, frame_width as i32 - 1),
        mapped_y.clamp(0, frame_height as i32 - 1),
    )
}

fn window_ctx_manager(ctx: &WindowCtx) -> Option<Arc<WindowHost>> {
    ctx.shared
        .manager
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .upgrade()
}

unsafe fn paint_window(hwnd: HWND) {
    // SAFETY: 标准 BeginPaint/EndPaint 配对；帧缓冲在锁内读取。
    unsafe {
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        let hdc = BeginPaint(hwnd, &mut ps);
        let mut rect = RECT::default();
        GetClientRect(hwnd, &mut rect);
        let Some(ctx) = window_ctx(hwnd) else {
            EndPaint(hwnd, &ps);
            return;
        };
        let frame = ctx.shared.frame.lock().unwrap_or_else(|e| e.into_inner());
        if frame.width == 0 || frame.height == 0 {
            FillRect(hdc, &rect, GetStockObject(BLACK_BRUSH) as HBRUSH);
        } else {
            let mut info: BITMAPINFO = std::mem::zeroed();
            info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            info.bmiHeader.biWidth = frame.width as i32;
            info.bmiHeader.biHeight = -(frame.height as i32);
            info.bmiHeader.biPlanes = 1;
            info.bmiHeader.biBitCount = 32;
            info.bmiHeader.biCompression = BI_RGB;
            // HALFTONE：窗口缩放期间（帧还没跟上新尺寸）按平均值缩放，避免硬拉伸的马赛克。
            SetStretchBltMode(hdc, HALFTONE);
            SetBrushOrgEx(hdc, 0, 0, std::ptr::null_mut());
            StretchDIBits(
                hdc,
                0,
                0,
                rect.right,
                rect.bottom,
                0,
                0,
                frame.width as i32,
                frame.height as i32,
                frame.pixels.as_ptr().cast(),
                &info,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
        }
        drop(frame);
        EndPaint(hwnd, &ps);
    }
}

fn frame_header_is_valid(header: &FrameHeader, payload_len: usize) -> bool {
    let [x, y, width, height] = header.rect;
    if header.width == 0
        || header.height == 0
        || width == 0
        || height == 0
        || header.stride < width * 4
        || x + width > header.width
        || y + height > header.height
    {
        return false;
    }
    payload_len >= height as usize * header.stride as usize
}

fn lo_word(value: isize) -> i32 {
    (value as i32 & 0xffff) as i16 as i32
}

fn hi_word(value: isize) -> i32 {
    ((value as i32 >> 16) & 0xffff) as i16 as i32
}

fn to_wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// Windows 虚拟键码到 Android `KeyEvent.KEYCODE_*` 的映射；只覆盖窗口需要的基础键。
pub fn vk_to_android(vk: u32) -> Option<i32> {
    let code = match vk {
        0x08 => 67,  // VK_BACK -> KEYCODE_DEL
        0x09 => 61,  // VK_TAB -> KEYCODE_TAB
        0x0D => 66,  // VK_RETURN -> KEYCODE_ENTER
        0x1B => 111, // VK_ESCAPE -> KEYCODE_ESCAPE
        0x20 => 62,  // VK_SPACE -> KEYCODE_SPACE
        0x21 => 92,  // VK_PRIOR -> KEYCODE_PAGE_UP
        0x22 => 93,  // VK_NEXT -> KEYCODE_PAGE_DOWN
        0x23 => 123, // VK_END -> KEYCODE_MOVE_END
        0x24 => 122, // VK_HOME -> KEYCODE_MOVE_HOME
        0x25 => 21,  // VK_LEFT -> KEYCODE_DPAD_LEFT
        0x26 => 19,  // VK_UP -> KEYCODE_DPAD_UP
        0x27 => 22,  // VK_RIGHT -> KEYCODE_DPAD_RIGHT
        0x28 => 20,  // VK_DOWN -> KEYCODE_DPAD_DOWN
        0x2E => 112, // VK_DELETE -> KEYCODE_FORWARD_DEL
        vk @ 0x30..=0x39 => 7 + (vk - 0x30) as i32,
        vk @ 0x41..=0x5A => 29 + (vk - 0x41) as i32,
        _ => return None,
    };
    Some(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame_pixels(host: &WindowHost, window_id: u64) -> Vec<u8> {
        host.window(window_id)
            .unwrap()
            .frame
            .lock()
            .unwrap()
            .pixels
            .clone()
    }

    #[test]
    fn vk_mapping_covers_letters_digits_and_navigation() {
        assert_eq!(vk_to_android(0x41), Some(29));
        assert_eq!(vk_to_android(0x5A), Some(54));
        assert_eq!(vk_to_android(0x30), Some(7));
        assert_eq!(vk_to_android(0x39), Some(16));
        assert_eq!(vk_to_android(0x0D), Some(66));
        assert_eq!(vk_to_android(0x25), Some(21));
        assert_eq!(vk_to_android(0x70), None);
    }

    #[test]
    fn frame_header_validation_rejects_out_of_bounds_and_short_payload() {
        let valid = FrameHeader {
            window_id: 1,
            seq: 1,
            width: 4,
            height: 3,
            stride: 16,
            rect: [0, 0, 4, 3],
        };
        assert!(frame_header_is_valid(&valid, 48));
        assert!(!frame_header_is_valid(&valid, 47));
        assert!(!frame_header_is_valid(
            &FrameHeader {
                rect: [1, 0, 4, 3],
                ..valid
            },
            48
        ));
        assert!(!frame_header_is_valid(
            &FrameHeader { stride: 8, ..valid },
            48
        ));
    }

    #[test]
    fn accepted_frame_is_converted_to_bgra_and_stale_sequence_is_dropped() {
        let host = WindowHost::new(4, 3, 240, None, true);
        let id = host.create("com.example", "").unwrap();
        let header = FrameHeader {
            window_id: id,
            seq: 1,
            width: 4,
            height: 3,
            stride: 8,
            rect: [1, 1, 2, 1],
        };
        // 两个像素：R,G,B,A / R,G,B,A。
        let payload = [10u8, 20, 30, 40, 50, 60, 70, 80];
        assert!(host.accept_frame(&header, &payload));
        let pixels = frame_pixels(&host, id);
        let offset = (4 + 1) * 4;
        assert_eq!(
            &pixels[offset..offset + 8],
            &[30, 20, 10, 255, 70, 60, 50, 255]
        );
        assert!(!host.accept_frame(&header, &payload), "旧 seq 必须丢掉");
    }

    #[test]
    fn command_result_attaches_display_and_enqueues_launch() {
        let host = WindowHost::new(
            APP_WINDOW_WIDTH,
            APP_WINDOW_HEIGHT,
            APP_WINDOW_DPI,
            None,
            true,
        );
        let state = Arc::new(Mutex::new(BridgeState::default()));
        host.attach_state(Arc::clone(&state));
        let window_id = host.create("com.android.settings", ".Settings").unwrap();
        host.on_command_result(window_id, true, Some(3), "");
        let guard = state.lock().unwrap();
        let (_, command) = guard.commands.front().expect("应该排入 APP_LAUNCH");
        assert_eq!(
            command,
            &HostCommand::AppLaunch {
                package: "com.android.settings".into(),
                activity: ".Settings".into(),
                display_id: 3,
            }
        );
    }

    #[test]
    fn failed_create_falls_back_to_display_zero_and_closes_window() {
        let host = WindowHost::new(
            APP_WINDOW_WIDTH,
            APP_WINDOW_HEIGHT,
            APP_WINDOW_DPI,
            None,
            true,
        );
        let state = Arc::new(Mutex::new(BridgeState::default()));
        host.attach_state(Arc::clone(&state));
        let window_id = host.create("com.example", "").unwrap();
        host.on_command_result(window_id, false, None, "trusted_display_denied");
        let guard = state.lock().unwrap();
        let commands: Vec<&HostCommand> = guard.commands.iter().map(|(_, c)| c).collect();
        assert!(
            commands
                .iter()
                .any(|command| matches!(command, HostCommand::AppLaunch { display_id: 0, .. }))
        );
        assert!(
            commands
                .iter()
                .any(|command| matches!(command, HostCommand::WindowClose { .. }))
        );
        drop(guard);
        assert!(!host.has_windows());
    }

    #[test]
    fn launch_failure_falls_back_and_closes_the_window() {
        let host = WindowHost::new(
            APP_WINDOW_WIDTH,
            APP_WINDOW_HEIGHT,
            APP_WINDOW_DPI,
            None,
            true,
        );
        let state = Arc::new(Mutex::new(BridgeState::default()));
        host.attach_state(Arc::clone(&state));
        let window_id = host.create("com.example", "").unwrap();
        host.on_command_result(window_id, true, Some(5), "");
        let launch_id = {
            let guard = state.lock().unwrap();
            guard.commands.front().map(|(id, _)| *id).expect("launch")
        };
        assert_eq!(host.take_launch_window(launch_id), Some(window_id));
        host.on_launch_result(window_id, false, "no_launch_intent");
        assert!(!host.has_windows());
        let guard = state.lock().unwrap();
        assert!(
            guard.commands.iter().any(|(_, command)| matches!(
                command,
                HostCommand::AppLaunch { display_id: 0, .. }
            ))
        );
    }

    #[test]
    fn closing_an_attached_window_stops_the_guest_app() {
        let host = WindowHost::new(
            APP_WINDOW_WIDTH,
            APP_WINDOW_HEIGHT,
            APP_WINDOW_DPI,
            None,
            true,
        );
        let state = Arc::new(Mutex::new(BridgeState::default()));
        host.attach_state(Arc::clone(&state));
        let window_id = host.create("com.example", "").unwrap();
        host.on_command_result(window_id, true, Some(4), "");
        host.on_window_closed(window_id);
        let guard = state.lock().unwrap();
        let commands: Vec<&HostCommand> = guard.commands.iter().map(|(_, c)| c).collect();
        assert!(
            commands
                .iter()
                .any(|command| matches!(command, HostCommand::WindowClose { .. }))
        );
        assert!(commands.iter().any(|command| matches!(
            command,
            HostCommand::AppStop { package } if package == "com.example"
        )));
    }

    #[test]
    fn failed_resize_does_not_tear_the_window_down() {
        // WINDOW_RESIZE 的失败结果也带 window_id；它不能走建显失败的回退路径，
        // 否则拖一次窗口就把窗口拆掉、应用被踢回主屏（多窗口验收第 5 步）。
        let host = WindowHost::new(
            APP_WINDOW_WIDTH,
            APP_WINDOW_HEIGHT,
            APP_WINDOW_DPI,
            None,
            true,
        );
        let state = Arc::new(Mutex::new(BridgeState::default()));
        host.attach_state(Arc::clone(&state));
        let id = host.create("com.example", "").unwrap();
        host.on_command_result(id, true, Some(4), "");
        host.on_command_result(id, false, None, "resize_failed");
        assert!(host.has_windows(), "建显成功后的 resize 失败不应关窗");
        let guard = state.lock().unwrap();
        assert!(
            !guard.commands.iter().any(|(_, command)| matches!(
                command,
                HostCommand::AppLaunch { display_id: 0, .. }
            )),
            "resize 失败不应该把应用起回 Display 0"
        );
    }

    #[test]
    fn events_serialize_for_event_poll() {
        let host = WindowHost::new(
            APP_WINDOW_WIDTH,
            APP_WINDOW_HEIGHT,
            APP_WINDOW_DPI,
            None,
            true,
        );
        let id = host.create("com.example", "").unwrap();
        host.push_pointer(id, "down", 12, 34, 0, BUTTON_PRIMARY);
        host.push_key(id, 66, true);
        host.push_wheel(id, 5, 6, -120, false);
        let events = host.drain_events(8);
        assert_eq!(events.len(), 3);
        assert_eq!(
            events[0],
            format!(
                "{{\"window_id\":{id},\"kind\":\"pointer\",\"action\":\"down\",\"x\":12,\"y\":34,\"button\":0,\"buttons\":1}}"
            )
        );
        assert!(events[1].contains("\"kind\":\"key\""));
        assert!(events[2].contains("\"kind\":\"wheel\""));
        assert!(events[2].contains("\"axis\":\"y\""));
    }

    #[test]
    fn right_click_and_horizontal_wheel_serialize_for_event_poll() {
        let host = WindowHost::new(
            APP_WINDOW_WIDTH,
            APP_WINDOW_HEIGHT,
            APP_WINDOW_DPI,
            None,
            true,
        );
        let id = host.create("com.example", "").unwrap();
        host.push_pointer(id, "hover", 20, 30, 0, 0);
        host.push_pointer(id, "down", 20, 30, BUTTON_SECONDARY, BUTTON_SECONDARY);
        host.push_pointer(id, "up", 20, 30, BUTTON_SECONDARY, 0);
        host.push_wheel(id, 20, 30, 120, true);
        let events = host.drain_events(8);
        assert_eq!(events.len(), 4);
        assert!(events[0].contains("\"action\":\"hover\""));
        assert!(events[1].contains("\"button\":2,\"buttons\":2"));
        assert!(events[2].contains("\"button\":2,\"buttons\":0"));
        assert!(events[3].contains("\"axis\":\"x\""));
    }

    #[test]
    fn closed_window_stops_accepting_frames() {
        let host = WindowHost::new(
            APP_WINDOW_WIDTH,
            APP_WINDOW_HEIGHT,
            APP_WINDOW_DPI,
            None,
            true,
        );
        let state = Arc::new(Mutex::new(BridgeState::default()));
        host.attach_state(state);
        let id = host.create("com.example", "").unwrap();
        host.on_window_closed(id);
        let header = FrameHeader {
            window_id: id,
            seq: 1,
            width: 1,
            height: 1,
            stride: 4,
            rect: [0, 0, 1, 1],
        };
        assert!(!host.accept_frame(&header, &[1, 2, 3, 4]));
    }

    #[test]
    fn drain_events_respects_the_requested_batch() {
        let host = WindowHost::new(
            APP_WINDOW_WIDTH,
            APP_WINDOW_HEIGHT,
            APP_WINDOW_DPI,
            None,
            true,
        );
        let id = host.create("com.example", "").unwrap();
        for _ in 0..5 {
            host.push_key(id, 4, true);
        }
        assert_eq!(host.drain_events(2).len(), 2);
        assert_eq!(host.drain_events(10).len(), 3);
    }

    #[test]
    fn focus_and_ime_commit_route_via_bridge_state() {
        let host = WindowHost::new(
            APP_WINDOW_WIDTH,
            APP_WINDOW_HEIGHT,
            APP_WINDOW_DPI,
            None,
            true,
        );
        let state = Arc::new(Mutex::new(BridgeState::default()));
        host.attach_state(Arc::clone(&state));
        let w1 = host.create("com.one", "").unwrap();
        let w2 = host.create("com.two", "").unwrap();
        host.push_focus(w2);
        let events = host.drain_events(4);
        assert_eq!(
            events,
            vec![format!("{{\"window_id\":{w2},\"kind\":\"focus\"}}")]
        );
        host.push_ime_commit(w1, "wrong-window".into());
        host.push_ime_commit(w2, "中文输入".into());
        let commits = state.lock().unwrap().drain_ime_commits();
        assert_eq!(commits.len(), 1);
        assert_eq!(commits[0].window_id, Some(w2 as u32));
        assert_eq!(commits[0].text, "中文输入");
    }
}
