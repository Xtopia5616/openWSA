//! 宿主摄像头转发（M6）：通过 Windows Media Foundation 枚举视频采集设备，
//! 支持 `openwsa camera push` 推送静态帧，也支持客机连续视频流
//! （`CAMERA_STREAM_START(source=host)` → 数据通道 `CAMERA_PULL`）的实时帧源。
//!
//! 实时帧源用 ffmpeg 的 dshow 采集（与视频解码同一条"外部 ffmpeg 子进程"边界，
//! 见 ADR-0024）：`ffmpeg -f dshow -i video=<设备> -vf scale=W:H -pix_fmt
//! yuyv422 -f rawvideo pipe:1`。输出尺寸由 `scale` 强制到客机要的 v4l2 尺寸，
//! 这样客机 `V4l2Sink` 拿到的 YUYV 帧长恰好 `W*H*2`（它按这个长度校验）。

use std::collections::VecDeque;
use std::ffi::c_void;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{FreeLibrary, HMODULE};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

use super::bridge::json_escape;
use super::video_ffmpeg::resolve_ffmpeg;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CameraDeviceInfo {
    pub index: usize,
    pub name: String,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

// MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE = {C60AC5FE-252A-478F-A0EF-BC8FA5F7CAD3}
const MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE: Guid = Guid {
    data1: 0xc60a_c5fe,
    data2: 0x252a,
    data3: 0x478f,
    data4: [0xa0, 0xef, 0xbc, 0x8f, 0xa5, 0xf7, 0xca, 0xd3],
};

// MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID = {8AC3587A-4AE7-42D8-99E0-0A6013EEF90F}
const MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID: Guid = Guid {
    data1: 0x8ac3_587a,
    data2: 0x4ae7,
    data3: 0x42d8,
    data4: [0x99, 0xe0, 0x0a, 0x60, 0x13, 0xee, 0xf9, 0x0f],
};

// MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME = {60D0E559-52F8-4FA2-BBCE-ACDB34A8EC01}
const MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME: Guid = Guid {
    data1: 0x60d0_e559,
    data2: 0x52f8,
    data3: 0x4fa2,
    data4: [0xbb, 0xce, 0xac, 0xdb, 0x34, 0xa8, 0xec, 0x01],
};

const MF_VERSION: u32 = 0x0002_0070;

type FnCoInitializeEx = unsafe extern "system" fn(*mut c_void, u32) -> i32;
type FnCoTaskMemFree = unsafe extern "system" fn(*mut c_void);
type FnMfStartup = unsafe extern "system" fn(u32, u32) -> i32;
type FnMfShutdown = unsafe extern "system" fn() -> i32;
type FnMfCreateAttributes = unsafe extern "system" fn(*mut *mut c_void, u32) -> i32;
type FnMfEnumDeviceSources =
    unsafe extern "system" fn(*mut c_void, *mut *mut *mut c_void, *mut u32) -> i32;

/// 使用 Media Foundation 枚举当前 Windows 主机上可用的视频捕获设备（摄像头）。
pub fn enumerate_cameras() -> Result<Vec<CameraDeviceInfo>, String> {
    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    // SAFETY: 动态加载系统 DLL 并按官方 Win32/Media Foundation 函数签名调用，结束时释放所有 COM 接口与 DLL 句柄。
    unsafe {
        let ole32 = LoadLibraryW(to_wide("ole32.dll").as_ptr());
        let mfplat = LoadLibraryW(to_wide("mfplat.dll").as_ptr());
        let mf = LoadLibraryW(to_wide("mf.dll").as_ptr());
        if ole32.is_null() || mfplat.is_null() || mf.is_null() {
            if !mf.is_null() {
                FreeLibrary(mf);
            }
            if !mfplat.is_null() {
                FreeLibrary(mfplat);
            }
            if !ole32.is_null() {
                FreeLibrary(ole32);
            }
            return Err("无法加载 Windows Media Foundation (mfplat.dll/mf.dll)".to_string());
        }

        let res = (|| -> Result<Vec<CameraDeviceInfo>, String> {
            unsafe fn proc_ptr(m: HMODULE, sym: &'static [u8]) -> Result<*const c_void, String> {
                // SAFETY: 调用方确保模块句柄有效且 `sym` 以 NUL 结尾。
                let p = unsafe { GetProcAddress(m, sym.as_ptr()) }
                    .ok_or_else(|| format!("缺少符号 {}", String::from_utf8_lossy(sym)))?;
                Ok(p as *const c_void)
            }
            let co_init: FnCoInitializeEx =
                std::mem::transmute(proc_ptr(ole32, b"CoInitializeEx\0")?);
            let co_free: FnCoTaskMemFree =
                std::mem::transmute(proc_ptr(ole32, b"CoTaskMemFree\0")?);
            let mf_startup: FnMfStartup = std::mem::transmute(proc_ptr(mfplat, b"MFStartup\0")?);
            let mf_shutdown: FnMfShutdown = std::mem::transmute(proc_ptr(mfplat, b"MFShutdown\0")?);
            let mf_attrs: FnMfCreateAttributes =
                std::mem::transmute(proc_ptr(mfplat, b"MFCreateAttributes\0")?);
            let mf_enum: FnMfEnumDeviceSources =
                std::mem::transmute(proc_ptr(mf, b"MFEnumDeviceSources\0")?);

            let _ = co_init(std::ptr::null_mut(), 0); // COINIT_MULTITHREADED
            let hr = mf_startup(MF_VERSION, 0);
            if hr < 0 {
                return Err(format!("MFStartup 失败: 0x{:08X}", hr as u32));
            }

            let mut attrs: *mut c_void = std::ptr::null_mut();
            let mut devices: *mut *mut c_void = std::ptr::null_mut();
            let mut count: u32 = 0;

            let list_res = (|| -> Result<Vec<CameraDeviceInfo>, String> {
                let hr_a = mf_attrs(&mut attrs, 1);
                if hr_a < 0 || attrs.is_null() {
                    return Err(format!("MFCreateAttributes 失败: 0x{:08X}", hr_a as u32));
                }
                // IMFAttributes::SetGUID 是 vtable 第 24 槽
                let vtbl = *(attrs as *const *const usize);
                let set_guid: unsafe extern "system" fn(
                    *mut c_void,
                    *const Guid,
                    *const Guid,
                ) -> i32 = std::mem::transmute(*vtbl.add(24));
                let hr_g = set_guid(
                    attrs,
                    &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
                    &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
                );
                if hr_g < 0 {
                    return Err(format!("SetGUID(VIDCAP) 失败: 0x{:08X}", hr_g as u32));
                }

                let hr_e = mf_enum(attrs, &mut devices, &mut count);
                if hr_e < 0 {
                    return Err(format!("MFEnumDeviceSources 失败: 0x{:08X}", hr_e as u32));
                }

                let mut out = Vec::with_capacity(count as usize);
                for idx in 0..count as usize {
                    let dev = *devices.add(idx);
                    if dev.is_null() {
                        continue;
                    }
                    let dev_vtbl = *(dev as *const *const usize);
                    // IMFActivate::GetAllocatedString 是 vtable 第 13 槽（继承自 IMFAttributes）
                    let get_alloc_str: unsafe extern "system" fn(
                        *mut c_void,
                        *const Guid,
                        *mut *mut u16,
                        *mut u32,
                    ) -> i32 = std::mem::transmute(*dev_vtbl.add(13));
                    let mut wide: *mut u16 = std::ptr::null_mut();
                    let mut len: u32 = 0;
                    let hr_s = get_alloc_str(
                        dev,
                        &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME,
                        &mut wide,
                        &mut len,
                    );
                    let name = if hr_s >= 0 && !wide.is_null() {
                        let slice = std::slice::from_raw_parts(wide, len as usize);
                        let s = String::from_utf16_lossy(slice);
                        co_free(wide.cast());
                        s
                    } else {
                        format!("Camera {idx}")
                    };
                    let release: unsafe extern "system" fn(*mut c_void) -> u32 =
                        std::mem::transmute(*dev_vtbl.add(2));
                    release(dev);
                    out.push(CameraDeviceInfo { index: idx, name });
                }
                Ok(out)
            })();

            if !devices.is_null() {
                co_free(devices.cast());
            }
            if !attrs.is_null() {
                let vtbl = *(attrs as *const *const usize);
                let release: unsafe extern "system" fn(*mut c_void) -> u32 =
                    std::mem::transmute(*vtbl.add(2));
                release(attrs);
            }
            let _ = mf_shutdown();
            list_res
        })();

        FreeLibrary(mf);
        FreeLibrary(mfplat);
        FreeLibrary(ole32);
        res
    }
}

/// 生成供单元测试或无实体摄像头主机使用的标准 SVG/BMP 占位帧，或读取指定图片。
pub fn load_or_generate_frame(image_path: Option<&Path>) -> Result<(String, Vec<u8>), String> {
    if let Some(path) = image_path {
        let bytes = std::fs::read(path)
            .map_err(|e| format!("读取摄像头输入图片 {} 失败: {e}", path.display()))?;
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("camera_frame.jpg")
            .to_string();
        return Ok((name, bytes));
    }
    Ok((
        "openwsa_camera_probe.bmp".to_string(),
        build_test_bmp(64, 48),
    ))
}

fn build_test_bmp(w: u32, h: u32) -> Vec<u8> {
    let row_bytes = (w * 3).div_ceil(4) * 4;
    let pixel_bytes = row_bytes * h;
    let file_size = 54 + pixel_bytes;
    let mut buf = Vec::with_capacity(file_size as usize);
    buf.extend_from_slice(b"BM");
    buf.extend_from_slice(&file_size.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&54u32.to_le_bytes());
    buf.extend_from_slice(&40u32.to_le_bytes());
    buf.extend_from_slice(&(w as i32).to_le_bytes());
    buf.extend_from_slice(&(h as i32).to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&24u16.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&pixel_bytes.to_le_bytes());
    buf.extend_from_slice(&[0; 16]);
    for y in 0..h {
        for x in 0..w {
            buf.push(((x * 255) / w.max(1)) as u8);
            buf.push(((y * 255) / h.max(1)) as u8);
            buf.push(0x40);
        }
        while (buf.len() - 54) % (row_bytes as usize) != 0 {
            buf.push(0);
        }
    }
    buf
}

pub fn devices_to_json(devices: &[CameraDeviceInfo]) -> String {
    let items: Vec<String> = devices
        .iter()
        .map(|d| {
            format!(
                "{{\"index\":{},\"name\":{}}}",
                d.index,
                json_escape(&d.name)
            )
        })
        .collect();
    format!("[{}]", items.join(","))
}

// ---------------------------------------------------------------------------
// 连续帧源：客机 `CAMERA_STREAM_START(source=host)` 时由数据通道 `CAMERA_PULL`
// 按需取"比客机 seq 新"的最新一帧。
// ---------------------------------------------------------------------------

/// 抓流的配置。`width`/`height` 是**输出**尺寸（不是摄像头原生分辨率）：
/// 原生格式/分辨率不合用时由 ffmpeg 的 `scale` 滤镜转成 YUYV 的 W×H。
#[derive(Clone, Debug)]
pub struct CameraStreamConfig {
    pub device: Option<String>,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

impl CameraStreamConfig {
    pub fn frame_bytes(&self) -> usize {
        (self.width as usize) * (self.height as usize) * 2
    }
}

struct LatestFrame {
    seq: u64,
    data: Vec<u8>,
}

struct StreamState {
    latest: Mutex<LatestFrame>,
    ready: Condvar,
    stop: AtomicBool,
    error: Mutex<Option<String>>,
    child: Mutex<Option<Child>>,
    stderr_tail: Arc<Mutex<VecDeque<String>>>,
}

impl StreamState {
    fn first_error(&self) -> Option<String> {
        self.error.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn latest_seq(&self) -> u64 {
        self.latest.lock().unwrap_or_else(|e| e.into_inner()).seq
    }
}

/// 一个正在运行的摄像头帧源。`pull()` 取帧，`stop()`/Drop 结束采集。
pub struct CameraStreamHandle {
    state: Arc<StreamState>,
}

impl CameraStreamHandle {
    fn from_reader(
        mut reader: impl Read + Send + 'static,
        frame_bytes: usize,
        child: Option<Child>,
        stderr_tail: Arc<Mutex<VecDeque<String>>>,
    ) -> Self {
        let state = Arc::new(StreamState {
            latest: Mutex::new(LatestFrame {
                seq: 0,
                data: Vec::new(),
            }),
            ready: Condvar::new(),
            stop: AtomicBool::new(false),
            error: Mutex::new(None),
            child: Mutex::new(child),
            stderr_tail,
        });
        let thread_state = Arc::clone(&state);
        std::thread::Builder::new()
            .name("openwsa-camera-capture".into())
            .spawn(move || {
                let mut scratch = vec![0u8; frame_bytes];
                loop {
                    if thread_state.stop.load(Ordering::Relaxed) {
                        return;
                    }
                    match reader.read_exact(&mut scratch) {
                        Ok(()) => {
                            {
                                let mut latest = thread_state
                                    .latest
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner());
                                latest.seq += 1;
                                latest.data.clear();
                                latest.data.extend_from_slice(&scratch);
                            }
                            thread_state.ready.notify_all();
                        }
                        Err(err) => {
                            if !thread_state.stop.load(Ordering::Relaxed) {
                                let tail = thread_state
                                    .stderr_tail
                                    .lock()
                                    .map(|lines| {
                                        lines.iter().cloned().collect::<Vec<_>>().join(" | ")
                                    })
                                    .unwrap_or_default();
                                let message = if tail.is_empty() {
                                    format!("摄像头采集中断: {err}")
                                } else {
                                    format!("摄像头采集中断: {err}: {tail}")
                                };
                                *thread_state.error.lock().unwrap_or_else(|e| e.into_inner()) =
                                    Some(message);
                                thread_state.ready.notify_all();
                            }
                            return;
                        }
                    }
                }
            })
            .expect("无法创建摄像头采集线程");
        Self { state }
    }

    /// 取比 `after_seq` 新的一帧，最多等 `wait_ms`（上限 1 s，与客机 `wait_ms`
    /// 的用法一致：30 fps 约 66 ms）。帧是"取走"的——同一个帧不会发给两次
    /// `CAMERA_PULL`；客机慢时直接跳到最新帧，不补帧。流结束/采集失败返回错误，
    /// 客机据此计数并在 50 次失败后停流。
    pub fn pull(&self, after_seq: u64, wait_ms: u64) -> Result<Option<(u64, Vec<u8>)>, String> {
        let deadline = Instant::now() + Duration::from_millis(wait_ms.min(1000));
        loop {
            if let Some(err) = self.state.first_error() {
                return Err(err);
            }
            {
                let mut latest = self.state.latest.lock().unwrap_or_else(|e| e.into_inner());
                if latest.seq > after_seq && !latest.data.is_empty() {
                    let seq = latest.seq;
                    let data = std::mem::take(&mut latest.data);
                    return Ok(Some((seq, data)));
                }
            }
            if self.state.stop.load(Ordering::Relaxed) {
                return Err("摄像头流已停止".to_string());
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Ok(None);
            }
            let guard = self.state.latest.lock().unwrap_or_else(|e| e.into_inner());
            let _ = self.state.ready.wait_timeout(guard, remaining);
        }
    }

    /// 等第一帧（启动校验用）；`CAMERA_STREAM_START` 在拿到它之前不回报成功，
    /// 否则设备名写错/被占用时 CLI 会误报 ok。
    pub fn wait_first_frame(&self, timeout: Duration) -> Result<(), String> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(err) = self.state.first_error() {
                return Err(err);
            }
            if self.state.latest_seq() > 0 {
                return Ok(());
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(
                    "摄像头 3 秒内没有出帧（设备被占用、设备名不对或格式不支持）".to_string(),
                );
            }
            let guard = self.state.latest.lock().unwrap_or_else(|e| e.into_inner());
            let _ = self
                .state
                .ready
                .wait_timeout(guard, remaining.min(Duration::from_millis(50)));
        }
    }

    pub fn stop(&mut self) {
        self.state.stop.store(true, Ordering::Relaxed);
        if let Some(mut child) = self
            .state
            .child
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.state.ready.notify_all();
    }
}

