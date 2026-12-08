//! 宿主视频解码桥（M6 · 会话 4）。
//!
//! 客机 Codec2 组件把 H.264/HEVC/VP9/AV1 访问单元经 vsock 5002 送到这里，宿主用
//! Media Foundation（仅 AVC/HEVC）或 ffmpeg 子进程解出 NV12 帧再回传，客机把帧
//! 拷进 Codec2 的 GraphicBlock。传输格式见 `docs/design/guest-agent.md` 3.2。
//!
//! 这里所有 COM/Win32 调用都是手写 FFI：与 `camera.rs`、`window.rs` 一致，
//! 只为几十个函数引入整套绑定不划算。vtable 槽位取自 Windows SDK 10.0.26100
//! 的 `mftransform.h`、`mfobjects.h`、`mfapi.h`。

use std::collections::VecDeque;
use std::ffi::c_void;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{FreeLibrary, HMODULE};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

use super::bridge::{BridgeEnv, extract_json_string, extract_json_u64, json_escape};
use super::video_ffmpeg::{BUSY_ERROR, FfmpegDecoder, HwAccel, resolve_ffmpeg};

/// 解码通道的 vsock 端口：控制 5000、数据 5001、视频 5002。
pub const VSOCK_VIDEO_PORT: u32 = 5002;

/// 单个访问单元与单帧的上限。1080p 的 NV12 帧约 3 MiB，4K 约 12 MiB，取 32 MiB。
const MAX_ACCESS_UNIT_BYTES: usize = 32 * 1024 * 1024;
const MAX_FRAME_BYTES: usize = 64 * 1024 * 1024;
/// 已解码但客机还没取走的帧上限；超过就丢最旧的，避免无限占内存。
const MAX_PENDING_FRAMES: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoCodec {
    Avc,
    Hevc,
    Vp9,
    Av1,
}

impl VideoCodec {
    /// 解析客机协议与 CLI 里的编码名。除 `avc`/`hevc`/`vp9`/`av1` 外，
    /// 同时接受 AOSP 的 MIME 习惯（`video/avc`、`video/x-vnd.on2.vp9` 等）。
    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_lowercase().as_str() {
            "avc" | "h264" | "video/avc" => Some(Self::Avc),
            "hevc" | "h265" | "video/hevc" => Some(Self::Hevc),
            "vp9" | "video/vp9" | "video/x-vnd.on2.vp9" => Some(Self::Vp9),
            "av1" | "video/av1" | "video/av01" | "video/x-vnd.on2.av01" => Some(Self::Av1),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Avc => "avc",
            Self::Hevc => "hevc",
            Self::Vp9 => "vp9",
            Self::Av1 => "av1",
        }
    }

    /// Media Foundation 只有 H.264 / HEVC 的输入格式；VP9/AV1 走 ffmpeg 后端。
    fn mf_subtype(self) -> Option<Guid> {
        match self {
            Self::Avc => Some(MF_VIDEO_FORMAT_H264),
            Self::Hevc => Some(MF_VIDEO_FORMAT_HEVC),
            Self::Vp9 | Self::Av1 => None,
        }
    }

    /// VP9/AV1 的访问单元不是 Annex-B，ffmpeg 后端要用 IVF 封装。
    pub fn is_ivf(self) -> bool {
        matches!(self, Self::Vp9 | Self::Av1)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoBackend {
    /// 有 ffmpeg 就用 ffmpeg（可硬解），否则退 Media Foundation。
    Auto,
    Mf,
    Ffmpeg,
}

impl VideoBackend {
    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "mf" | "mediafoundation" | "media-foundation" => Some(Self::Mf),
            "ffmpeg" => Some(Self::Ffmpeg),
            _ => None,
        }
    }
}

/// 两个后端共用的入口：客机协议与 `video probe` 只依赖这组方法。
pub enum Decoder {
    Mf(MfVideoDecoder),
    Ffmpeg(FfmpegDecoder),
}

impl Decoder {
    pub fn create(
        codec: VideoCodec,
        backend: VideoBackend,
        accel: HwAccel,
        size_hint: Option<(u32, u32)>,
    ) -> Result<Self, String> {
        // 验收用的强制失败开关（会话 4 D.5）：置上之后 VIDEO_CONFIGURE 一定失败，
        // 客机组件返回 C2_NOT_FOUND，应用应当落到系统软解。只在调试/验收时使用。
        if std::env::var_os("OPENWSA_VIDEO_FORCE_FAIL").is_some() {
            return Err("OPENWSA_VIDEO_FORCE_FAIL 已设置：模拟宿主没有可用解码器".to_string());
        }
        match backend {
            VideoBackend::Mf => Ok(Self::Mf(MfVideoDecoder::create(codec)?)),
            VideoBackend::Ffmpeg => {
                let ffmpeg = resolve_ffmpeg().ok_or_else(no_ffmpeg_error)?;
                Ok(Self::Ffmpeg(FfmpegDecoder::create(
                    ffmpeg, codec, accel, size_hint,
                )?))
            }
            VideoBackend::Auto => {
                if let Some(ffmpeg) = resolve_ffmpeg() {
                    match FfmpegDecoder::create(ffmpeg, codec, accel, size_hint) {
                        Ok(decoder) => return Ok(Self::Ffmpeg(decoder)),
                        Err(_) => {
                            // ffmpeg 起不来就退 MF；错误在 VIDEO_STATS 里能看到后端名。
                        }
                    }
                }
                Ok(Self::Mf(MfVideoDecoder::create(codec)?))
            }
        }
    }

    /// 送一个访问单元。`size_hint` 来自 `VIDEO_SUBMIT` 头里的 `width`/`height`
    /// （客机在客户端 configure 之后给出的真实 picture-size；`None` 表示未知）。
    /// AVC 会先从 SPS 解析尺寸，HEVC/VP9/AV1 依赖这个提示（见各后端实现）。
    pub fn submit(
        &mut self,
        access_unit: &[u8],
        pts_us: i64,
        size_hint: Option<(u32, u32)>,
    ) -> Result<(), String> {
        match self {
            Self::Mf(decoder) => decoder.submit(access_unit, pts_us, size_hint),
            Self::Ffmpeg(decoder) => decoder.submit(access_unit, pts_us, size_hint),
        }
    }

    pub fn poll(&mut self, wait_ms: u32) -> Result<Option<VideoFrame>, String> {
        match self {
            Self::Mf(decoder) => decoder.poll(wait_ms),
            Self::Ffmpeg(decoder) => decoder.poll(wait_ms),
        }
    }

    pub fn flush(&mut self) -> Result<(), String> {
        match self {
            Self::Mf(decoder) => decoder.flush(),
            Self::Ffmpeg(decoder) => decoder.flush(),
        }
    }

    pub fn drain(&mut self) -> Result<(), String> {
        match self {
            Self::Mf(decoder) => decoder.drain(),
            Self::Ffmpeg(decoder) => decoder.drain(),
        }
    }

    pub fn hardware(&self) -> bool {
        match self {
            Self::Mf(decoder) => decoder.hardware(),
            Self::Ffmpeg(decoder) => decoder.hardware(),
        }
    }

    pub fn backend_name(&self) -> String {
        match self {
            Self::Mf(decoder) => format!("mf:{}", decoder.mft_name()),
            Self::Ffmpeg(decoder) => decoder.backend_name(),
        }
    }

    pub fn dimensions(&self) -> (u32, u32) {
        match self {
            Self::Mf(decoder) => decoder.dimensions(),
            Self::Ffmpeg(decoder) => decoder.dimensions(),
        }
    }

    pub fn dropped_frames(&self) -> u64 {
        match self {
            Self::Mf(decoder) => decoder.dropped_frames(),
            Self::Ffmpeg(decoder) => decoder.dropped_frames(),
        }
    }

    /// ffmpeg 后端经管道送码流，写入会被子进程背压；探测时不能一口气全灌进去。
    pub fn pipe_backed(&self) -> bool {
        matches!(self, Self::Ffmpeg(_))
    }
}

fn no_ffmpeg_error() -> String {
    "没有找到 ffmpeg：设置 OPENWSA_FFMPEG、放到 openwsa.exe 同目录或加进 PATH".to_string()
}

/// b12 冻结镜像的客机组件只拿到 4 个输入槽位（`CCodecBufferChannel::start` 的
/// `inputDelay + pipelineDelay + kSmoothnessFactor`，镜像里 `input.delay` 被
/// `noInputLatency()` 钉成 0），而宿主 ffmpeg 的 HEVC 解码器要攒够 5 个访问单元才吐第一帧。
/// 组件收下 4 个访问单元后既不出帧也不报错，播放器就一直等（黑屏）；只有像 videotest 那样
/// 自己换候选解码器的应用才会回退。
const HEVC_DECLINED: &str = "hevc declined: this image allocates 4 input slots, the host decoder needs 5 access units for the first frame; set OPENWSA_VIDEO_HEVC=1 for an image with the component fix";

/// 宿主是否把 HEVC 交给本机解码：
/// - 显式设置 `OPENWSA_VIDEO_HEVC` 时以环境变量为准（`1`/`on`/`true`/`yes` 开，`0`/`off` 关）；
/// - 否则若客机上报 `image_version >= 1.1.0` 或请求中的 `input_delay >= 8`（已含 `173d6f2` 修复），自动启用；
/// - 其余情况拒绝并回退到客机软解，避免 b12 冻结镜像的 4 槽位死等首帧。
fn hevc_host_decode_enabled(env: &BridgeEnv, client_input_delay: Option<u64>) -> bool {
    let env_override = std::env::var("OPENWSA_VIDEO_HEVC").ok();
    let image_ver = env.guest_image_version();
    hevc_host_decode_enabled_with(env_override.as_deref(), &image_ver, client_input_delay)
}

fn hevc_host_decode_enabled_with(
    env_override: Option<&str>,
    image_version: &str,
    client_input_delay: Option<u64>,
) -> bool {
    if let Some(value) = env_override {
        return env_flag_is_on(value);
    }
    if client_input_delay.unwrap_or(0) >= 8 {
        return true;
    }
    parse_semver_triple(image_version).is_some_and(|ver| ver >= (1, 1, 0))
}

fn parse_semver_triple(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut parts = trimmed.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch_raw = parts.next().unwrap_or("0");
    let patch_digits: String = patch_raw
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    let patch = if patch_digits.is_empty() {
        0
    } else {
        patch_digits.parse::<u64>().ok()?
    };
    Some((major, minor, patch))
}

fn video_configure_tuning_json() -> String {
    let mut out = String::new();
    for (env_key, json_key) in [
        ("OPENWSA_VIDEO_INPUT_DELAY", "input_delay"),
        ("OPENWSA_VIDEO_POLL_WAIT_MS", "poll_wait_ms"),
        ("OPENWSA_VIDEO_POLL_ATTEMPTS", "poll_attempts"),
        ("OPENWSA_VIDEO_SUBMIT_RETRIES", "submit_retries"),
        ("OPENWSA_VIDEO_DRAIN_POLL_WAIT_MS", "drain_poll_wait_ms"),
    ] {
        if let Ok(raw) = std::env::var(env_key)
            && let Ok(val) = raw.trim().parse::<u64>()
        {
            out.push_str(&format!(",\"{json_key}\":{val}"));
        }
    }
    out
}

fn env_flag_is_on(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "on" | "true" | "yes"
    )
}

#[derive(Clone, Debug)]
pub struct VideoFrame {
    pub pts_us: i64,
    pub width: u32,
    pub height: u32,
    /// NV12 行宽（字节）。亮度平面占 `stride * height`，色度平面紧随其后。
    pub stride: u32,
    pub data: Vec<u8>,
}

impl VideoFrame {
    pub fn to_json_header(&self) -> String {
        format!(
            "{{\"ok\":true,\"bytes\":{},\"pts_us\":{},\"width\":{},\"height\":{},\"stride\":{},\"format\":\"nv12\"}}\n",
            self.data.len(),
            self.pts_us,
            self.width,
            self.height,
            self.stride
        )
    }
}

/// `openwsa video list` 的输出：Media Foundation 的 MFT 清单加上 ffmpeg 的位置与可用加速器。
pub fn backends_json(codec: VideoCodec) -> String {
    let mf = list_decoders(codec)
        .map(|list| {
            list.iter()
                .map(|d| {
                    format!(
                        "{{\"name\":{},\"hardware\":{}}}",
                        json_escape(&d.name),
                        d.hardware
                    )
                })
                .collect::<Vec<_>>()
                .join(",")
        })
        .unwrap_or_default();
    let ffmpeg = resolve_ffmpeg();
    let (ffmpeg_path, accels) = match &ffmpeg {
        Some(path) => (
            json_escape(&path.display().to_string()),
            super::video_ffmpeg::available_accels(path)
                .iter()
                .map(|a| json_escape(a))
                .collect::<Vec<_>>()
                .join(","),
        ),
        None => (String::new(), String::new()),
    };
    format!(
        "{{\"codec\":\"{}\",\"mf\":[{}],\"ffmpeg\":{{\"path\":{},\"accels\":[{}]}}}}",
        codec.name(),
        mf,
        ffmpeg_path,
        accels
    )
}

#[derive(Clone, Debug)]
pub struct DecoderInfo {
    pub name: String,
    pub hardware: bool,
}

/// 报告本机可用的 H.264 / HEVC 解码 MFT，硬件优先。VP9/AV1 没有 Media
/// Foundation 输入格式，返回空列表（解码走 ffmpeg 后端）。
pub fn list_decoders(codec: VideoCodec) -> Result<Vec<DecoderInfo>, String> {
    if codec.mf_subtype().is_none() {
        return Ok(Vec::new());
    }
    let api = mf_api()?;
    let mut out = Vec::new();
    for (hardware, flags) in [
        (true, MFT_ENUM_FLAG_HARDWARE),
        (false, MFT_ENUM_FLAG_SOFTWARE),
    ] {
        let listed = unsafe { enumerate_activates(api, codec, flags)? };
        for (activate, name) in listed {
            out.push(DecoderInfo {
                name: name.unwrap_or_else(|| {
                    if hardware {
                        "hardware decoder".to_string()
                    } else {
                        "software decoder".to_string()
                    }
                }),
                hardware,
            });
            drop(activate);
        }
    }
    Ok(out)
}

/// 宿主侧解码器：一次只服务一条客机连接（一个 Codec2 实例）。
pub struct MfVideoDecoder {
    api: &'static MfApi,
    transform: Com,
    /// 异步（V2）MFT 的事件生成器；同步 MFT 为 `None`。
    event_gen: Option<Com>,
    codec: VideoCodec,
    hardware: bool,
    mft_name: String,
    wants_input: bool,
    queued_input: Option<(Vec<u8>, i64)>,
    frames: VecDeque<VideoFrame>,
    width: u32,
    height: u32,
    eos: bool,
    csd_applied: bool,
    dropped_frames: u64,
}

impl MfVideoDecoder {
    /// 建立解码器。硬件 MFT 打不开（驱动缺失、被策略禁用）时退回软件解码。
    /// Media Foundation 只有 H.264 / HEVC 的输入格式，VP9/AV1 返回错误，
    /// 由 `auto` 或调用方改用 ffmpeg 后端（协议回 `{"ok":false}`）。
    pub fn create(codec: VideoCodec) -> Result<Self, String> {
        if codec.mf_subtype().is_none() {
            return Err(format!(
                "Media Foundation 后端不支持 {}（只支持 avc/hevc）",
                codec.name()
            ));
        }
        let api = mf_api()?;
        // SAFETY: 每个使用 Media Foundation 的线程都要初始化 COM；重复调用返回 S_FALSE。
        unsafe { (api.co_init)(std::ptr::null_mut(), 0) };

        let mut attempts: Vec<(bool, u32)> = vec![(true, MFT_ENUM_FLAG_HARDWARE)];
        attempts.push((false, MFT_ENUM_FLAG_SOFTWARE));
        let mut last_err = String::new();
        for (hardware, flags) in attempts {
            let activates = unsafe { enumerate_activates(api, codec, flags)? };
            for (activate, name) in activates {
                match unsafe { Self::from_activate(api, activate, codec, hardware, name) } {
                    Ok(decoder) => return Ok(decoder),
                    Err(err) => last_err = err,
                }
            }
        }
        Err(if last_err.is_empty() {
            format!("本机没有可用的 {} 解码 MFT", codec.name())
        } else {
            last_err
        })
    }

    unsafe fn from_activate(
        api: &'static MfApi,
        activate: Com,
        codec: VideoCodec,
        hardware: bool,
        name: Option<String>,
    ) -> Result<Self, String> {
        let mut transform: *mut c_void = std::ptr::null_mut();
        // SAFETY: activate 是 IMFActivate，ActivateObject 槽位 33。
        let hr =
            unsafe { attrs_activate_object(activate.raw(), &IID_IMF_TRANSFORM, &mut transform) };
        hr_ok(hr, "IMFActivate::ActivateObject")?;
        // SAFETY: 刚拿到的 IMFTransform。
        let transform = unsafe { Com::from_raw(transform) }
            .ok_or_else(|| "ActivateObject 返回了空接口".to_string())?;

        // 低延迟：让解码器尽快吐帧，而不是按播放时延攒一段再输出。
        unsafe {
            let _ = attrs_set_u32(transform.raw(), &MF_LOW_LATENCY, 1);
        }
        // 异步 MFT 必须先解锁，否则 SetInputType 会返回 MF_E_TRANSFORM_ASYNC_LOCKED。
        // SAFETY: transform 是 IMFTransform，同时继承 IMFAttributes。
        unsafe {
            let _ = attrs_set_u32(transform.raw(), &MF_TRANSFORM_ASYNC_UNLOCK, 1);
        }

        // SAFETY: 配置输入/输出类型。
        unsafe { set_bitstream_input_type(transform.raw(), codec, None)? };

        // SAFETY: 输出类型在有码流参数之前可能拿不到，先试一次；失败留到 STREAM_CHANGE 再协商。
        let mut decoder = Self {
            api,
            transform,
            event_gen: None,
            codec,
            hardware,
            mft_name: name.unwrap_or_default(),
            wants_input: false,
            queued_input: None,
            frames: VecDeque::new(),
            width: 0,
            height: 0,
            eos: false,
            csd_applied: false,
            dropped_frames: 0,
        };

        // 查询事件生成器：有就是异步 MFT。
        let mut events: *mut c_void = std::ptr::null_mut();
        // SAFETY: transform 的 QueryInterface。
        let hr = unsafe {
            com_query_interface(
                decoder.transform.raw(),
                &IID_IMF_MEDIA_EVENT_GENERATOR,
                &mut events,
            )
        };
        if hr >= 0 {
            // SAFETY: 非空指针由 QueryInterface 的引用计数持有。
            decoder.event_gen = unsafe { Com::from_raw(events) };
        }

        unsafe {
            decoder.negotiate_output()?;
            let _ = com_process_message(
                decoder.transform.raw(),
                MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
                0,
            );
            let _ = com_process_message(
                decoder.transform.raw(),
                MFT_MESSAGE_NOTIFY_START_OF_STREAM,
                0,
            );
        }
        Ok(decoder)
    }

    pub fn hardware(&self) -> bool {
        self.hardware
    }

    pub fn mft_name(&self) -> &str {
        &self.mft_name
    }

    pub fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn dropped_frames(&self) -> u64 {
        self.dropped_frames
    }

    /// 送一个访问单元（Annex-B，通常带 AUD/SPS/PPS/IDR）。`pts_us` 是显示时间戳。
    /// `size_hint` 只为与 ffmpeg 后端保持同一签名：MF 的帧尺寸来自 MFT 的输出
    /// 类型，这里不使用客机提示。
    pub fn submit(
        &mut self,
        access_unit: &[u8],
        pts_us: i64,
        _size_hint: Option<(u32, u32)>,
    ) -> Result<(), String> {
        if access_unit.is_empty() {
            return Err("空访问单元".to_string());
        }
        if !self.csd_applied {
            self.csd_applied = true;
            // 在真正开始送数据前再确认一次流状态；MFT 在 SetOutputType 之后可能重置它。
            unsafe {
                let _ = com_process_message(
                    self.transform.raw(),
                    MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
                    0,
                );
                let _ = com_process_message(
                    self.transform.raw(),
                    MFT_MESSAGE_NOTIFY_START_OF_STREAM,
                    0,
                );
            }
            if let Some(csd) = extract_sequence_header(self.codec, access_unit) {
                // SAFETY: 第一个访问单元里的 SPS/PPS 作为 out-of-band 序列头交给解码器；
                // 不带它时 MS 的 H.264 解码器会一直攒到 EOS 才出帧。
                unsafe {
                    let _ = com_process_message(
                        self.transform.raw(),
                        MFT_MESSAGE_NOTIFY_END_STREAMING,
                        0,
                    );
                    set_bitstream_input_type(self.transform.raw(), self.codec, Some(&csd))?;
                    self.negotiate_output()?;
                    let _ = com_process_message(
                        self.transform.raw(),
                        MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
                        0,
                    );
                    let _ = com_process_message(
                        self.transform.raw(),
                        MFT_MESSAGE_NOTIFY_START_OF_STREAM,
                        0,
                    );
                }
            }
        }
        if self.event_gen.is_some() {
            // SAFETY: 先清掉已经排队的事件，看看解码器现在要不要输入。
            unsafe { self.pump_events()? };
            if self.wants_input {
                self.wants_input = false;
                // SAFETY: 解码器在等输入，直接送。
                unsafe { self.process_input(access_unit, pts_us)? };
            } else if self.queued_input.is_none() {
                self.queued_input = Some((access_unit.to_vec(), pts_us));
            } else {
                // 客机侧 Codec2 只有两个输入槽在飞，走到这里说明宿主没跟上。
                return Err("解码器输入队列已满".to_string());
            }
            // SAFETY: 收一遍已经产生的输出帧。
            unsafe { self.pump_events()? };
        } else {
            // SAFETY: 同步 MFT：直接送，然后把能取出来的帧全部取出来。
            unsafe {
                self.process_input(access_unit, pts_us)?;
                self.drain_sync_outputs()?;
            }
        }
        Ok(())
    }