impl Drop for CameraStreamHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 启动摄像头连续帧源（ffmpeg dshow → rawvideo yuyv422 管道）。
///
/// 返回时只保证进程已启动；用 [`CameraStreamHandle::wait_first_frame`] 等首帧。
pub fn start_camera_stream(cfg: &CameraStreamConfig) -> Result<CameraStreamHandle, String> {
    if cfg.width < 16 || cfg.height < 16 || cfg.width > 4096 || cfg.height > 4096 {
        return Err(format!(
            "摄像头流尺寸不合法: {}x{}（要求 16..=4096）",
            cfg.width, cfg.height
        ));
    }
    let ffmpeg = resolve_ffmpeg().ok_or_else(|| {
        "没有找到 ffmpeg：摄像头连续帧用 ffmpeg 的 dshow 采集（设置 OPENWSA_FFMPEG 或放进 PATH）"
            .to_string()
    })?;
    let device = match cfg.device.as_deref() {
        Some(name) if !name.is_empty() => name.to_string(),
        _ => {
            let devices = enumerate_cameras()?;
            devices
                .into_iter()
                .next()
                .map(|d| d.name)
                .ok_or_else(|| "本机没有可用的摄像头".to_string())?
        }
    };
    let scale = format!("scale={}:{}", cfg.width, cfg.height);
    let mut command = Command::new(&ffmpeg);
    command
        .args([
            "-hide_banner",
            "-nostats",
            "-loglevel",
            "error",
            "-f",
            "dshow",
            "-i",
        ])
        .arg(format!("video={device}"))
        .args([
            "-vf",
            &scale,
            "-pix_fmt",
            "yuyv422",
            "-an",
            "-sn",
            "-dn",
            "-r",
            &cfg.fps.to_string(),
            "-f",
            "rawvideo",
            "pipe:1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    eprintln!("camera capture: {command:?}");
    let mut child = command
        .spawn()
        .map_err(|e| format!("启动 ffmpeg 抓摄像头（{device}）失败: {e}"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "ffmpeg 没有 stdout".to_string())?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| "ffmpeg 没有 stderr".to_string())?;
    let tail = Arc::new(Mutex::new(VecDeque::new()));
    let tail_reader = Arc::clone(&tail);
    std::thread::spawn(move || {
        let reader = BufReader::new(stderr);
        for line in reader.lines().map_while(Result::ok) {
            if let Ok(mut lines) = tail_reader.lock() {
                if lines.len() >= 8 {
                    lines.pop_front();
                }
                lines.push_back(line);
            }
        }
    });
    Ok(CameraStreamHandle::from_reader(
        stdout,
        cfg.frame_bytes(),
        Some(child),
        tail,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_valid_bmp_probe_frame() {
        let (name, data) = load_or_generate_frame(None).unwrap();
        assert_eq!(name, "openwsa_camera_probe.bmp");
        assert!(data.starts_with(b"BM"));
        assert_eq!(data.len(), 54 + 64 * 3 * 48);
    }

    #[test]
    fn mf_enumeration_runs_without_crashing() {
        // 本机可能有摄像头也可能没有，但 Media Foundation 初始化与枚举必须安全返回而不崩溃。
        let res = enumerate_cameras();
        assert!(res.is_ok(), "enumerate_cameras failed: {:?}", res.err());
    }

    /// 测试用帧源：按 `Read` 语义从通道取帧，模拟摄像头 stdout 的节奏。
    struct ChannelReader {
        rx: std::sync::mpsc::Receiver<Vec<u8>>,
        pending: Vec<u8>,
        offset: usize,
    }

    impl Read for ChannelReader {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.offset >= self.pending.len() {
                match self.rx.recv() {
                    Ok(frame) => {
                        self.pending = frame;
                        self.offset = 0;
                    }
                    Err(_) => return Ok(0),
                }
            }
            let n = (self.pending.len() - self.offset).min(buf.len());
            buf[..n].copy_from_slice(&self.pending[self.offset..self.offset + n]);
            self.offset += n;
            Ok(n)
        }
    }

    fn fake_stream(frame_bytes: usize) -> (std::sync::mpsc::Sender<Vec<u8>>, CameraStreamHandle) {
        let (tx, rx) = std::sync::mpsc::channel();
        let reader = ChannelReader {
            rx,
            pending: Vec::new(),
            offset: 0,
        };
        let handle = CameraStreamHandle::from_reader(
            reader,
            frame_bytes,
            None,
            Arc::new(Mutex::new(VecDeque::new())),
        );
        (tx, handle)
    }

    #[test]
    fn camera_pull_serves_only_newer_frames_and_latest_wins() {
        const FRAME: usize = 4 * 2 * 2; // 4x2 YUYV
        let (tx, mut handle) = fake_stream(FRAME);

        let frame1: Vec<u8> = (0..FRAME as u8).collect();
        tx.send(frame1.clone()).unwrap();
        handle
            .wait_first_frame(Duration::from_secs(2))
            .expect("第一帧应就绪");
        let (seq, data) = handle.pull(0, 100).expect("pull").expect("应有新帧");
        assert_eq!(data, frame1);
        assert_eq!(seq, 1);

        // 没有更新的帧：等到超时返回空，而不是重发上一帧。
        let started = Instant::now();
        assert!(handle.pull(1, 60).expect("pull").is_none());
        assert!(started.elapsed() >= Duration::from_millis(40));

        // 客机慢时直接跳到最新帧（不补帧），seq 单调递增。采集线程与 pull 并发：
        // 第二次 pull 可能先拿到 frame2、下一次才拿到 frame3，两种都不算错。
        let frame2: Vec<u8> = (100..100 + FRAME as u8).collect();
        let frame3: Vec<u8> = (0..FRAME).map(|i| i as u8 ^ 0x5a).collect();
        tx.send(frame2.clone()).unwrap();
        tx.send(frame3.clone()).unwrap();
        let (mut seq, mut data) = handle.pull(1, 500).expect("pull").expect("应有新帧");
        assert!((seq == 2 && data == frame2) || (seq == 3 && data == frame3));
        while seq < 3 {
            let (next_seq, next_data) = handle.pull(seq, 500).expect("pull").expect("应有新帧");
            assert_eq!(next_seq, seq + 1);
            seq = next_seq;
            data = next_data;
        }
        assert_eq!(seq, 3);
        assert_eq!(data, frame3);

        // 采集端断开：pull 报错（客机据此计数，50 次后停流）。
        drop(tx);
        let err = loop {
            match handle.pull(3, 200) {
                Ok(Some(_)) => continue,
                Ok(None) => continue,
                Err(err) => break err,
            }
        };
        assert!(err.contains("摄像头采集中断"), "{err}");
        handle.stop();
    }

    #[test]
    fn camera_stream_start_fails_loudly_when_the_source_exits() {
        // 读端立即 EOF：等价于 ffmpeg 启动失败（设备名错/被占用），
        // wait_first_frame 必须把 stderr 尾巴带出来，而不是一直等到超时。
        let reader = std::io::Cursor::new(Vec::<u8>::new());
        let mut tail = VecDeque::new();
        tail.push_back("Could not find video device with name [nope]".to_string());
        let handle = CameraStreamHandle::from_reader(reader, 64, None, Arc::new(Mutex::new(tail)));
        let err = handle
            .wait_first_frame(Duration::from_secs(2))
            .expect_err("应报采集失败");
        assert!(err.contains("Could not find video device"), "{err}");
    }

    #[test]
    fn captures_real_camera_when_available() {
        // 参考机上有实体摄像头时做一次真实采集；没有 ffmpeg/摄像头/设备被占用就跳过，
        // 不让 CI 因环境差异挂掉。
        let Ok(devices) = enumerate_cameras() else {
            eprintln!("跳过：Media Foundation 不可用");
            return;
        };
        if devices.is_empty() {
            eprintln!("跳过：本机没有摄像头");
            return;
        }
        let cfg = CameraStreamConfig {
            device: None,
            width: 320,
            height: 240,
            fps: 30,
        };
        let Ok(mut handle) = start_camera_stream(&cfg) else {
            eprintln!("跳过：ffmpeg dshow 抓流启动失败");
            return;
        };
        if let Err(err) = handle.wait_first_frame(Duration::from_secs(6)) {
            eprintln!("跳过：摄像头没有出帧（{}）", err);
            handle.stop();
            return;
        }
        let frame = handle
            .pull(0, 2_000)
            .expect("pull")
            .expect("wait_first_frame 之后应能取到帧");
        assert_eq!(frame.1.len(), cfg.frame_bytes());
        handle.stop();
    }
}