    /// 取一帧已解码画面，最多等 `wait_ms` 毫秒。
    pub fn poll(&mut self, wait_ms: u32) -> Result<Option<VideoFrame>, String> {
        if let Some(frame) = self.frames.pop_front() {
            return Ok(Some(frame));
        }
        let deadline = Instant::now() + Duration::from_millis(u64::from(wait_ms.min(200)));
        loop {
            if self.event_gen.is_some() {
                // SAFETY: 排空事件队列，把新帧收进 self.frames。
                unsafe { self.pump_events()? };
            } else if !self.queued_input.is_some() {
                // SAFETY: 同步 MFT 没有别的事件来源。
                unsafe { self.drain_sync_outputs()? };
            }
            if let Some(frame) = self.frames.pop_front() {
                return Ok(Some(frame));
            }
            if self.eos || Instant::now() >= deadline {
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// 丢弃尚未解出的码流与已解码帧（Codec2 flush 时调用）。
    pub fn flush(&mut self) -> Result<(), String> {
        self.queued_input = None;
        self.frames.clear();
        self.eos = false;
        // SAFETY: MFT_MESSAGE_COMMAND_FLUSH 清空解码器内部状态。
        let hr = unsafe { com_process_message(self.transform.raw(), MFT_MESSAGE_COMMAND_FLUSH, 0) };
        if hr < 0 && hr != MF_E_TRANSFORM_NEED_MORE_INPUT {
            return Err(format!("解码器 flush 失败: 0x{:08X}", hr as u32));
        }
        Ok(())
    }

    /// 结束码流：送 EOS 让解码器把缓存帧吐完。
    pub fn drain(&mut self) -> Result<(), String> {
        // SAFETY: COMMAND_DRAIN 之后 MFT 会发 METransformDrainComplete。
        let hr = unsafe { com_process_message(self.transform.raw(), MFT_MESSAGE_COMMAND_DRAIN, 0) };
        if hr < 0 {
            return Err(format!("解码器 drain 失败: 0x{:08X}", hr as u32));
        }
        Ok(())
    }

    unsafe fn process_input(&mut self, access_unit: &[u8], pts_us: i64) -> Result<(), String> {
        let mut sample: *mut c_void = std::ptr::null_mut();
        // SAFETY: MFCreateSample 返回新的 IMFSample。
        let hr = unsafe { (self.api.create_sample)(&mut sample) };
        hr_ok(hr, "MFCreateSample")?;
        // SAFETY: 非空，交给 Com 管引用计数。
        let sample =
            unsafe { Com::from_raw(sample) }.ok_or_else(|| "MFCreateSample 返回空".to_string())?;

        let mut buffer: *mut c_void = std::ptr::null_mut();
        // SAFETY: 分配输入缓冲区。
        let hr = unsafe { (self.api.create_memory_buffer)(access_unit.len() as u32, &mut buffer) };
        hr_ok(hr, "MFCreateMemoryBuffer")?;
        // SAFETY: 非空。
        let buffer = unsafe { Com::from_raw(buffer) }
            .ok_or_else(|| "MFCreateMemoryBuffer 返回空".to_string())?;

        let mut data: *mut u8 = std::ptr::null_mut();
        let mut max_len: u32 = 0;
        let mut cur_len: u32 = 0;
        // SAFETY: IMFMediaBuffer::Lock/Unlock 槽位 3/4。
        let hr = unsafe { media_buffer_lock(buffer.raw(), &mut data, &mut max_len, &mut cur_len) };
        hr_ok(hr, "IMFMediaBuffer::Lock")?;
        // SAFETY: 缓冲区容量由 max_len 给出，access_unit 不超过它。
        unsafe {
            std::ptr::copy_nonoverlapping(access_unit.as_ptr(), data, access_unit.len());
        }
        // SAFETY: 解锁并设置实际长度。
        let hr = unsafe { media_buffer_set_length(buffer.raw(), access_unit.len() as u32) };
        let _ = unsafe { media_buffer_unlock(buffer.raw()) };
        hr_ok(hr, "IMFMediaBuffer::SetCurrentLength")?;

        // SAFETY: IMFSample::AddBuffer 槽位 42。
        let hr = unsafe { sample_add_buffer(sample.raw(), buffer.raw()) };
        hr_ok(hr, "IMFSample::AddBuffer")?;
        // 关键帧标记：没有它，MS 解码器会一直攒帧到 EOS 才输出。
        unsafe {
            let _ = attrs_set_u32(sample.raw(), &MFSAMPLEEXTENSION_CLEANPOINT, 1);
        }
        // SAFETY: IMFSample::SetSampleDuration 槽位 38，单位 100ns（30fps）。
        let hr = unsafe { sample_set_duration(sample.raw(), 333_333) };
        hr_ok(hr, "IMFSample::SetSampleDuration")?;
        // SAFETY: IMFSample::SetSampleTime 槽位 36，单位 100ns。
        let hr = unsafe { sample_set_time(sample.raw(), pts_us.saturating_mul(10)) };
        hr_ok(hr, "IMFSample::SetSampleTime")?;

        // SAFETY: IMFTransform::ProcessInput 槽位 24。
        let hr = unsafe { com_process_input(self.transform.raw(), 0, sample.raw(), 0) };
        if hr == MF_E_NOTACCEPTING {
            return Err("解码器暂不接受输入".to_string());
        }
        hr_ok(hr, "IMFTransform::ProcessInput")?;
        self.eos = false;
        Ok(())
    }

    unsafe fn pump_events(&mut self) -> Result<(), String> {
        let Some(event_gen) = self.event_gen.as_ref().map(|c| c.raw()) else {
            return Ok(());
        };
        loop {
            let mut event: *mut c_void = std::ptr::null_mut();
            // SAFETY: IMFMediaEventGenerator::GetEvent 槽位 3；MF_EVENT_FLAG_NO_WAIT = 1。
            let hr =
                unsafe { event_generator_get_event(event_gen, MF_EVENT_FLAG_NO_WAIT, &mut event) };
            if hr < 0 {
                // MF_E_NO_EVENTS_AVAILABLE 是正常结束，其它错误也不该让整个会话崩。
                break;
            }
            // SAFETY: 非空事件。
            let event = unsafe { Com::from_raw(event) };
            let Some(event) = event else { break };
            // SAFETY: IMFMediaEvent::GetType 槽位 33。
            let mut kind: u32 = 0;
            let hr = unsafe { media_event_get_type(event.raw(), &mut kind) };
            if hr < 0 {
                break;
            }
            match kind {
                METRANSFORM_NEED_INPUT => {
                    if let Some((au, pts)) = self.queued_input.take() {
                        // SAFETY: 解码器在此刻等输入。
                        unsafe { self.process_input(&au, pts)? };
                    } else {
                        self.wants_input = true;
                    }
                }
                METRANSFORM_HAVE_OUTPUT => {
                    // SAFETY: 取一帧，可能要求重新协商输出类型。
                    unsafe { self.process_output()? };
                }
                METRANSFORM_DRAIN_COMPLETE => {
                    self.eos = true;
                }
                METRANSFORM_INPUT_STREAM_STATE_CHANGED => {
                    // 分辨率变了：重新协商输出类型（可能连续两次）。
                    // SAFETY: 重新协商。
                    unsafe { self.negotiate_output()? };
                }
                _ => {}
            }
        }
        Ok(())
    }

    unsafe fn drain_sync_outputs(&mut self) -> Result<(), String> {
        // 有些解码器在真正有帧之前会先回一次 NEED_MORE_INPUT，多试几次再放弃。
        let mut idle = 0;
        loop {
            // 队列满了就先停下，把已解出的帧交给客机；MFT 的剩余输出下一次继续取，
            // 不然一次 drain 会把几百帧全推进来、按容量上限丢帧。
            if self.frames.len() >= MAX_PENDING_FRAMES {
                break;
            }
            // SAFETY: 同步 MFT 的 ProcessOutput。
            let produced = unsafe { self.process_output()? };
            if produced {
                idle = 0;
            } else {
                idle += 1;
                if idle >= 3 {
                    break;
                }
            }
        }
        Ok(())
    }

    /// 返回这次 ProcessOutput 是否产出了一帧。
    unsafe fn process_output(&mut self) -> Result<bool, String> {
        let async_mft = self.event_gen.is_some();
        // 同步 MFT 由调用方提供输出样本；异步 MFT 自己给样本，这里留空。
        let mut own_sample: Option<Com> = None;
        let mut supplied: *mut c_void = std::ptr::null_mut();
        if !async_mft {
            let mut info = MftOutputStreamInfo {
                flags: 0,
                size: 0,
                alignment: 0,
            };
            // SAFETY: IMFTransform::GetOutputStreamInfo 槽位 7。
            let hr = unsafe { com_get_output_stream_info(self.transform.raw(), 0, &mut info) };
            hr_ok(hr, "GetOutputStreamInfo")?;
            let size = info
                .size
                .max(self.width.saturating_mul(self.height) * 2)
                .max(1 << 20);
            let mut sample_raw: *mut c_void = std::ptr::null_mut();
            // SAFETY: 分配输出样本。
            let hr = unsafe { (self.api.create_sample)(&mut sample_raw) };
            hr_ok(hr, "MFCreateSample")?;
            let sample = unsafe { Com::from_raw(sample_raw) }
                .ok_or_else(|| "MFCreateSample 返回空".to_string())?;
            let mut buffer_raw: *mut c_void = std::ptr::null_mut();
            // SAFETY: 分配输出缓冲区。
            let hr = unsafe { (self.api.create_memory_buffer)(size, &mut buffer_raw) };
            hr_ok(hr, "MFCreateMemoryBuffer")?;
            let buffer = unsafe { Com::from_raw(buffer_raw) }
                .ok_or_else(|| "MFCreateMemoryBuffer 返回空".to_string())?;
            // SAFETY: 把缓冲区挂到样本上（AddBuffer 会自己加一次引用）。
            let hr = unsafe { sample_add_buffer(sample.raw(), buffer.raw()) };
            hr_ok(hr, "IMFSample::AddBuffer")?;
            supplied = sample.raw();
            own_sample = Some(sample);
        }

        let mut odb = MftOutputDataBuffer {
            stream_id: 0,
            sample: supplied,
            status: 0,
            events: std::ptr::null_mut(),
        };
        let mut status: u32 = 0;
        // SAFETY: IMFTransform::ProcessOutput 槽位 25。
        let hr = unsafe { com_process_output(self.transform.raw(), 0, 1, &mut odb, &mut status) };
        let produced = if hr == MF_E_TRANSFORM_STREAM_CHANGE || hr == MF_E_TRANSFORM_TYPE_NOT_SET {
            // 异步 MFT 可能已经把样本塞了进来，先还回去。
            if async_mft && !odb.sample.is_null() {
                unsafe { release_com(odb.sample) };
            }
            // SAFETY: 分辨率变了：按新的可用类型重新协商，再试一次。
            unsafe { self.negotiate_output()? };
            let mut retry = MftOutputDataBuffer {
                stream_id: 0,
                sample: supplied,
                status: 0,
                events: std::ptr::null_mut(),
            };
            let hr2 =
                unsafe { com_process_output(self.transform.raw(), 0, 1, &mut retry, &mut status) };
            odb = retry;
            if hr2 == MF_E_TRANSFORM_NEED_MORE_INPUT {
                false
            } else {
                hr_ok(hr2, "IMFTransform::ProcessOutput")?;
                true
            }
        } else if hr == MF_E_TRANSFORM_NEED_MORE_INPUT {
            false
        } else {
            hr_ok(hr, "IMFTransform::ProcessOutput")?;
            true
        };

        if produced && !odb.sample.is_null() {
            // SAFETY: 输出样本由 MFT 提供（异步）或由本函数持有（同步）。
            let frame = unsafe { self.frame_from_sample(odb.sample) }?;
            if let Some(frame) = frame {
                if self.frames.len() >= MAX_PENDING_FRAMES {
                    self.frames.pop_front();
                    self.dropped_frames += 1;
                }
                self.frames.push_back(frame);
            }
        }
        if async_mft && !odb.sample.is_null() {
            // SAFETY: 异步 MFT 交出的样本引用由调用方释放。
            unsafe { release_com(odb.sample) };
        }
        // own_sample 在这里 Drop，释放同步路径自己创建的样本。
        drop(own_sample);
        Ok(produced)
    }

    unsafe fn frame_from_sample(
        &mut self,
        sample: *mut c_void,
    ) -> Result<Option<VideoFrame>, String> {
        // SAFETY: IMFSample::GetSampleTime 槽位 35。
        let mut pts_100ns: i64 = 0;
        let _ = unsafe { sample_get_time(sample, &mut pts_100ns) };

        let mut buffer: *mut c_void = std::ptr::null_mut();
        // SAFETY: IMFSample::ConvertToContiguousBuffer 槽位 41。
        let hr = unsafe { sample_convert_to_contiguous(sample, &mut buffer) };
        hr_ok(hr, "IMFSample::ConvertToContiguousBuffer")?;
        let buffer =
            unsafe { Com::from_raw(buffer) }.ok_or_else(|| "输出样本没有缓冲区".to_string())?;

        if self.width == 0 || self.height == 0 {
            // SAFETY: 解码器已经产出第一帧，当前输出类型里应带帧尺寸。
            unsafe { self.refresh_dimensions()? };
            if self.width == 0 || self.height == 0 {
                return Ok(None);
            }
        }
        let (width, height) = (self.width, self.height);

        let mut scan0: *mut u8 = std::ptr::null_mut();
        let mut pitch: i32 = 0;
        let mut buffer_start: *mut u8 = std::ptr::null_mut();
        let mut buffer_len: u32 = 0;
        let mut buf2d: *mut c_void = std::ptr::null_mut();
        // SAFETY: 先试 IMF2DBuffer2（硬件 MFT 常用对齐行宽）。
        let hr = unsafe { com_query_interface(buffer.raw(), &IID_IMF_2D_BUFFER_2, &mut buf2d) };
        if hr >= 0 {
            // SAFETY: 非空 2D 缓冲区。
            let buf2d =
                unsafe { Com::from_raw(buf2d) }.ok_or_else(|| "IMF2DBuffer2 为空".to_string())?;
            // SAFETY: IMF2DBuffer2::Lock2DSize 槽位 10；MF2DBuffer_LockFlags_Read = 1。
            let hr = unsafe {
                imf_2d_buffer2_lock(
                    buf2d.raw(),
                    1,
                    &mut scan0,
                    &mut pitch,
                    &mut buffer_start,
                    &mut buffer_len,
                )
            };
            hr_ok(hr, "IMF2DBuffer2::Lock2DSize")?;
            let result = unsafe {
                copy_nv12(
                    scan0,
                    pitch,
                    buffer_start,
                    buffer_len,
                    width,
                    height,
                    pts_100ns,
                )
            };
            // SAFETY: 对应 Lock2DSize 的 Unlock2D（槽位 4）。
            let _ = unsafe { imf_2d_buffer_unlock(buf2d.raw()) };
            return result;
        }

        // 退回 IMFMediaBuffer::Lock：多数软件解码器给出紧凑的 NV12。
        let mut data: *mut u8 = std::ptr::null_mut();
        let mut max_len: u32 = 0;
        let mut cur_len: u32 = 0;
        // SAFETY: 槽位 3。
        let hr = unsafe { media_buffer_lock(buffer.raw(), &mut data, &mut max_len, &mut cur_len) };
        hr_ok(hr, "IMFMediaBuffer::Lock")?;
        let stride = width;
        let needed = (stride as usize) * (height as usize) * 3 / 2;
        if (cur_len as usize) < needed {
            let _ = unsafe { media_buffer_unlock(buffer.raw()) };
            return Err(format!("输出缓冲区太小：{} < {}", cur_len, needed));
        }
        let mut out = vec![0u8; needed];
        // SAFETY: cur_len 已确认不小于 needed。
        unsafe { std::ptr::copy_nonoverlapping(data, out.as_mut_ptr(), needed) };
        let _ = unsafe { media_buffer_unlock(buffer.raw()) };
        Ok(Some(VideoFrame {
            pts_us: pts_100ns / 10,
            width,
            height,
            stride,
            data: out,
        }))
    }

    /// 从解码器的当前输出类型里补出帧尺寸（有些 MFT 在 SetOutputType 时不带尺寸）。
    unsafe fn refresh_dimensions(&mut self) -> Result<(), String> {
        let mut media_type: *mut c_void = std::ptr::null_mut();
        // SAFETY: IMFTransform::GetOutputCurrentType 槽位 18。
        let hr = unsafe { com_get_output_current_type(self.transform.raw(), 0, &mut media_type) };
        hr_ok(hr, "IMFTransform::GetOutputCurrentType")?;
        let Some(media_type) = (unsafe { Com::from_raw(media_type) }) else {
            return Ok(());
        };
        let mut frame_size: u64 = 0;
        // SAFETY: 读 MF_MT_FRAME_SIZE（HI32 宽、LO32 高）。
        let hr = unsafe { attrs_get_u64(media_type.raw(), &MF_MT_FRAME_SIZE, &mut frame_size) };
        if hr >= 0 && frame_size != 0 {
            self.width = (frame_size >> 32) as u32;
            self.height = (frame_size & 0xffff_ffff) as u32;
        }
        Ok(())
    }

    unsafe fn negotiate_output(&mut self) -> Result<(), String> {
        // SAFETY: 枚举 MFT 支持的输出类型，优先 NV12。
        let mut index = 0u32;
        loop {
            let mut media_type: *mut c_void = std::ptr::null_mut();
            // SAFETY: IMFTransform::GetOutputAvailableType 槽位 14。
            let hr = unsafe {
                com_get_output_available_type(self.transform.raw(), 0, index, &mut media_type)
            };
            if hr < 0 {
                break;
            }
            index += 1;
            let Some(media_type) = (unsafe { Com::from_raw(media_type) }) else {
                continue;
            };
            // SAFETY: 读取子类型 GUID。
            let mut subtype = Guid::default();
            let hr = unsafe { attrs_get_guid(media_type.raw(), &MF_MT_SUBTYPE, &mut subtype) };
            if hr < 0 || subtype != MF_VIDEO_FORMAT_NV12 {
                continue;
            }
            // SAFETY: 固定为逐行扫描、1:1 像素宽高比，避免部分 MFT 选到隔行类型。
            unsafe {
                let _ = attrs_set_u32(media_type.raw(), &MF_MT_INTERLACE_MODE, 2);
                let one = ((1u64) << 32) | 1u64;
                let _ = attrs_set_u64(media_type.raw(), &MF_MT_PIXEL_ASPECT_RATIO, one);
            }
            // SAFETY: IMFTransform::SetOutputType 槽位 16。
            let hr = unsafe { com_set_output_type(self.transform.raw(), 0, media_type.raw(), 0) };
            if hr < 0 {
                continue;
            }
            // SAFETY: 读帧尺寸。
            let mut frame_size: u64 = 0;
            let hr = unsafe { attrs_get_u64(media_type.raw(), &MF_MT_FRAME_SIZE, &mut frame_size) };
            if hr >= 0 && frame_size != 0 {
                self.width = (frame_size >> 32) as u32;
                self.height = (frame_size & 0xffff_ffff) as u32;
            }
            return Ok(());
        }
        Err("解码器没有可用的 NV12 输出类型".to_string())
    }
}

impl Drop for MfVideoDecoder {
    fn drop(&mut self) {
        // SAFETY: 通知 MFT 结束流，然后按逆序释放引用。
        unsafe {
            let _ = com_process_message(self.transform.raw(), MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
        }
    }
}

/// 把 Annex-B 字节流切成访问单元。
///
/// AVC：参数集 / SEI / AUD 归入它们前缀的那一帧，切片按 `first_mb_in_slice`
/// 判断帧边界（[`split_access_units_for`] 的实现）。
#[cfg(test)]
pub fn split_access_units(data: &[u8]) -> Vec<&[u8]> {
    split_access_units_for(VideoCodec::Avc, data)
}

/// 按编码切访问单元。AVC 与 HEVC 的 NAL 头布局、VCL 类型区间、新图像标志都不同：
///
/// - AVC 的 NAL 头 1 字节，VCL = 1..=5，新帧看 slice header 第一位
///   `first_mb_in_slice`；AUD(9) 总是新帧，SEI(6)/SPS(7)/PPS(8) 出现在切片之后
///   就是下一帧的前缀。
/// - HEVC 的 NAL 头 2 字节，类型 = `(b0 >> 1) & 0x3f`，VCL = 0..=31，新帧看
///   slice segment header 第一位 `first_slice_segment_in_pic_flag`；AUD(35) 总是
///   新帧，VPS(32)/SPS(33)/PPS(34)/FD(38)/前缀 SEI(39) 出现在切片之后就是下一帧
///   的前缀（后缀 SEI(40) 留在原访问单元里）。
///
/// VP9/AV1 不是 Annex-B，整段原样返回（宿主按 IVF 封装，见 `video_ffmpeg`）。
pub fn split_access_units_for(codec: VideoCodec, data: &[u8]) -> Vec<&[u8]> {
    if codec.is_ivf() {
        return if data.is_empty() {
            Vec::new()
        } else {
            vec![data]
        };
    }
    let starts = nal_starts(data);
    if starts.is_empty() {
        return Vec::new();
    }
    let mut units: Vec<&[u8]> = Vec::new();
    let mut unit_start = starts[0].0;
    let mut seen_vcl = false;
    for (idx, (start, header)) in starts.iter().enumerate() {
        let next_start = starts.get(idx + 1).map(|(s, _)| *s).unwrap_or(data.len());
        let nal = &data[*start..next_start];
        let (is_vcl, begins_new_picture) = match codec {
            VideoCodec::Avc => {
                let nal_type = header & 0x1f;
                let is_vcl = (1..=5).contains(&nal_type);
                let begins = match nal_type {
                    9 => true,
                    6..=8 => seen_vcl,
                    _ => is_vcl && seen_vcl && first_mb_zero(nal),
                };
                (is_vcl, begins)
            }
            VideoCodec::Hevc => {
                let nal_type = hevc_nal_type(*header);
                let is_vcl = nal_type <= 31;
                let begins = match nal_type {
                    35 => true,
                    32..=34 | 38 | 39 => seen_vcl,
                    _ => is_vcl && seen_vcl && hevc_first_slice_segment(nal),
                };
                (is_vcl, begins)
            }
            VideoCodec::Vp9 | VideoCodec::Av1 => (false, false),
        };
        if idx > 0 && begins_new_picture {
            units.push(&data[unit_start..*start]);
            unit_start = *start;
            seen_vcl = false;
        }
        if is_vcl {
            seen_vcl = true;
        }
    }
    units.push(&data[unit_start..]);
    units
}

/// HEVC 的 NAL 单元类型：高 6 位（`(b0 >> 1) & 0x3f`）。
fn hevc_nal_type(header: u8) -> u8 {
    (header >> 1) & 0x3f
}

/// 返回每个 NAL 的起始偏移与 NAL 头字节（跳过 3/4 字节起始码）。
fn nal_starts(data: &[u8]) -> Vec<(usize, u8)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 3 < data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            let header = data[i + 3];
            out.push((i, header));
            i += 3;
        } else {
            i += 1;
        }
    }
    out
}

/// 从访问单元里取出参数集（含起始码）。AVC 取 SPS(7)/PPS(8)，HEVC 取
/// VPS(32)/SPS(33)/PPS(34)，作为 `MF_MT_MPEG_SEQUENCE_HEADER`。
fn extract_sequence_header(codec: VideoCodec, access_unit: &[u8]) -> Option<Vec<u8>> {
    let starts = nal_starts(access_unit);
    let mut out = Vec::new();
    for (index, (start, header)) in starts.iter().enumerate() {
        let is_parameter_set = match codec {
            VideoCodec::Avc => matches!(header & 0x1f, 7 | 8),
            VideoCodec::Hevc => matches!(hevc_nal_type(*header), 32..=34),
            VideoCodec::Vp9 | VideoCodec::Av1 => false,
        };
        if !is_parameter_set {
            continue;
        }
        let end = starts
            .get(index + 1)
            .map(|(next, _)| *next)
            .unwrap_or(access_unit.len());
        out.extend_from_slice(&access_unit[*start..end]);
    }
    (!out.is_empty()).then_some(out)
}

/// NAL 头在切片里的偏移：切片从起始码开始（`00 00 01` 或 `00 00 00 01`）。
fn nal_header_offset(nal: &[u8]) -> Option<usize> {
    match nal {
        [0, 0, 1, ..] => Some(3),
        [0, 0, 0, 1, ..] => Some(4),
        _ => None,
    }
}

/// AVC：切片头第一位是 `first_mb_in_slice` 的 ue(v)，首比特为 1 即 ue=0（第一片）。
fn first_mb_zero(nal: &[u8]) -> bool {
    nal_header_offset(nal)
        .and_then(|header| nal.get(header + 1))
        .is_some_and(|b| b & 0x80 != 0)
}

/// HEVC：2 字节 NAL 头之后的 slice segment header 第一位是
/// `first_slice_segment_in_pic_flag`，为 1 表示这是新图像的第一片。
fn hevc_first_slice_segment(nal: &[u8]) -> bool {
    nal_header_offset(nal)
        .and_then(|header| nal.get(header + 2))
        .is_some_and(|b| b & 0x80 != 0)
}

// ---------------------------------------------------------------------------
// vsock 5002 协议
// ---------------------------------------------------------------------------

/// 处理一条客机 Codec2 连接：请求是 NDJSON 行，`VIDEO_SUBMIT` 后跟二进制载荷。
pub fn handle_video_connection(pipe: &mut std::fs::File, env: &BridgeEnv) -> io::Result<()> {
    let mut reader = BufReader::new(pipe.try_clone()?);
    let mut decoder: Option<Decoder> = None;
    let mut submit_count = 0u32;
    let mut polled_first_frame = false;
    // submit 里预取到的首帧，等下一次 VIDEO_POLL 直接发出去。
    let mut stashed: Option<VideoFrame> = None;
    // OPENWSA_VIDEO_TRACE=1 时逐条记录 submit/poll 的结果：客机"停在 N 帧"这类
    // 间歇性互等需要知道是宿主先取不到帧还是客机不再 poll，见 status 文档。
    let trace = std::env::var_os("OPENWSA_VIDEO_TRACE").is_some();
    let mut trace_seq = 0u64;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            return Ok(());
        }
        let op = extract_json_string(&line, "op").unwrap_or_default();
        match op.as_str() {
            "VIDEO_CONFIGURE" => {
                let codec_name = extract_json_string(&line, "codec").unwrap_or_default();
                let Some(codec) = VideoCodec::parse(&codec_name) else {
                    write_json(pipe, "{\"ok\":false,\"error\":\"bad_codec\"}")?;
                    continue;
                };
                let client_input_delay = extract_json_u64(&line, "input_delay");
                // 冻结镜像的 4 个输入槽位接不住宿主 HEVC 的首帧延迟，见 HEVC_DECLINED。
                if codec == VideoCodec::Hevc && !hevc_host_decode_enabled(env, client_input_delay) {
                    env.log_line("video.log", HEVC_DECLINED);
                    write_json(
                        pipe,
                        &format!("{{\"ok\":false,\"error\":{}}}", json_escape(HEVC_DECLINED)),
                    )?;
                    continue;
                }
                let backend = extract_json_string(&line, "backend")
                    .and_then(|value| VideoBackend::parse(&value))
                    .unwrap_or(VideoBackend::Auto);
                // 客机不带 hwaccel 时按 auto；验收可以用 OPENWSA_VIDEO_HWACCEL 强制
                // qsv/d3d11va/none，不必重编镜像就能对照两条后端。
                let accel = std::env::var("OPENWSA_VIDEO_HWACCEL")
                    .ok()
                    .and_then(|value| HwAccel::parse(&value))
                    .or_else(|| {
                        extract_json_string(&line, "hwaccel")
                            .and_then(|value| HwAccel::parse(&value))
                    })
                    .unwrap_or(HwAccel::Auto);
                let width = extract_json_u64(&line, "width").unwrap_or(0) as u32;
                let height = extract_json_u64(&line, "height").unwrap_or(0) as u32;
                // 宽高只是提示：客机 Codec2 组件在 init 时通常还没拿到真实尺寸，
                // 会带自己接口的默认 320×240 过来。若按它起 ffmpeg 的 rawvideo
                // 读线程，1080p 帧会按 320×240 切，第一帧就 short read
                //（"failed to fill whole buffer"，2026-12-05 实测）。320×240 视为
                // “没有提示”，交给 SPS 解析（AVC）或后续 VIDEO_SUBMIT 的
                // width/height（HEVC/VP9/AV1）；真正的 320×240 码流也由 SPS
                // 或客机在 submit 头里的真实尺寸得到。
                let hint_is_component_default = width == 320 && height == 240;
                let size_hint = (width > 0 && height > 0 && !hint_is_component_default)
                    .then_some((width, height));
                match Decoder::create(codec, backend, accel, size_hint) {
                    Ok(new_decoder) => {
                        let backend_name = new_decoder.backend_name();
                        env.log_line(
                            "video.log",
                            &format!(
                                "configure codec={} hardware={} backend={backend_name}",
                                codec.name(),
                                new_decoder.hardware()
                            ),
                        );
                        let tuning_extra = video_configure_tuning_json();
                        let resp = format!(
                            "{{\"ok\":true,\"codec\":\"{}\",\"hardware\":{},\"backend\":{}{tuning_extra}}}\n",
                            codec.name(),
                            new_decoder.hardware(),
                            json_escape(&backend_name)
                        );
                        decoder = Some(new_decoder);
                        stashed = None;
                        pipe.write_all(resp.as_bytes())?;
                    }
                    Err(err) => {
                        env.log_line("video.log", &format!("configure failed: {err}"));
                        write_json(
                            pipe,
                            &format!("{{\"ok\":false,\"error\":{}}}", json_escape(&err)),
                        )?;
                    }
                }
            }
            "VIDEO_SUBMIT" => {
                let size = extract_json_u64(&line, "size").unwrap_or(0) as usize;
                let pts_us = extract_json_u64(&line, "pts_us").unwrap_or(0) as i64;
                // 客机在客户端 configure 之后给出的真实 picture-size；0/缺省表示未知。
                // HEVC/VP9/AV1 必须靠它才能起 rawvideo 读线程（AVC 优先用 SPS）。
                let width = extract_json_u64(&line, "width").unwrap_or(0) as u32;
                let height = extract_json_u64(&line, "height").unwrap_or(0) as u32;
                let size_hint = (width > 0 && height > 0).then_some((width, height));
                if size == 0 || size > MAX_ACCESS_UNIT_BYTES {
                    write_json(pipe, "{\"ok\":false,\"error\":\"bad_size\"}")?;
                    continue;
                }
                // 载荷先读掉，否则未配置时会把这段二进制留在管道里，后续请求全部错位。
                let mut payload = vec![0u8; size];
                reader.read_exact(&mut payload)?;
                let Some(active) = decoder.as_mut() else {
                    write_json(pipe, "{\"ok\":false,\"error\":\"not_configured\"}")?;
                    continue;
                };
                match active.submit(&payload, pts_us, size_hint) {
                    Ok(()) => {
                        // OPENWSA_VIDEO_DUMP=1 时把每个连接的第一个访问单元原样落盘，
                        // 便于离线复现宿主解码器收到的字节（诊断用，不影响正常运行）。
                        if std::env::var_os("OPENWSA_VIDEO_DUMP").is_some()
                            && submit_count < 80
                            && let Some(dir) = &env.run_dir
                        {
                            static DUMP_SEQ: std::sync::atomic::AtomicU32 =
                                std::sync::atomic::AtomicU32::new(0);
                            let seq = DUMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            let name = format!("video-au-{seq}.bin");
                            let _ = std::fs::write(dir.join(&name), &payload);
                            env.log_line(
                                "video.log",
                                &format!("dump {name} size={}", payload.len()),
                            );
                        }
                        // 前三次提交的尺寸足以判断客机送来的是访问单元还是整块输入缓冲
                        // （Codec2 的线性块容量可能是 max-input-size），逐帧记录会淹没日志。
                        if submit_count < 3 {
                            submit_count += 1;
                            env.log_line(
                                "video.log",
                                &format!("submit #{submit_count} size={size}"),
                            );
                        }
                        // 首帧预取：ffmpeg 要看到下一个访问单元才肯输出第一帧，而客机在
                        // 每次 submit 之后只 poll 约 30 ms。首帧没出来之前在这里等一小段
                        // 并把帧存起来，紧接着的 VIDEO_POLL 立刻拿到，避免"客机输入池喂满
                        // 就没人再 poll"的死锁（HEVC 1080p 实测）。
                        if stashed.is_none()
                            && !polled_first_frame
                            && let Ok(Some(frame)) = active.poll(120)
                        {
                            env.log_line(
                                "video.log",
                                &format!("prefetch first frame bytes={}", frame.data.len()),
                            );
                            stashed = Some(frame);
                        }
                        if trace {
                            trace_seq += 1;
                            env.log_line(
                                "video.log",
                                &format!(
                                    "trace#{trace_seq} submit size={size} pts={pts_us} ok stashed={}",
                                    stashed.is_some()
                                ),
                            );
                        }
                        write_json(pipe, "{\"ok\":true}")?
                    }
                    // 输入队列满：这是正常的流控信号，组件会等一会儿重送同一个访问单元。
                    // 这里不写日志（重试会刷屏），同时趁机取走一帧，把"读线程 → ffmpeg
                    // stdout → stdin"这条背压链松开，让写线程继续前进。
                    Err(err) if err == BUSY_ERROR => {
                        if stashed.is_none()
                            && let Ok(Some(frame)) = active.poll(2)
                        {
                            stashed = Some(frame);
                        }
                        if trace {
                            trace_seq += 1;
                            env.log_line(
                                "video.log",
                                &format!("trace#{trace_seq} submit size={size} pts={pts_us} busy"),
                            );
                        }
                        write_json(
                            pipe,
                            &format!("{{\"ok\":false,\"error\":{}}}", json_escape(BUSY_ERROR)),
                        )?
                    }
                    Err(err) => {
                        env.log_line("video.log", &format!("submit failed: {err}"));
                        write_json(
                            pipe,
                            &format!("{{\"ok\":false,\"error\":{}}}", json_escape(&err)),
                        )?;
                    }
                }
            }
            "VIDEO_POLL" => {
                let wait_ms = extract_json_u64(&line, "wait_ms").unwrap_or(0) as u32;
                let Some(active) = decoder.as_mut() else {
                    write_json(pipe, "{\"ok\":false,\"error\":\"not_configured\"}")?;
                    continue;
                };
                // submit 里预取到的首帧优先返回，不再碰解码器。
                let polled = match stashed.take() {
                    Some(frame) => Ok(Some(frame)),
                    None => active.poll(wait_ms.min(200)),
                };
                match polled {
                    Ok(Some(frame)) => {
                        if trace {
                            trace_seq += 1;
                            env.log_line(
                                "video.log",
                                &format!(
                                    "trace#{trace_seq} poll wait={wait_ms} => frame pts={}",
                                    frame.pts_us
                                ),
                            );
                        }
                        if !polled_first_frame {
                            polled_first_frame = true;
                            env.log_line(
                                "video.log",
                                &format!(
                                    "first frame {}x{} stride={} bytes={}",
                                    frame.width,
                                    frame.height,
                                    frame.stride,
                                    frame.data.len()
                                ),
                            );
                        }
                        if frame.data.len() > MAX_FRAME_BYTES {
                            write_json(pipe, "{\"ok\":false,\"error\":\"frame_too_large\"}")?;
                            continue;
                        }
                        pipe.write_all(frame.to_json_header().as_bytes())?;
                        pipe.write_all(&frame.data)?;
                        pipe.flush()?;
                    }
                    Ok(None) => {
                        if trace {
                            trace_seq += 1;
                            env.log_line(
                                "video.log",
                                &format!("trace#{trace_seq} poll wait={wait_ms} => empty"),
                            );
                        }
                        write_json(pipe, "{\"ok\":true,\"bytes\":0}")?
                    }
                    Err(err) => {
                        env.log_line("video.log", &format!("poll failed: {err}"));
                        write_json(
                            pipe,
                            &format!("{{\"ok\":false,\"error\":{}}}", json_escape(&err)),
                        )?;
                    }
                }
            }
            "VIDEO_FLUSH" => {
                if let Some(active) = decoder.as_mut() {
                    match active.flush() {
                        Ok(()) => write_json(pipe, "{\"ok\":true}")?,
                        Err(err) => write_json(
                            pipe,
                            &format!("{{\"ok\":false,\"error\":{}}}", json_escape(&err)),
                        )?,
                    }
                } else {
                    write_json(pipe, "{\"ok\":false,\"error\":\"not_configured\"}")?;
                }
            }
            "VIDEO_DRAIN" => {
                if let Some(active) = decoder.as_mut() {
                    match active.drain() {
                        Ok(()) => write_json(pipe, "{\"ok\":true}")?,
                        Err(err) => write_json(
                            pipe,
                            &format!("{{\"ok\":false,\"error\":{}}}", json_escape(&err)),
                        )?,
                    }
                } else {
                    write_json(pipe, "{\"ok\":false,\"error\":\"not_configured\"}")?;
                }
            }
            "VIDEO_CLOSE" => {
                write_json(pipe, "{\"ok\":true}")?;
                return Ok(());
            }
            "VIDEO_STATS" => {
                let (hardware, name, dims, dropped) = match decoder.as_ref() {
                    Some(active) => (
                        active.hardware(),
                        active.backend_name(),
                        active.dimensions(),
                        active.dropped_frames(),
                    ),
                    None => (false, String::new(), (0, 0), 0),
                };
                let resp = format!(
                    "{{\"ok\":true,\"hardware\":{},\"backend\":{},\"width\":{},\"height\":{},\"dropped\":{}}}\n",
                    hardware,
                    json_escape(&name),
                    dims.0,
                    dims.1,
                    dropped
                );
                pipe.write_all(resp.as_bytes())?;
            }
            _ => write_json(
                pipe,
                &format!(
                    "{{\"ok\":false,\"error\":{}}}",
                    json_escape(&format!("unknown_op:{op}"))
                ),
            )?,
        }
        pipe.flush()?;
    }
}

fn write_json(pipe: &mut std::fs::File, json: &str) -> io::Result<()> {
    pipe.write_all(json.as_bytes())?;
    pipe.write_all(b"\n")?;
    pipe.flush()
}

// ---------------------------------------------------------------------------
// `openwsa video probe`：在镜像构建之前先证明宿主解码这段码流。
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct ProbeReport {
    pub codec: VideoCodec,
    pub hardware: bool,
    pub backend: String,
    pub width: u32,
    pub height: u32,
    pub frames: usize,
    pub elapsed_ms: u128,
    pub dropped: u64,
}

impl ProbeReport {
    pub fn to_json(&self) -> String {
        format!(
            "{{\"codec\":\"{}\",\"hardware\":{},\"backend\":{},\"width\":{},\"height\":{},\"frames\":{},\"elapsed_ms\":{},\"dropped\":{}}}",
            self.codec.name(),
            self.hardware,
            json_escape(&self.backend),
            self.width,
            self.height,
            self.frames,
            self.elapsed_ms,
            self.dropped
        )
    }
}

fn store_frame(
    dir: Option<&std::path::Path>,
    frame: &VideoFrame,
    tag: &str,
    frames: &mut usize,
) -> Result<(), String> {
    *frames += 1;
    if let Some(dir) = dir {
        let name = format!("frame-{tag}.nv12");
        std::fs::write(dir.join(name), &frame.data).map_err(|e| format!("写帧失败: {e}"))?;
    }
    Ok(())
}
/// 解码一段 Annex-B H.264/HEVC 文件，用来在没有客机的情况下验证宿主解码链路。
/// VP9/AV1 的访问单元不是 Annex-B（宿主按 IVF 封装，见 `video_ffmpeg`），
/// 只能走客机 `VIDEO_*` 通道，这里直接返回错误。
pub fn probe_file(
    codec: VideoCodec,
    input: &std::path::Path,
    out_dir: Option<&std::path::Path>,
    backend: VideoBackend,
    accel: HwAccel,
) -> Result<ProbeReport, String> {
    if codec.is_ivf() {
        return Err(format!(
            "{} 不是 Annex-B 码流，probe 只支持 avc/hevc；vp9/av1 走客机 VIDEO_* 通道",
            codec.name()
        ));
    }
    let data = std::fs::read(input).map_err(|e| format!("读取 {} 失败: {e}", input.display()))?;
    let units = split_access_units_for(codec, &data);
    if units.is_empty() {
        return Err(format!("{} 里没有找到 Annex-B 起始码", input.display()));
    }
    if let Some(dir) = out_dir {
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("创建输出目录 {} 失败: {e}", dir.display()))?;
    }
    let started = Instant::now();
    let mut decoder = Decoder::create(codec, backend, accel, None)?;
    let mut frames = 0usize;
    let mut in_flight_bytes = 0usize;
    for (index, unit) in units.iter().enumerate() {
        // ffmpeg 的输入缓冲是 32 KiB 量级：在飞字节太少它会等着攒数据，太多又会把管道堵死。
        if decoder.pipe_backed() {
            let mut spins = 0;
            while in_flight_bytes > 256 * 1024 {
                match decoder.poll(0)? {
                    Some(frame) => {
                        store_frame(out_dir, &frame, &format!("{index:04}"), &mut frames)?;
                        in_flight_bytes = in_flight_bytes.saturating_sub(frame.data.len());
                    }
                    None => {
                        spins += 1;
                        if spins > 2000 {
                            break;
                        }
                        std::thread::yield_now();
                    }
                }
            }
        }
        let pts_us = (index as i64) * 33_333;
        // 宿主输入队列短暂满（busy）时先取帧再重送；与客机组件的重试逻辑一致。
        let mut attempts = 0;
        loop {
            match decoder.submit(unit, pts_us, None) {
                Ok(()) => break,
                Err(err) if err == BUSY_ERROR => {
                    attempts += 1;
                    if attempts > 2000 {
                        return Err("宿主解码器输入队列持续满（busy）".to_string());
                    }
                    if let Some(frame) = decoder.poll(2)? {
                        store_frame(out_dir, &frame, &format!("{index:04}"), &mut frames)?;
                        in_flight_bytes = in_flight_bytes.saturating_sub(frame.data.len());
                    }
                }
                Err(err) => return Err(err),
            }
        }
        in_flight_bytes += unit.len();
        while let Some(frame) = decoder.poll(0)? {
            store_frame(out_dir, &frame, &format!("{index:04}"), &mut frames)?;
            in_flight_bytes = in_flight_bytes.saturating_sub(frame.data.len());
        }
    }
    let _ = decoder.drain();
    // ffmpeg 的 flush 是异步的：等一小段没有新帧再收尾，而不是第一个空轮询就退出。
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut idle = 0;
    while Instant::now() < deadline {
        match decoder.poll(50) {
            Ok(Some(frame)) => {
                idle = 0;
                let tag = format!("drain-{frames:04}");
                store_frame(out_dir, &frame, &tag, &mut frames)?;
            }
            Ok(None) => {
                idle += 1;
                if idle >= 20 {
                    break;
                }
            }
            Err(err) => {
                if frames == 0 {
                    return Err(err);
                }
                break;
            }
        }
    }
    let (width, height) = decoder.dimensions();
    Ok(ProbeReport {
        codec,
        hardware: decoder.hardware(),
        backend: decoder.backend_name(),
        width,
        height,
        frames,
        elapsed_ms: started.elapsed().as_millis(),
        dropped: decoder.dropped_frames(),
    })
}

// ---------------------------------------------------------------------------
// Media Foundation FFI（手写，槽位顺序取自 SDK 头文件）
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
#[repr(C)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

const fn guid(data1: u32, data2: u16, data3: u16, data4: [u8; 8]) -> Guid {
    Guid {
        data1,
        data2,
        data3,
        data4,
    }
}

const MF_MT_MAJOR_TYPE: Guid = guid(
    0x48eb_a18e,
    0xf8c9,
    0x4687,
    [0xbf, 0x11, 0x0a, 0x74, 0xc9, 0xf9, 0x6a, 0x8f],
);
const MF_MT_SUBTYPE: Guid = guid(
    0xf7e3_4c9a,
    0x42e8,
    0x4714,
    [0xb7, 0x4b, 0xcb, 0x29, 0xd7, 0x2c, 0x35, 0xe5],
);
const MF_MT_FRAME_SIZE: Guid = guid(
    0x1652_c33d,
    0xd6b2,
    0x4012,
    [0xb8, 0x34, 0x72, 0x03, 0x08, 0x49, 0xa3, 0x7d],
);
const MF_MT_ALL_SAMPLES_INDEPENDENT: Guid = guid(
    0xc917_3739,
    0x5e56,
    0x461c,
    [0xb7, 0x13, 0x46, 0xfb, 0x99, 0x5c, 0xb9, 0x5f],
);
const MF_MT_INTERLACE_MODE: Guid = guid(
    0xe272_4bb8,
    0xe676,
    0x4806,
    [0xb4, 0xb2, 0xa8, 0xd6, 0xef, 0xb4, 0x4c, 0xcd],
);
const MF_MT_MPEG_SEQUENCE_HEADER: Guid = guid(
    0x3c03_6de7,
    0x3ad0,
    0x4c9e,
    [0x92, 0x16, 0xee, 0x6d, 0x6a, 0xc2, 0x1c, 0xb3],
);
const MF_MT_PIXEL_ASPECT_RATIO: Guid = guid(
    0xc637_6a1e,
    0x8d0a,
    0x4027,
    [0xbe, 0x45, 0x6d, 0x9a, 0x0a, 0xd3, 0x9b, 0xb6],
);
const MF_LOW_LATENCY: Guid = guid(
    0x9c27_891a,
    0xed7a,
    0x40e1,
    [0x88, 0xe8, 0xb2, 0x27, 0x27, 0xa0, 0x24, 0xee],
);
const MF_TRANSFORM_ASYNC_UNLOCK: Guid = guid(
    0xe566_6d6b,
    0x3422,
    0x4eb6,
    [0xa4, 0x21, 0xda, 0x7d, 0xb1, 0xf8, 0xe2, 0x07],
);
const MFSAMPLEEXTENSION_CLEANPOINT: Guid = guid(
    0x9cdf_01d8,
    0xa0f0,
    0x43ba,
    [0xb0, 0x77, 0xea, 0xa0, 0x6c, 0xbd, 0x72, 0x8a],
);
const MFT_FRIENDLY_NAME_ATTRIBUTE: Guid = guid(
    0x314f_fbae,
    0x5b41,
    0x4c95,
    [0x9c, 0x19, 0x4e, 0x7d, 0x58, 0x6f, 0xac, 0xe3],
);

const MFT_CATEGORY_VIDEO_DECODER: Guid = guid(
    0xd6c0_2d4b,
    0x6833,
    0x45b4,
    [0x97, 0x1a, 0x05, 0xa4, 0xb0, 0x4b, 0xab, 0x91],
);
const MF_MEDIA_TYPE_VIDEO: Guid = guid(
    0x7364_6976,
    0x0000,
    0x0010,
    [0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71],
);
const MF_VIDEO_FORMAT_H264: Guid = guid(
    0x3436_3248,
    0x0000,
    0x0010,
    [0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71],
);
const MF_VIDEO_FORMAT_HEVC: Guid = guid(
    0x4356_4548,
    0x0000,
    0x0010,
    [0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71],
);
const MF_VIDEO_FORMAT_NV12: Guid = guid(
    0x3231_564e,
    0x0000,
    0x0010,
    [0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71],
);

const IID_IMF_TRANSFORM: Guid = guid(
    0xbf94_c121,
    0x5b05,
    0x4e6f,
    [0x80, 0x00, 0xba, 0x59, 0x89, 0x61, 0x41, 0x4d],
);
const IID_IMF_MEDIA_EVENT_GENERATOR: Guid = guid(
    0x2cd0_bd52,
    0xbcd5,
    0x4b89,
    [0xb6, 0x2c, 0xea, 0xdc, 0x0c, 0x03, 0x1e, 0x7d],
);
const IID_IMF_2D_BUFFER_2: Guid = guid(
    0x33ae_5ea6,
    0x4316,
    0x436f,
    [0x8d, 0xdd, 0xd7, 0x3d, 0x22, 0xf8, 0x29, 0xec],
);

const MF_VERSION: u32 = 0x0002_0070;
const MFT_ENUM_FLAG_HARDWARE: u32 = 0x0000_0004;
const MFT_ENUM_FLAG_SYNCMFT: u32 = 0x0000_0001;
const MFT_ENUM_FLAG_ASYNCMFT: u32 = 0x0000_0002;
const MFT_ENUM_FLAG_LOCALMFT: u32 = 0x0000_0010;
const MFT_ENUM_FLAG_SORTANDFILTER: u32 = 0x0000_0040;
const MFT_ENUM_FLAG_SOFTWARE: u32 =
    MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_ASYNCMFT | MFT_ENUM_FLAG_LOCALMFT;

const MF_EVENT_FLAG_NO_WAIT: u32 = 0x0000_0001;
const METRANSFORM_NEED_INPUT: u32 = 601;
const METRANSFORM_HAVE_OUTPUT: u32 = 602;
const METRANSFORM_DRAIN_COMPLETE: u32 = 603;
const METRANSFORM_INPUT_STREAM_STATE_CHANGED: u32 = 605;

const MFT_MESSAGE_NOTIFY_BEGIN_STREAMING: u32 = 0x1000_0000;
const MFT_MESSAGE_NOTIFY_END_STREAMING: u32 = 0x1000_0001;
const MFT_MESSAGE_NOTIFY_START_OF_STREAM: u32 = 0x1000_0003;
const MFT_MESSAGE_COMMAND_FLUSH: u32 = 0x0000_0000;
const MFT_MESSAGE_COMMAND_DRAIN: u32 = 0x0000_0001;

const MF_E_NOTACCEPTING: i32 = 0xC00D_36B5u32 as i32;
const MF_E_TRANSFORM_STREAM_CHANGE: i32 = 0xC00D_6D61u32 as i32;
const MF_E_TRANSFORM_NEED_MORE_INPUT: i32 = 0xC00D_6D72u32 as i32;
const MF_E_TRANSFORM_TYPE_NOT_SET: i32 = 0xC00D_6D60u32 as i32;

#[repr(C)]
struct MftRegisterTypeInfo {
    major: Guid,
    sub: Guid,
}

#[repr(C)]
struct MftOutputStreamInfo {
    flags: u32,
    size: u32,
    alignment: u32,
}

#[repr(C)]
struct MftOutputDataBuffer {
    stream_id: u32,
    sample: *mut c_void,
    status: u32,
    events: *mut c_void,
}

type PfnMfStartup = unsafe extern "system" fn(u32, u32) -> i32;
type PfnMfCreateMediaType = unsafe extern "system" fn(*mut *mut c_void) -> i32;
type PfnMfCreateSample = unsafe extern "system" fn(*mut *mut c_void) -> i32;
type PfnMfCreateMemoryBuffer = unsafe extern "system" fn(u32, *mut *mut c_void) -> i32;
type PfnMftEnumEx = unsafe extern "system" fn(
    *const Guid,
    u32,
    *const MftRegisterTypeInfo,
    *const MftRegisterTypeInfo,
    *mut *mut *mut c_void,
    *mut u32,
) -> i32;
type PfnCoInitializeEx = unsafe extern "system" fn(*mut c_void, u32) -> i32;
type PfnCoTaskMemFree = unsafe extern "system" fn(*mut c_void);

struct MfApi {
    create_media_type: PfnMfCreateMediaType,
    create_sample: PfnMfCreateSample,
    create_memory_buffer: PfnMfCreateMemoryBuffer,
    enum_ex: PfnMftEnumEx,
    co_init: PfnCoInitializeEx,
    co_task_free: PfnCoTaskMemFree,
}

// SAFETY: 函数指针与 DLL 句柄在进程生命周期内有效，Media Foundation 本身是线程安全的。
unsafe impl Send for MfApi {}
unsafe impl Sync for MfApi {}

static MF_API: OnceLock<Result<MfApi, String>> = OnceLock::new();

fn mf_api() -> Result<&'static MfApi, String> {
    MF_API
        .get_or_init(|| {
            fn to_wide(s: &str) -> Vec<u16> {
                s.encode_utf16().chain(std::iter::once(0)).collect()
            }
            // SAFETY: 动态加载系统 DLL 并按 SDK 声明的签名取函数指针，进程内只做一次。
            unsafe {
                let mfplat = LoadLibraryW(to_wide("mfplat.dll").as_ptr());
                let ole32 = LoadLibraryW(to_wide("ole32.dll").as_ptr());
                if mfplat.is_null() || ole32.is_null() {
                    if !mfplat.is_null() {
                        FreeLibrary(mfplat);
                    }
                    if !ole32.is_null() {
                        FreeLibrary(ole32);
                    }
                    return Err("无法加载 mfplat.dll / ole32.dll".to_string());
                }
                let load = |module: HMODULE, name: &[u8]| -> Result<*const c_void, String> {
                    // SAFETY: 调用方保证模块句柄有效，name 以 NUL 结尾。
                    let proc = GetProcAddress(module, name.as_ptr());
                    proc.map(|p| p as *const c_void)
                        .ok_or_else(|| format!("缺少符号 {}", String::from_utf8_lossy(name)))
                };
                let startup: PfnMfStartup = std::mem::transmute(load(mfplat, b"MFStartup\0")?);
                let create_media_type: PfnMfCreateMediaType =
                    std::mem::transmute(load(mfplat, b"MFCreateMediaType\0")?);
                let create_sample: PfnMfCreateSample =
                    std::mem::transmute(load(mfplat, b"MFCreateSample\0")?);
                let create_memory_buffer: PfnMfCreateMemoryBuffer =
                    std::mem::transmute(load(mfplat, b"MFCreateMemoryBuffer\0")?);
                let enum_ex: PfnMftEnumEx = std::mem::transmute(load(mfplat, b"MFTEnumEx\0")?);
                let co_init: PfnCoInitializeEx =
                    std::mem::transmute(load(ole32, b"CoInitializeEx\0")?);
                let co_task_free: PfnCoTaskMemFree =
                    std::mem::transmute(load(ole32, b"CoTaskMemFree\0")?);
                // MFSTARTUP_FULL：硬件 MFT 缓存要完整初始化，LITE 会漏掉硬件解码器。
                let hr = startup(MF_VERSION, 0);
                if hr < 0 {
                    return Err(format!("MFStartup 失败: 0x{:08X}", hr as u32));
                }
                Ok(MfApi {
                    create_media_type,
                    create_sample,
                    create_memory_buffer,
                    enum_ex,
                    co_init,
                    co_task_free,
                })
            }
        })
        .as_ref()
        .map_err(|err| err.clone())
}

unsafe fn com_fn<F: Copy>(obj: *mut c_void, index: usize) -> F {
    // SAFETY: 调用方保证 obj 是有效的 COM 接口指针，index 在该接口的虚表范围内。
    let vtbl = unsafe { *(obj as *const *const usize) };
    let slot = unsafe { *vtbl.add(index) };
    unsafe { std::mem::transmute_copy(&slot) }
}

unsafe fn release_com(obj: *mut c_void) {
    if obj.is_null() {
        return;
    }
    // SAFETY: IUnknown::Release 是槽位 2。
    let release: unsafe extern "system" fn(*mut c_void) -> u32 = unsafe { com_fn(obj, 2) };
    unsafe {
        release(obj);
    }
}

struct Com(*mut c_void);

impl Com {
    unsafe fn from_raw(ptr: *mut c_void) -> Option<Self> {
        (!ptr.is_null()).then_some(Self(ptr))
    }

    fn raw(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: 持有期间引用计数有效，Drop 时释放一次。
        unsafe { release_com(self.0) };
    }
}

fn hr_ok(hr: i32, what: &str) -> Result<(), String> {
    if hr >= 0 {
        Ok(())
    } else {
        Err(format!("{what} 失败: 0x{:08X}", hr as u32))
    }
}

unsafe fn com_query_interface(obj: *mut c_void, iid: &Guid, out: *mut *mut c_void) -> i32 {
    // SAFETY: IUnknown::QueryInterface 槽位 0。
    let f: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32 =
        unsafe { com_fn(obj, 0) };
    unsafe { f(obj, iid, out) }
}

unsafe fn attrs_set_u32(obj: *mut c_void, key: &Guid, value: u32) -> i32 {
    // SAFETY: IMFAttributes::SetUINT32 槽位 21。
    let f: unsafe extern "system" fn(*mut c_void, *const Guid, u32) -> i32 =
        unsafe { com_fn(obj, 21) };
    unsafe { f(obj, key, value) }
}

unsafe fn attrs_set_u64(obj: *mut c_void, key: &Guid, value: u64) -> i32 {
    // SAFETY: 槽位 22。
    let f: unsafe extern "system" fn(*mut c_void, *const Guid, u64) -> i32 =
        unsafe { com_fn(obj, 22) };
    unsafe { f(obj, key, value) }
}

unsafe fn attrs_set_guid(obj: *mut c_void, key: &Guid, value: &Guid) -> i32 {
    // SAFETY: 槽位 24。
    let f: unsafe extern "system" fn(*mut c_void, *const Guid, *const Guid) -> i32 =
        unsafe { com_fn(obj, 24) };
    unsafe { f(obj, key, value) }
}

unsafe fn attrs_get_u64(obj: *mut c_void, key: &Guid, value: *mut u64) -> i32 {
    // SAFETY: 槽位 8。
    let f: unsafe extern "system" fn(*mut c_void, *const Guid, *mut u64) -> i32 =
        unsafe { com_fn(obj, 8) };
    unsafe { f(obj, key, value) }
}

unsafe fn attrs_set_blob(obj: *mut c_void, key: &Guid, data: &[u8]) -> i32 {
    // SAFETY: IMFAttributes::SetBlob 槽位 26。
    let f: unsafe extern "system" fn(*mut c_void, *const Guid, *const u8, u32) -> i32 =
        unsafe { com_fn(obj, 26) };
    unsafe { f(obj, key, data.as_ptr(), data.len() as u32) }
}

unsafe fn attrs_get_guid(obj: *mut c_void, key: &Guid, value: *mut Guid) -> i32 {
    // SAFETY: 槽位 10。
    let f: unsafe extern "system" fn(*mut c_void, *const Guid, *mut Guid) -> i32 =
        unsafe { com_fn(obj, 10) };
    unsafe { f(obj, key, value) }
}

unsafe fn attrs_get_alloc_string(obj: *mut c_void, key: &Guid) -> Option<String> {
    let mut wide: *mut u16 = std::ptr::null_mut();
    let mut len: u32 = 0;
    // SAFETY: IMFAttributes::GetAllocatedString 槽位 13。
    let f: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut u16, *mut u32) -> i32 =
        unsafe { com_fn(obj, 13) };
    let hr = unsafe { f(obj, key, &mut wide, &mut len) };
    if hr < 0 || wide.is_null() {
        return None;
    }
    let slice = unsafe { std::slice::from_raw_parts(wide, len as usize) };
    let text = String::from_utf16_lossy(slice);
    // SAFETY: 字符串由 CoTaskMemAlloc 分配，用匹配的 free 释放。
    if let Ok(api) = mf_api() {
        unsafe { (api.co_task_free)(wide.cast()) };
    }
    Some(text)
}

unsafe fn attrs_activate_object(activate: *mut c_void, iid: &Guid, out: *mut *mut c_void) -> i32 {
    // SAFETY: IMFActivate::ActivateObject 槽位 33。
    let f: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32 =
        unsafe { com_fn(activate, 33) };
    unsafe { f(activate, iid, out) }
}

unsafe fn com_process_message(transform: *mut c_void, message: u32, param: usize) -> i32 {
    // SAFETY: IMFTransform::ProcessMessage 槽位 23。
    let f: unsafe extern "system" fn(*mut c_void, u32, usize) -> i32 =
        unsafe { com_fn(transform, 23) };
    unsafe { f(transform, message, param) }
}

unsafe fn com_process_input(
    transform: *mut c_void,
    stream_id: u32,
    sample: *mut c_void,
    flags: u32,
) -> i32 {
    // SAFETY: 槽位 24。
    let f: unsafe extern "system" fn(*mut c_void, u32, *mut c_void, u32) -> i32 =
        unsafe { com_fn(transform, 24) };
    unsafe { f(transform, stream_id, sample, flags) }
}

unsafe fn com_process_output(
    transform: *mut c_void,
    flags: u32,
    count: u32,
    buffers: *mut MftOutputDataBuffer,
    status: *mut u32,
) -> i32 {
    // SAFETY: 槽位 25。
    let f: unsafe extern "system" fn(
        *mut c_void,
        u32,
        u32,
        *mut MftOutputDataBuffer,
        *mut u32,
    ) -> i32 = unsafe { com_fn(transform, 25) };
    unsafe { f(transform, flags, count, buffers, status) }
}

unsafe fn com_get_output_available_type(
    transform: *mut c_void,
    stream_id: u32,
    index: u32,
    out: *mut *mut c_void,
) -> i32 {
    // SAFETY: 槽位 14。
    let f: unsafe extern "system" fn(*mut c_void, u32, u32, *mut *mut c_void) -> i32 =
        unsafe { com_fn(transform, 14) };
    unsafe { f(transform, stream_id, index, out) }
}

unsafe fn com_get_output_current_type(
    transform: *mut c_void,
    stream_id: u32,
    out: *mut *mut c_void,
) -> i32 {
    // SAFETY: 槽位 18。
    let f: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32 =
        unsafe { com_fn(transform, 18) };
    unsafe { f(transform, stream_id, out) }
}

unsafe fn com_set_output_type(
    transform: *mut c_void,
    stream_id: u32,
    media_type: *mut c_void,
    flags: u32,
) -> i32 {
    // SAFETY: 槽位 16。
    let f: unsafe extern "system" fn(*mut c_void, u32, *mut c_void, u32) -> i32 =
        unsafe { com_fn(transform, 16) };
    unsafe { f(transform, stream_id, media_type, flags) }
}

unsafe fn com_set_input_type(
    transform: *mut c_void,
    stream_id: u32,
    media_type: *mut c_void,
    flags: u32,
) -> i32 {
    // SAFETY: 槽位 15。
    let f: unsafe extern "system" fn(*mut c_void, u32, *mut c_void, u32) -> i32 =
        unsafe { com_fn(transform, 15) };
    unsafe { f(transform, stream_id, media_type, flags) }
}

unsafe fn com_get_output_stream_info(
    transform: *mut c_void,
    stream_id: u32,
    info: *mut MftOutputStreamInfo,
) -> i32 {
    // SAFETY: 槽位 7。
    let f: unsafe extern "system" fn(*mut c_void, u32, *mut MftOutputStreamInfo) -> i32 =
        unsafe { com_fn(transform, 7) };
    unsafe { f(transform, stream_id, info) }
}

unsafe fn media_buffer_lock(
    buffer: *mut c_void,
    data: *mut *mut u8,
    max_len: *mut u32,
    cur_len: *mut u32,
) -> i32 {
    // SAFETY: IMFMediaBuffer::Lock 槽位 3。
    let f: unsafe extern "system" fn(*mut c_void, *mut *mut u8, *mut u32, *mut u32) -> i32 =
        unsafe { com_fn(buffer, 3) };
    unsafe { f(buffer, data, max_len, cur_len) }
}

unsafe fn media_buffer_unlock(buffer: *mut c_void) -> i32 {
    // SAFETY: 槽位 4。
    let f: unsafe extern "system" fn(*mut c_void) -> i32 = unsafe { com_fn(buffer, 4) };
    unsafe { f(buffer) }
}

unsafe fn media_buffer_set_length(buffer: *mut c_void, len: u32) -> i32 {
    // SAFETY: 槽位 6。
    let f: unsafe extern "system" fn(*mut c_void, u32) -> i32 = unsafe { com_fn(buffer, 6) };
    unsafe { f(buffer, len) }
}

unsafe fn sample_add_buffer(sample: *mut c_void, buffer: *mut c_void) -> i32 {
    // SAFETY: IMFSample::AddBuffer 槽位 42。
    let f: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32 =
        unsafe { com_fn(sample, 42) };
    unsafe { f(sample, buffer) }
}

unsafe fn sample_set_time(sample: *mut c_void, time: i64) -> i32 {
    // SAFETY: 槽位 36。
    let f: unsafe extern "system" fn(*mut c_void, i64) -> i32 = unsafe { com_fn(sample, 36) };
    unsafe { f(sample, time) }
}

unsafe fn sample_set_duration(sample: *mut c_void, duration: i64) -> i32 {
    // SAFETY: IMFSample::SetSampleDuration 槽位 38。
    let f: unsafe extern "system" fn(*mut c_void, i64) -> i32 = unsafe { com_fn(sample, 38) };
    unsafe { f(sample, duration) }
}

unsafe fn sample_get_time(sample: *mut c_void, time: *mut i64) -> i32 {
    // SAFETY: 槽位 35。
    let f: unsafe extern "system" fn(*mut c_void, *mut i64) -> i32 = unsafe { com_fn(sample, 35) };
    unsafe { f(sample, time) }
}

unsafe fn sample_convert_to_contiguous(sample: *mut c_void, out: *mut *mut c_void) -> i32 {
    // SAFETY: 槽位 41。
    let f: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
        unsafe { com_fn(sample, 41) };
    unsafe { f(sample, out) }
}

unsafe fn event_generator_get_event(
    event_gen: *mut c_void,
    flags: u32,
    out: *mut *mut c_void,
) -> i32 {
    // SAFETY: IMFMediaEventGenerator::GetEvent 槽位 3。
    let f: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32 =
        unsafe { com_fn(event_gen, 3) };
    unsafe { f(event_gen, flags, out) }
}

unsafe fn media_event_get_type(event: *mut c_void, out: *mut u32) -> i32 {
    // SAFETY: IMFMediaEvent::GetType 槽位 33。
    let f: unsafe extern "system" fn(*mut c_void, *mut u32) -> i32 = unsafe { com_fn(event, 33) };
    unsafe { f(event, out) }
}

unsafe fn imf_2d_buffer2_lock(
    buffer: *mut c_void,
    flags: u32,
    scan0: *mut *mut u8,
    pitch: *mut i32,
    start: *mut *mut u8,
    len: *mut u32,
) -> i32 {
    // SAFETY: IMF2DBuffer2::Lock2DSize 槽位 10。
    let f: unsafe extern "system" fn(
        *mut c_void,
        u32,
        *mut *mut u8,
        *mut i32,
        *mut *mut u8,
        *mut u32,
    ) -> i32 = unsafe { com_fn(buffer, 10) };
    unsafe { f(buffer, flags, scan0, pitch, start, len) }
}

unsafe fn imf_2d_buffer_unlock(buffer: *mut c_void) -> i32 {
    // SAFETY: IMF2DBuffer::Unlock2D 槽位 4。
    let f: unsafe extern "system" fn(*mut c_void) -> i32 = unsafe { com_fn(buffer, 4) };
    unsafe { f(buffer) }
}

unsafe fn copy_nv12(
    scan0: *mut u8,
    pitch: i32,
    buffer_start: *mut u8,
    buffer_len: u32,
    width: u32,
    height: u32,
    pts_100ns: i64,
) -> Result<Option<VideoFrame>, String> {
    if scan0.is_null() || pitch <= 0 || width == 0 || height == 0 {
        return Err("输出缓冲区参数非法".to_string());
    }
    let stride = pitch as usize;
    let needed = stride * (height as usize) * 3 / 2;
    // 亮度从 scan0 开始；色度平面在亮度平面之后（NV12 半平面）。
    let start = scan0 as usize;
    let end = start + needed;
    let limit = if buffer_start.is_null() {
        usize::MAX
    } else {
        buffer_start as usize + buffer_len as usize
    };
    if end > limit {
        return Err(format!(
            "NV12 帧越界：需要 {} 字节，缓冲区只剩 {}",
            needed,
            limit.saturating_sub(start)
        ));
    }
    let mut data = vec![0u8; needed];
    // SAFETY: 上面的边界检查保证 [scan0, end) 在缓冲区范围内。
    unsafe { std::ptr::copy_nonoverlapping(scan0, data.as_mut_ptr(), needed) };
    Ok(Some(VideoFrame {
        pts_us: pts_100ns / 10,
        width,
        height,
        stride: stride as u32,
        data,
    }))
}

unsafe fn enumerate_activates(
    api: &'static MfApi,
    codec: VideoCodec,
    flags: u32,
) -> Result<Vec<(Com, Option<String>)>, String> {
    let Some(sub) = codec.mf_subtype() else {
        return Ok(Vec::new());
    };
    let input = MftRegisterTypeInfo {
        major: MF_MEDIA_TYPE_VIDEO,
        sub,
    };
    let output = MftRegisterTypeInfo {
        major: MF_MEDIA_TYPE_VIDEO,
        sub: MF_VIDEO_FORMAT_NV12,
    };
    let mut activates: *mut *mut c_void = std::ptr::null_mut();
    let mut count: u32 = 0;
    let flags = flags | MFT_ENUM_FLAG_SORTANDFILTER;
    // SAFETY: MFTEnumEx 的参数与返回的 IMFActivate 数组由 Media Foundation 分配。
    let hr = unsafe {
        (api.enum_ex)(
            &MFT_CATEGORY_VIDEO_DECODER,
            flags,
            &input,
            &output,
            &mut activates,
            &mut count,
        )
    };
    hr_ok(hr, "MFTEnumEx")?;
    let mut out = Vec::new();
    if activates.is_null() {
        return Ok(out);
    }
    for index in 0..count as usize {
        // SAFETY: 数组长度由 count 给出。
        let raw = unsafe { *activates.add(index) };
        let Some(activate) = (unsafe { Com::from_raw(raw) }) else {
            continue;
        };
        // SAFETY: 读 MFT 友好名，读不到就用 None。
        let name = unsafe { attrs_get_alloc_string(activate.raw(), &MFT_FRIENDLY_NAME_ATTRIBUTE) };
        out.push((activate, name));
    }
    // SAFETY: 数组本身由 CoTaskMemAlloc 分配，元素引用已各自持有。
    unsafe { (api.co_task_free)(activates.cast()) };
    Ok(out)
}

unsafe fn set_bitstream_input_type(
    transform: *mut c_void,
    codec: VideoCodec,
    csd: Option<&[u8]>,
) -> Result<(), String> {
    let api = mf_api()?;
    let mut media_type: *mut c_void = std::ptr::null_mut();
    // SAFETY: MFCreateMediaType 返回新的 IMFMediaType。
    let hr = unsafe { (api.create_media_type)(&mut media_type) };
    hr_ok(hr, "MFCreateMediaType")?;
    let media_type = unsafe { Com::from_raw(media_type) }
        .ok_or_else(|| "MFCreateMediaType 返回空".to_string())?;
    // SAFETY: 填主类型与子类型。
    unsafe {
        let hr = attrs_set_guid(media_type.raw(), &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO);
        hr_ok(hr, "SetGUID(MF_MT_MAJOR_TYPE)")?;
        let subtype = codec.mf_subtype().ok_or_else(|| {
            format!(
                "Media Foundation 后端不支持 {}（只支持 avc/hevc）",
                codec.name()
            )
        })?;
        let hr = attrs_set_guid(media_type.raw(), &MF_MT_SUBTYPE, &subtype);
        hr_ok(hr, "SetGUID(MF_MT_SUBTYPE)")?;
        let _ = attrs_set_u32(media_type.raw(), &MF_MT_ALL_SAMPLES_INDEPENDENT, 1);
        if let Some(csd) = csd {
            let hr = attrs_set_blob(media_type.raw(), &MF_MT_MPEG_SEQUENCE_HEADER, csd);
            hr_ok(hr, "SetBlob(MF_MT_MPEG_SEQUENCE_HEADER)")?;
        }
    }
    // SAFETY: IMFTransform::SetInputType 槽位 15。
    let hr = unsafe { com_set_input_type(transform, 0, media_type.raw(), 0) };
    hr_ok(hr, "IMFTransform::SetInputType")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny_stream() -> Vec<u8> {
        include_bytes!("../../tests/data/tiny.h264").to_vec()
    }

    /// HEVC 的访问单元切分：参数集 / 前缀 SEI 归入第一个图像，切片按
    /// `first_slice_segment_in_pic_flag` 分段，AUD 总是新访问单元。
    #[test]
    fn splits_hevc_access_units_on_first_slice_segment() {
        fn push_nal(stream: &mut Vec<u8>, nal_type: u8, payload: &[u8]) {
            // 3 字节起始码 + 2 字节 NAL 头（type<<1，nuh_layer_id/temporal_id 取 1）。
            stream.extend_from_slice(&[0u8, 0, 1, (nal_type << 1) & 0xfe, 1]);
            stream.extend_from_slice(payload);
        }
        let mut stream = Vec::new();
        push_nal(&mut stream, 32, &[0x0c, 0x01]); // VPS
        push_nal(&mut stream, 33, &[0x0c, 0x02]); // SPS
        push_nal(&mut stream, 34, &[0x0c, 0x03]); // PPS
        push_nal(&mut stream, 39, &[0x05, 0x04]); // 前缀 SEI
        push_nal(&mut stream, 19, &[0x80, 0xaf, 0x10]); // IDR，first_slice=1
        push_nal(&mut stream, 1, &[0x00, 0x01, 0x02]); // 同一图像的第二片
        push_nal(&mut stream, 1, &[0x80, 0x05, 0x06]); // 下一图像
        push_nal(&mut stream, 1, &[0x80, 0x07, 0x08]); // 再下一图像
        let units = split_access_units_for(VideoCodec::Hevc, &stream);
        assert_eq!(units.len(), 3, "三个图像应切成三个访问单元");
        assert_eq!(
            nal_starts(units[0]).len(),
            6,
            "参数集/SEI 与前两片归第一个访问单元"
        );
        assert_eq!(nal_starts(units[1]).len(), 1);
        assert_eq!(nal_starts(units[2]).len(), 1);

        // AUD 即使出现在切片之前，也是新访问单元的起点。
        let mut with_aud = Vec::new();
        push_nal(&mut with_aud, 19, &[0x80, 0x01]);
        push_nal(&mut with_aud, 35, &[0x50]); // AUD 不是 VCL，但标志新访问单元
        push_nal(&mut with_aud, 1, &[0x80, 0x02]);
        let units = split_access_units_for(VideoCodec::Hevc, &with_aud);
        assert_eq!(units.len(), 2);
    }

    #[test]
    fn splits_access_units_on_parameter_sets_and_first_slice() {
        let data = tiny_stream();
        let units = split_access_units(&data);
        assert_eq!(units.len(), 5, "tiny.h264 是 5 帧");
        for unit in &units {
            assert!(unit.starts_with(&[0, 0, 0, 1]) || unit.starts_with(&[0, 0, 1]));
            assert!(unit.len() > 10);
        }
        // 每个访问单元只应包含一个 first_mb_in_slice=0 的切片。
        let total_slices: usize = units
            .iter()
            .map(|u| {
                nal_starts(u)
                    .iter()
                    .filter(|(s, h)| (1..=5).contains(&(h & 0x1f)) && first_mb_zero(&u[*s..]))
                    .count()
            })
            .sum();
        assert_eq!(total_slices, 5);
    }

    #[test]
    fn video_protocol_round_trip_over_named_pipe() {
        use std::io::{BufRead, BufReader, Read, Write};

        let pipe_name = format!(r"\\.\pipe\openwsa-video-test-{}", std::process::id());
        let mut server = crate::vm::bridge::create_pipe_server(&pipe_name, false).unwrap();
        let env = BridgeEnv::for_tests(false);
        let handle = std::thread::spawn(move || {
            use std::os::windows::io::AsRawHandle;
            crate::vm::bridge::accept_pipe_client(server.as_raw_handle()).unwrap();
            let _ = handle_video_connection(&mut server, &env);
        });

        let mut client = crate::vm::pipe::open_client_pipe(
            &pipe_name,
            true,
            std::time::Duration::from_secs(2),
            None,
        )
        .unwrap();
        let mut reader = BufReader::new(client.try_clone().unwrap());

        let read_line = |reader: &mut BufReader<std::fs::File>| -> String {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            line.trim().to_string()
        };

        // VP9 在 Media Foundation 后端没有解码格式：VIDEO_CONFIGURE 必须回
        // {"ok":false}，客机组件据此返回 C2_NOT_FOUND 落到系统软解。
        client
            .write_all(b"{\"op\":\"VIDEO_CONFIGURE\",\"codec\":\"vp9\",\"backend\":\"mf\"}\n")
            .unwrap();
        client.flush().unwrap();
        let rejected = read_line(&mut reader);
        assert!(rejected.contains("\"ok\":false"), "{rejected}");

        let data = tiny_stream();
        client
            .write_all(b"{\"op\":\"VIDEO_CONFIGURE\",\"codec\":\"avc\"}\n")
            .unwrap();
        client.flush().unwrap();
        let configured = read_line(&mut reader);
        assert!(configured.contains("\"ok\":true"), "{configured}");
        let units = split_access_units(&data);
        for (index, unit) in units.iter().enumerate() {
            let header = format!(
                "{{\"op\":\"VIDEO_SUBMIT\",\"size\":{},\"pts_us\":{},\"width\":64,\"height\":64}}\n",
                unit.len(),
                index * 33333
            );
            client.write_all(header.as_bytes()).unwrap();
            client.write_all(unit).unwrap();
            client.flush().unwrap();
            let resp = read_line(&mut reader);
            assert!(resp.contains("\"ok\":true"), "submit {index}: {resp}");
        }

        // MS 的软件 H.264 MFT 在收到 EOS 之前不出帧（见 status 文档）；先 drain 再取。
        client.write_all(b"{\"op\":\"VIDEO_DRAIN\"}\n").unwrap();
        client.flush().unwrap();
        let drained = read_line(&mut reader);
        assert!(drained.contains("\"ok\":true"), "{drained}");

        let mut frames = 0;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while frames < units.len() && std::time::Instant::now() < deadline {
            client
                .write_all(b"{\"op\":\"VIDEO_POLL\",\"wait_ms\":50}\n")
                .unwrap();
            client.flush().unwrap();
            let header = read_line(&mut reader);
            let bytes = crate::vm::bridge::extract_json_u64(&header, "bytes").unwrap_or(0) as usize;
            assert!(header.contains("\"ok\":true"), "poll: {header}");
            if bytes == 0 {
                continue;
            }
            assert!(header.contains("nv12"), "{header}");
            let mut payload = vec![0u8; bytes];
            reader.read_exact(&mut payload).unwrap();
            let stride =
                crate::vm::bridge::extract_json_u64(&header, "stride").unwrap_or(64) as usize;
            assert_eq!(payload.len(), stride * 64 * 3 / 2);
            frames += 1;
        }
        assert_eq!(frames, 5, "drain 之后应经管道回传 5 帧");

        client.write_all(b"{\"op\":\"VIDEO_CLOSE\"}\n").unwrap();
        client.flush().unwrap();
        let closed = read_line(&mut reader);
        assert!(closed.contains("\"ok\":true"), "{closed}");
        let _ = handle.join();
    }
    #[test]
    fn decodes_in_spawned_thread() {
        let _ = mf_api().unwrap();
        let handle = std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(|| {
                let data = tiny_stream();
                let units = split_access_units(&data);
                let mut decoder = MfVideoDecoder::create(VideoCodec::Avc).unwrap();
                std::thread::sleep(std::time::Duration::from_millis(200));
                for (index, unit) in units.iter().enumerate() {
                    decoder.submit(unit, (index as i64) * 33_333, None).unwrap();
                }
                let _ = decoder.drain();
                let mut frames = 0;
                for _ in 0..50 {
                    if decoder.poll(20).unwrap().is_some() {
                        frames += 1;
                    }
                }
                frames
            })
            .unwrap();
        assert_eq!(handle.join().unwrap(), 5);
    }
    #[test]
    fn lists_h264_decoders() {
        let decoders = list_decoders(VideoCodec::Avc).expect("枚举 H.264 解码器");
        assert!(!decoders.is_empty(), "本机至少要有软件解码器");
    }

    #[test]
    fn decodes_five_frames_to_nv12() {
        let data = tiny_stream();
        let units = split_access_units(&data);
        let mut decoder = MfVideoDecoder::create(VideoCodec::Avc).expect("create decoder");
        for (index, unit) in units.iter().enumerate() {
            decoder
                .submit(unit, (index as i64) * 33_333, None)
                .unwrap_or_else(|err| panic!("submit 第 {index} 帧失败: {err}"));
        }
        let _ = decoder.drain();
        let mut frames = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        while frames.len() < units.len() && Instant::now() < deadline {
            if let Some(frame) = decoder.poll(50).expect("poll") {
                frames.push(frame);
            }
        }
        assert_eq!(frames.len(), 5, "应解出 5 帧，实际 {}", frames.len());
        for frame in &frames {
            assert_eq!((frame.width, frame.height), (64, 64));
            assert!(frame.stride >= 64);
            assert_eq!(
                frame.data.len(),
                (frame.stride as usize) * 64 * 3 / 2,
                "NV12 大小 = stride * height * 3 / 2"
            );
        }
        // 画面不能是全黑或全白的常量帧：求一下亮度方差。
        let y_plane: Vec<u8> = frames[1]
            .data
            .chunks(frames[1].stride as usize)
            .take(64)
            .flatten()
            .copied()
            .collect();
        let mean = y_plane.iter().map(|v| *v as f64).sum::<f64>() / y_plane.len() as f64;
        let var = y_plane
            .iter()
            .map(|v| {
                let d = *v as f64 - mean;
                d * d
            })
            .sum::<f64>()
            / y_plane.len() as f64;
        assert!(var > 10.0, "测试图应该有纹理，方差 {var}");
    }

    #[test]
    fn parses_video_codec_names() {
        for (value, codec) in [
            ("avc", VideoCodec::Avc),
            ("H264", VideoCodec::Avc),
            ("video/avc", VideoCodec::Avc),
            ("hevc", VideoCodec::Hevc),
            ("video/hevc", VideoCodec::Hevc),
            ("vp9", VideoCodec::Vp9),
            ("video/vp9", VideoCodec::Vp9),
            ("video/x-vnd.on2.vp9", VideoCodec::Vp9),
            ("av1", VideoCodec::Av1),
            ("video/av1", VideoCodec::Av1),
            ("video/av01", VideoCodec::Av1),
            ("video/x-vnd.on2.av01", VideoCodec::Av1),
        ] {
            assert_eq!(VideoCodec::parse(value), Some(codec), "{value}");
        }
        assert_eq!(VideoCodec::parse("vp8"), None);
        assert_eq!(VideoCodec::parse(""), None);

        assert_eq!(VideoCodec::Avc.name(), "avc");
        assert_eq!(VideoCodec::Hevc.name(), "hevc");
        assert_eq!(VideoCodec::Vp9.name(), "vp9");
        assert_eq!(VideoCodec::Av1.name(), "av1");
        assert!(!VideoCodec::Avc.is_ivf());
        assert!(!VideoCodec::Hevc.is_ivf());
        assert!(VideoCodec::Vp9.is_ivf());
        assert!(VideoCodec::Av1.is_ivf());
    }

    #[test]
    fn hevc_policy_flag_parsing() {
        for value in ["1", "on", "ON", "true", " yes "] {
            assert!(env_flag_is_on(value), "{value}");
        }
        for value in ["0", "off", "", "no", "disabled"] {
            assert!(!env_flag_is_on(value), "{value}");
        }
        // 自动放行：image_version >= 1.1.0 或 input_delay >= 8；1.0.0 且无 input_delay 默认拒绝
        assert!(!hevc_host_decode_enabled_with(None, "", None));
        assert!(!hevc_host_decode_enabled_with(None, "1.0.0", Some(4)));
        assert!(hevc_host_decode_enabled_with(None, "1.1.0", None));
        assert!(hevc_host_decode_enabled_with(None, "1.2.3", None));
        assert!(hevc_host_decode_enabled_with(None, "1.0.0", Some(8)));
        // 环境变量显式覆盖优先
        assert!(!hevc_host_decode_enabled_with(Some("0"), "1.1.0", Some(8)));
        assert!(hevc_host_decode_enabled_with(Some("1"), "1.0.0", Some(4)));
    }

    #[test]
    fn media_foundation_rejects_vp9_and_av1() {
        for codec in [VideoCodec::Vp9, VideoCodec::Av1] {
            assert!(
                list_decoders(codec).expect("枚举 vp9/av1").is_empty(),
                "{} 没有 Media Foundation 解码格式",
                codec.name()
            );
            // 后端 = mf 时 create 必须失败；VIDEO_CONFIGURE 的错误路径据此回 ok:false。
            let err = match Decoder::create(codec, VideoBackend::Mf, HwAccel::None, None) {
                Ok(_) => panic!("{} 不应有 MF 解码器", codec.name()),
                Err(err) => err,
            };
            assert!(
                err.contains("Media Foundation 后端不支持"),
                "{}: {err}",
                codec.name()
            );
            let err = match MfVideoDecoder::create(codec) {
                Ok(_) => panic!("{} 不应有 MF 解码器", codec.name()),
                Err(err) => err,
            };
            assert!(err.contains(codec.name()), "{err}");
        }
    }

    #[test]
    fn backends_json_has_empty_mf_list_for_vp9_and_av1() {
        for codec in [VideoCodec::Vp9, VideoCodec::Av1] {
            let json = backends_json(codec);
            assert!(
                json.contains(&format!("\"codec\":\"{}\"", codec.name())),
                "{json}"
            );
            assert!(json.contains("\"mf\":[]"), "{json}");
        }
    }
}
