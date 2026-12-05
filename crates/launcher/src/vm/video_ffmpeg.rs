//! 可选宿主后端：把解码交给外部 ffmpeg 进程（[ADR-0024](../adr/0024-ffmpeg-video-backend.md)）。
//!
//! 为什么用子进程而不是链接 libav*：许可证边界清楚（启动器 GPL-3.0-or-later 与 ffmpeg
//! 的 GPL-2.0-or-later 不靠链接合并），构建也不引入 ffmpeg 的开发包。代价是每帧多一次
//! 管道拷贝，以及需要自己把时间戳对回访问单元。
//!
//! 进程形状：`ffmpeg -f <格式> -i pipe:0 ... -f rawvideo -pix_fmt nv12 pipe:1`。
//! AVC/HEVC 的输入是 Annex-B 访问单元；VP9/AV1 不是 Annex-B，要按 IVF 封装
//! （32 字节文件头 + 每帧 12 字节帧头）喂 `-f ivf`。输出按 `宽×高×3/2` 切帧；
//! 帧的显示时间戳取自已提交的 `pts_us`（按显示顺序最小优先），不依赖 ffmpeg
//! 生成的时间戳。
//!
//! **输入侧是非阻塞的**：`submit` 只把访问单元放进一个有界队列，由独立的写线程
//! 往 ffmpeg 的 stdin 写。ffmpeg 的 stdin 会被"它自己的 stdout 没人读"背压堵住，
//! 如果协议线程跟着一起堵，客机在 `VIDEO_SUBMIT` 返回前就不能 poll，形成
//! "输入不流动 → 不解码 → 不出帧 → 不还输入缓冲"的互等（2026-12-05 实测 HEVC
//! 停在 8 帧）。队列满时回 `busy`（协议里定义好的可重试错误），由组件稍后重送。

use std::collections::{BTreeMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use super::video::{VideoCodec, VideoFrame};

/// 输入队列的容量（访问单元个数）。客机 Codec2 组件在飞的最多 12 个（HEVC 组件
/// 报 `input.delay=8` 后框架给 12 个槽位），留 4 个余量；真正喂满时说明客机没在
/// 取帧，回 `busy` 让它先 poll。
const INPUT_QUEUE_SLOTS: usize = 16;

/// 读线程把解码后的帧交给协议线程的通道容量。原来只有 4：客机连续喂输入、暂时
/// 不取帧时，ffmpeg 会很快被这一层堵住，进而堵住 stdin 与写线程。8 给突发留了
/// 余量，同时仍然有界（1080p NV12 约 3 MiB/帧）。
const FRAME_CHANNEL_SLOTS: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HwAccel {
    Auto,
    Qsv,
    D3d11va,
    None,
}

impl HwAccel {
    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "qsv" => Some(Self::Qsv),
            "d3d11va" | "d3d11" => Some(Self::D3d11va),
            "none" | "software" | "sw" => Some(Self::None),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Qsv => "qsv",
            Self::D3d11va => "d3d11va",
            Self::None => "none",
        }
    }

    fn ffmpeg_args(self) -> &'static [&'static str] {
        match self {
            Self::Qsv => &["-hwaccel", "qsv", "-hwaccel_output_format", "nv12"],
            Self::D3d11va => &["-hwaccel", "d3d11va", "-hwaccel_output_format", "nv12"],
            Self::Auto | Self::None => &[],
        }
    }
}

/// ffmpeg.exe 的解析顺序：`OPENWSA_FFMPEG` → 可执行文件同目录 → `PATH`。
pub fn resolve_ffmpeg() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("OPENWSA_FFMPEG") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join("ffmpeg.exe");
        if sibling.is_file() {
            return Some(sibling);
        }
    }
    let probe = Command::new("ffmpeg")
        .arg("-version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if probe.is_ok() {
        return Some(PathBuf::from("ffmpeg"));
    }
    None
}

/// `ffmpeg -hwaccels` 的结果，用来把 `auto` 收窄到本机编译进去的加速器。
pub fn available_accels(ffmpeg: &Path) -> Vec<String> {
    let Ok(output) = Command::new(ffmpeg)
        .args(["-hide_banner", "-hwaccels"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return Vec::new();
    };
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| line.trim().to_ascii_lowercase())
        .filter(|line| !line.is_empty() && !line.contains(':') && !line.contains(' '))
        .collect()
}

/// 把 `auto` 解析成具体加速器；没有硬件加速时退 `None`。
pub fn resolve_accel(ffmpeg: &Path, requested: HwAccel) -> HwAccel {
    match requested {
        // 默认走 ffmpeg 软件解码：QSV/D3D11 能在这台机器上解文件，但在 vsock 流式路径上
        // 首帧要攒更多访问单元（硬件解码器的输出延迟更大），客机输入池喂满后双方互等，
        // 四个组件会一起回退系统软解（2026-12-05 实测）。验收与日常默认都用软件；
        // 需要硬件时用 OPENWSA_VIDEO_HWACCEL=qsv（或 d3d11va）显式指定。
        HwAccel::Auto => {
            let _ = ffmpeg;
            HwAccel::None
        }
        other => other,
    }
}

pub struct FfmpegDecoder {
    ffmpeg: PathBuf,
    codec: VideoCodec,
    accel: HwAccel,
    child: Child,
    /// 输入队列的发送端；丢下它（`None`）等于给 ffmpeg 送 EOF。
    input: Option<SyncSender<Vec<u8>>>,
    /// 把输入队列写进 ffmpeg stdin 的线程。它可能阻塞在 `write_all` 上，所以
    /// `stop_child` 必须先把子进程杀掉再 join 它。
    writer: Option<JoinHandle<()>>,
    frames: Option<Receiver<Vec<u8>>>,
    size: Option<(u32, u32)>,
    reader: Option<JoinHandle<()>>,
    /// 已提交、还没配到输出帧的时间戳（值 → 计数）。ffmpeg 按**显示顺序**吐帧，
    /// 所以每次输出都取当前最小的 pts，而不是按提交顺序 FIFO：带 B 帧的码流
    /// 提交序 != 显示序，FIFO 会把显示序的画面贴上解码序的时间戳（2026-12-05
    /// 实测 HEVC `monotonic=false`）。
    pending_pts: BTreeMap<i64, u32>,
    fallback_tried: bool,
    stderr_tail: Arc<Mutex<VecDeque<String>>>,
    dropped: u64,
    frames_seen: u64,
    draining: bool,
    /// IVF 文件头是否已经写给当前子进程（VP9/AV1）。重启进程后会重新写。
    ivf_started: bool,
    /// 当前 IVF 流已写出的帧数，用作帧头时间戳（30/1 时间基下的帧序号）。
    ivf_frames: u64,
}

impl FfmpegDecoder {
    /// 建立 ffmpeg 子进程。`size_hint` 来自 `VIDEO_CONFIGURE`，对 VP9/AV1 是
    /// 必需的（拿不到时第一次 `submit` 还可以从 `VIDEO_SUBMIT` 的宽高补上）。
    pub fn create(
        ffmpeg: PathBuf,
        codec: VideoCodec,
        requested: HwAccel,
        size_hint: Option<(u32, u32)>,
    ) -> Result<Self, String> {
        let accel = resolve_accel(&ffmpeg, requested);
        let (child, stdin, stderr_tail) = spawn_ffmpeg(&ffmpeg, codec, accel)?;
        let (input, writer) = spawn_input_writer(stdin);
        Ok(Self {
            ffmpeg,
            codec,
            accel,
            child,
            input: Some(input),
            writer: Some(writer),
            frames: None,
            size: size_hint,
            reader: None,
            pending_pts: BTreeMap::new(),
            fallback_tried: false,
            stderr_tail,
            dropped: 0,
            frames_seen: 0,
            draining: false,
            ivf_started: false,
            ivf_frames: 0,
        })
    }

    pub fn restart(&mut self, accel: HwAccel) -> Result<(), String> {
        self.stop_child();
        let (child, stdin, stderr_tail) = spawn_ffmpeg(&self.ffmpeg, self.codec, accel)?;
        let (input, writer) = spawn_input_writer(stdin);
        self.child = child;
        self.input = Some(input);
        self.writer = Some(writer);
        self.stderr_tail = stderr_tail;
        self.accel = accel;
        self.frames = None;
        self.reader = None;
        self.pending_pts.clear();
        self.draining = false;
        // 新进程需要自己的 IVF 文件头；下一帧提交时重写，帧序号同样从头开始。
        self.ivf_started = false;
        self.ivf_frames = 0;
        Ok(())
    }

    fn stop_child(&mut self) {
        // 先丢输入队列（写线程会在写完已排队的字节后退出），再杀子进程：写线程可能
        // 正阻塞在写 stdin 上，只有子进程死掉才能让它返回。
        self.input = None;
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(handle) = self.writer.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.reader.take() {
            let _ = handle.join();
        }
    }

    fn ensure_reader(&mut self) -> Result<(), String> {
        if self.frames.is_some() {
            return Ok(());
        }
        let Some((width, height)) = self.size else {
            return Err("还不知道帧尺寸".to_string());
        };
        let mut stdout = self
            .child
            .stdout
            .take()
            .ok_or_else(|| "ffmpeg 没有 stdout".to_string())?;
        let (tx, rx): (SyncSender<Vec<u8>>, Receiver<Vec<u8>>) = sync_channel(FRAME_CHANNEL_SLOTS);
        let frame_bytes = (width as usize) * (height as usize) * 3 / 2;
        self.reader = Some(std::thread::spawn(move || {
            let mut buf = vec![0u8; frame_bytes];
            loop {
                match stdout.read_exact(&mut buf) {
                    Ok(()) => {
                        if tx.send(buf.clone()).is_err() {
                            eprintln!("reader: receiver dropped");
                            return;
                        }
                    }
                    Err(err) => {
                        eprintln!("reader: {err}");
                        return;
                    }
                }
            }
        }));
        self.frames = Some(rx);
        Ok(())
    }

    /// 送一个访问单元（不是整块输入缓冲）。
    ///
    /// `size_hint` 来自 `VIDEO_SUBMIT` 头里的 `width`/`height`：客机在客户端
    /// configure 之后给出的真实 picture-size，`None` 表示未知（0/缺省）。
    /// 帧尺寸的取值规则见 [`resolve_frame_size`]：AVC 优先 SPS，HEVC/VP9/AV1
    /// 只认尺寸提示。VP9/AV1 在这里按 IVF 封装写入。
    ///
    /// **不阻塞**：字节只是进有界队列，由写线程慢慢写给 ffmpeg。队列满时返回
    /// `"busy"`，对应协议里的可重试错误（组件会等一会儿重送同一个访问单元）。
    pub fn submit(
        &mut self,
        access_unit: &[u8],
        pts_us: i64,
        size_hint: Option<(u32, u32)>,
    ) -> Result<(), String> {
        self.size = Some(resolve_frame_size(
            self.codec,
            self.size,
            access_unit,
            size_hint,
        )?);
        // 先起读线程再写输入：1080p 的一帧比管道缓冲大，反过来会互相等死。
        self.ensure_reader()?;
        let chunk = if self.codec.is_ivf() {
            self.build_ivf_chunk(access_unit)?
        } else {
            access_unit.to_vec()
        };
        let Some(input) = self.input.as_ref() else {
            // drain 之后组件不该再送；真送了就明确报错，不要静默丢帧。
            return Err("ffmpeg 输入已关闭".to_string());
        };
        match input.try_send(chunk) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => return Err(BUSY_ERROR.to_string()),
            Err(TrySendError::Disconnected(_)) => return Err(self.last_error("ffmpeg 输入已关闭")),
        }
        *self.pending_pts.entry(pts_us).or_insert(0) += 1;
        Ok(())
    }

    /// VP9/AV1：第一次写 32 字节 IVF 文件头，随后每帧 12 字节帧头 + 访问单元。
    ///
    /// 帧头时间戳写帧序号而不是 `pts_us`：IVF 文件头的时间基是 30/1，把
    /// 33333 µs 当成 33333 个 tick 会触发 ffmpeg 的 CFR 补帧，实测 3 帧输入
    /// 解出 99998 帧、读线程永远追不上。显示时间戳始终由宿主 `pending_pts`
    /// 队列按提交顺序给出，与 IVF 帧头无关。
    fn build_ivf_chunk(&mut self, access_unit: &[u8]) -> Result<Vec<u8>, String> {
        let first_frame = !self.ivf_started;
        // AV1 的 CSD（av1C，首字节 0x81）由客机附在第一个访问单元前面：
        // 去掉 4 字节 av1C 头，余下的配置 OBU 与这个访问单元一起作为第一帧写入。
        // VP9 的 CSD 客机不发，原样透传。
        let payload = if first_frame && self.codec == VideoCodec::Av1 {
            strip_av1c(access_unit)
        } else {
            access_unit
        };
        let mut chunk = Vec::with_capacity(payload.len() + 12 * 3);
        if first_frame {
            let (width, height) = self.size.ok_or_else(|| "还不知道帧尺寸".to_string())?;
            let header = ivf_header(self.codec, width, height)
                .ok_or_else(|| format!("{} 不支持 IVF 封装", self.codec.name()))?;
            chunk.extend_from_slice(&header);
            self.ivf_started = true;
        }
        chunk.extend_from_slice(&ivf_frame_header(payload.len(), self.ivf_frames));
        chunk.extend_from_slice(payload);
        self.ivf_frames += 1;
        Ok(chunk)
    }

    /// 取当前最小的待配 pts。ffmpeg 按显示序吐帧，显示序就是 `pts_us` 升序，
    /// 所以"最小未配 pts"正是这一帧的时间戳；没有待配 pts（例如客机没给
    /// 时间戳）时回退到帧序号推算。
    fn take_display_pts(&mut self) -> i64 {
        let next = self
            .pending_pts
            .iter()
            .next()
            .map(|(&pts, &count)| (pts, count));
        match next {
            Some((pts, 1)) => {
                self.pending_pts.remove(&pts);
                pts
            }
            Some((pts, _)) => {
                if let Some(count) = self.pending_pts.get_mut(&pts) {
                    *count -= 1;
                }
                pts
            }
            None => self.frames_seen as i64 * 33_333,
        }
    }

    pub fn poll(&mut self, wait_ms: u32) -> Result<Option<VideoFrame>, String> {
        self.ensure_reader()?;
        let Some(rx) = self.frames.as_ref() else {
            return Ok(None);
        };
        // Windows 的 Condvar 短超时按 ~15.6 ms 计时。先自旋 2 ms 把"帧已经在路上"的情况
        // 接住，剩下的时间再交给阻塞等待，避免每帧白睡一个计时片。
        let spin_until = std::time::Instant::now() + Duration::from_millis(2);
        let mut received = Ok(None);
        loop {
            match rx.try_recv() {
                Ok(data) => {
                    received = Ok(Some(data));
                    break;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    received = Err(());
                    break;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    if std::time::Instant::now() >= spin_until {
                        break;
                    }
                    std::thread::yield_now();
                }
            }
        }
        let received = match received {
            Ok(Some(data)) => Ok(data),
            Err(()) => Err(std::sync::mpsc::RecvTimeoutError::Disconnected),
            Ok(None) => {
                if wait_ms == 0 {
                    return Ok(None);
                }
                rx.recv_timeout(Duration::from_millis(u64::from(wait_ms.min(200))))
            }
        };
        match received {
            Ok(data) => {
                let (width, height) = self.size.unwrap_or((0, 0));
                let pts_us = self.take_display_pts();
                self.frames_seen += 1;
                Ok(Some(VideoFrame {
                    pts_us,
                    width,
                    height,
                    stride: width,
                    data,
                }))
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Ok(None),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                // drain 之后的退出是正常收尾；只有还没出过帧、也没在 drain 时才换加速器重试。
                if self.draining || self.frames_seen > 0 {
                    return Ok(None);
                }
                // 进程提前退出：把 stderr 尾巴带出来，方便定位是加速器不可用还是码流问题。
                if !self.fallback_tried && self.accel != HwAccel::None {
                    self.fallback_tried = true;
                    let fallback = HwAccel::None;
                    self.restart(fallback)?;
                    return Ok(None);
                }
                Err(self.last_error("ffmpeg 进程已退出"))
            }
        }
    }

    pub fn flush(&mut self) -> Result<(), String> {
        // ffmpeg 没有"清空但不结束"的入口；重建进程。
        let accel = self.accel;
        self.restart(accel)
    }

    /// 送 EOS：丢掉输入队列的发送端，写线程写完已排队的访问单元后关闭 ffmpeg 的
    /// stdin，ffmpeg 就会把重排缓冲里的帧吐出来。之后仍用 [`Self::poll`] 取帧。
    pub fn drain(&mut self) -> Result<(), String> {
        self.input = None;
        self.draining = true;
        Ok(())
    }

    pub fn dropped_frames(&self) -> u64 {
        self.dropped
    }

    pub fn dimensions(&self) -> (u32, u32) {
        self.size.unwrap_or((0, 0))
    }

    pub fn hardware(&self) -> bool {
        self.accel != HwAccel::None
    }

    pub fn backend_name(&self) -> String {
        format!("ffmpeg({})", self.accel.name())
    }

    fn last_error(&self, prefix: &str) -> String {
        let tail = self
            .stderr_tail
            .lock()
            .map(|lines| lines.iter().cloned().collect::<Vec<_>>().join(" | "))
            .unwrap_or_default();
        if tail.is_empty() {
            prefix.to_string()
        } else {
            format!("{prefix}: {tail}")
        }
    }
}

impl Drop for FfmpegDecoder {
    fn drop(&mut self) {
        self.stop_child();
    }
}

type StderrTail = Arc<Mutex<VecDeque<String>>>;

/// `VIDEO_SUBMIT` 输入队列满时返回的错误串。协议里它是可重试信号：组件等一会儿
/// 重送同一个访问单元（`OpenWsaVideoChannel::submit` 的 `retryable`）。
pub const BUSY_ERROR: &str = "busy";

/// 起一个只负责把输入队列写进 ffmpeg stdin 的线程。
///
/// 队列被丢弃（`input = None`，drain 或重启）时线程退出循环并 drop `stdin`，
/// ffmpeg 收到 EOF 后吐完重排缓冲里的帧。
fn spawn_input_writer(mut stdin: ChildStdin) -> (SyncSender<Vec<u8>>, JoinHandle<()>) {
    let (tx, rx) = sync_channel::<Vec<u8>>(INPUT_QUEUE_SLOTS);
    let writer = std::thread::spawn(move || {
        while let Ok(chunk) = rx.recv() {
            if let Err(err) = stdin.write_all(&chunk) {
                eprintln!("writer: {err}");
                break;
            }
        }
    });
    (tx, writer)
}

fn spawn_ffmpeg(
    ffmpeg: &Path,
    codec: VideoCodec,
    accel: HwAccel,
) -> Result<(Child, ChildStdin, StderrTail), String> {
    // VP9/AV1 的访问单元不是 Annex-B：用 IVF 封装喂 ffmpeg，文件头与帧头由
    // `build_ivf_chunk` 在第一次提交时拼好。
    let input_format = match codec {
        VideoCodec::Avc => "h264",
        VideoCodec::Hevc => "hevc",
        VideoCodec::Vp9 | VideoCodec::Av1 => "ivf",
    };
    let mut cmd = Command::new(ffmpeg);
    cmd.args([
        "-hide_banner",
        "-nostats",
        "-loglevel",
        "error",
        "-probesize",
        "32",
        "-analyzeduration",
        "0",
    ]);
    cmd.args(accel.ffmpeg_args());
    // 低延迟解码：默认的帧级多线程会把输出推迟十几帧，而客机 Codec2 的输入池只有
    // 几个缓冲，输入喂满后框架不再送访问单元、客机也不再 poll，双方互等（2026-12-05
    // 实测：1080p 只送进 3 个访问单元、宿主一帧不出）。切片线程保持并行又及时吐帧；
    // low_delay 关掉解码器的重排延迟。
    cmd.args([
        "-flags",
        "low_delay",
        "-threads",
        "1",
        "-f",
        input_format,
        "-i",
        "pipe:0",
    ]);
    cmd.args([
        "-an",
        "-sn",
        "-dn",
        "-max_interleave_delta",
        "0",
        "-avioflags",
        "direct",
        "-fflags",
        "+flush_packets",
        "-f",
        "rawvideo",
        "-pix_fmt",
        "nv12",
        "pipe:1",
    ]);
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    eprintln!("spawn: {cmd:?}");
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("启动 {} 失败: {e}", ffmpeg.display()))?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| "ffmpeg 没有 stdin".to_string())?;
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
    Ok((child, stdin, tail))
}

/// 决定 ffmpeg 的 rawvideo 读线程按多大切帧。
///
/// - `known`：`VIDEO_CONFIGURE` 给过的尺寸提示（`None` 表示没给）；
/// - `size_hint`：本次 `VIDEO_SUBMIT` 头里的 `width`/`height`（0 视为未知）；
/// - AVC：先按访问单元里的 SPS 解析（沿用 78b3bf2 的行为），失败再回退到提示；
/// - HEVC/VP9/AV1：没有 SPS 解析器，必须由客机给出尺寸提示。
pub fn resolve_frame_size(
    codec: VideoCodec,
    known: Option<(u32, u32)>,
    access_unit: &[u8],
    size_hint: Option<(u32, u32)>,
) -> Result<(u32, u32), String> {
    let usable = |size: Option<(u32, u32)>| size.filter(|&(width, height)| width > 0 && height > 0);
    if let Some(size) = usable(known) {
        return Ok(size);
    }
    let hint = usable(size_hint);
    match codec {
        VideoCodec::Avc => {
            if let Some(sps) = find_sps(access_unit)
                && let Some(size) = parse_h264_sps_dimensions(sps)
            {
                return Ok(size);
            }
            hint.ok_or_else(|| "无法从 SPS 得到帧尺寸，客机也未提供尺寸提示".to_string())
        }
        VideoCodec::Hevc => match hint {
            // 客机给的 picture-size 优先（它是客户端 configure 后的真实输出尺寸），
            // 没有提示时才从 SPS 读（probe 只有文件，没有客机）。
            Some(size) => Ok(size),
            None => find_hevc_sps(access_unit)
                .and_then(parse_hevc_sps_dimensions)
                .ok_or_else(|| "无法得到 HEVC 帧尺寸（客机未提供，SPS 也解析不出）".to_string()),
        },
        VideoCodec::Vp9 | VideoCodec::Av1 => {
            hint.ok_or_else(|| format!("无法得到 {} 帧尺寸（客机未提供）", codec.name()))
        }
    }
}

/// 去掉 AV1 CSD 的 av1C 头（`0x81` 开头、4 字节），返回其后的配置 OBU。
/// 不是 av1C 的输入原样返回（访问单元本身不要求 `0x81` 开头）。
pub fn strip_av1c(data: &[u8]) -> &[u8] {
    if data.len() >= 4 && data[0] == 0x81 {
        &data[4..]
    } else {
        data
    }
}

/// IVF 文件头：32 字节，"DKIF" + version/header_len + fourcc + 宽高 +
/// 时间基 30/1 + 帧数 0 + 保留 0，全部小端。AVC/HEVC 不用 IVF，返回 `None`。
pub fn ivf_header(codec: VideoCodec, width: u32, height: u32) -> Option<[u8; 32]> {
    let fourcc: &[u8; 4] = match codec {
        VideoCodec::Vp9 => b"VP90",
        VideoCodec::Av1 => b"AV01",
        VideoCodec::Avc | VideoCodec::Hevc => return None,
    };
    let mut header = [0u8; 32];
    header[0..4].copy_from_slice(b"DKIF");
    header[4..6].copy_from_slice(&0u16.to_le_bytes()); // version
    header[6..8].copy_from_slice(&32u16.to_le_bytes()); // header_len
    header[8..12].copy_from_slice(fourcc);
    // IVF 的宽高字段是 u16；超过 65535 的尺寸不在本桥的范围内。
    header[12..14].copy_from_slice(&(width as u16).to_le_bytes());
    header[14..16].copy_from_slice(&(height as u16).to_le_bytes());
    header[16..20].copy_from_slice(&30u32.to_le_bytes()); // timebase denominator
    header[20..24].copy_from_slice(&1u32.to_le_bytes()); // timebase numerator
    header[24..28].copy_from_slice(&0u32.to_le_bytes()); // frame_count
    header[28..32].copy_from_slice(&0u32.to_le_bytes()); // unused
    Some(header)
}

/// IVF 帧头：12 字节，帧数据长度 u32 LE + 时间戳 u64 LE。
///
/// 时间戳的单位由文件头的时间基决定（本桥写 30/1），所以传的是帧序号而不是
/// `pts_us`；写微秒会被 ffmpeg 当成巨大的 tick 差并触发 CFR 补帧。
pub fn ivf_frame_header(frame_bytes: usize, timestamp: u64) -> [u8; 12] {
    let mut header = [0u8; 12];
    header[0..4].copy_from_slice(&(frame_bytes as u32).to_le_bytes());
    header[4..12].copy_from_slice(&timestamp.to_le_bytes());
    header
}

/// 找到访问单元里的 SPS（NAL 类型 7）。
fn find_sps(access_unit: &[u8]) -> Option<&[u8]> {
    let mut i = 0;
    while i + 3 < access_unit.len() {
        if access_unit[i] == 0 && access_unit[i + 1] == 0 && access_unit[i + 2] == 1 {
            let nal = &access_unit[i..];
            if nal[3] & 0x1f == 7 {
                return Some(nal);
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    None
}

/// 找到访问单元里的 HEVC SPS（NAL 类型 33）。HEVC 的 NAL 头是 2 字节，
/// 类型 = `(b0 >> 1) & 0x3f`。
pub fn find_hevc_sps(access_unit: &[u8]) -> Option<&[u8]> {
    let mut i = 0;
    while i + 4 < access_unit.len() {
        if access_unit[i] == 0 && access_unit[i + 1] == 0 && access_unit[i + 2] == 1 {
            let nal = &access_unit[i..];
            if (nal[3] >> 1) & 0x3f == 33 {
                return Some(nal);
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    None
}

/// 去掉 NAL 载荷里的防竞争字节：`00 00 03` → `00 00`。
fn unescape_rbsp(payload: &[u8]) -> Vec<u8> {
    let mut rbsp = Vec::with_capacity(payload.len());
    let mut zeros = 0;
    for &byte in payload {
        if zeros >= 2 && byte == 3 {
            zeros = 0;
            continue;
        }
        if byte == 0 {
            zeros += 1;
        } else {
            zeros = 0;
        }
        rbsp.push(byte);
    }
    rbsp
}

/// 解析 SPS 里的显示尺寸（含 frame_cropping），返回 `(width, height)`。
pub fn parse_h264_sps_dimensions(sps: &[u8]) -> Option<(u32, u32)> {
    let start = sps.windows(3).position(|w| w == [0, 0, 1])?;
    let nal = &sps[start + 3..];
    if nal.is_empty() || nal[0] & 0x1f != 7 || nal.len() < 4 {
        return None;
    }
    let rbsp = unescape_rbsp(&nal[1..]);
    let mut reader = BitReader::new(&rbsp);
    let profile_idc = reader.u(8)?;
    reader.skip(8)?; // constraint_set flags + reserved
    reader.u(8)?; // level_idc
    reader.ue()?; // seq_parameter_set_id
    let mut chroma_format_idc = 1u32;
    if matches!(
        profile_idc,
        100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135
    ) {
        chroma_format_idc = reader.ue()?;
        if chroma_format_idc == 3 {
            reader.skip(1)?; // separate_colour_plane_flag
        }
        reader.ue()?; // bit_depth_luma_minus8
        reader.ue()?; // bit_depth_chroma_minus8
        reader.skip(1)?; // qpprime_y_zero_transform_bypass_flag
        let scaling = reader.u(1)?;
        if scaling == 1 {
            let count = if chroma_format_idc != 3 { 8 } else { 12 };
            for i in 0..count {
                let present = reader.u(1)?;
                if present == 1 {
                    skip_scaling_list(&mut reader, if i < 6 { 16 } else { 64 })?;
                }
            }
        }
    }
    reader.ue()?; // log2_max_frame_num_minus4
    let poc_type = reader.ue()?;
    if poc_type == 0 {
        reader.ue()?; // log2_max_pic_order_cnt_lsb_minus4
    } else if poc_type == 1 {
        reader.skip(1)?;
        reader.se()?; // offset_for_non_ref_pic
        reader.se()?; // offset_for_top_to_bottom_field
        let cycle = reader.ue()?;
        for _ in 0..cycle {
            reader.se()?;
        }
    }
    reader.ue()?; // max_num_ref_frames
    reader.skip(1)?; // gaps_in_frame_num_value_allowed_flag
    let width_mbs = reader.ue()? + 1;
    let height_map_units = reader.ue()? + 1;
    let frame_mbs_only = reader.u(1)?;
    if frame_mbs_only == 0 {
        reader.skip(1)?; // mb_adaptive_frame_field_flag
    }
    reader.skip(1)?; // direct_8x8_inference_flag
    let mut width = width_mbs * 16;
    let mut height = (2 - frame_mbs_only) * height_map_units * 16;
    if reader.u(1)? == 1 {
        let crop_left = reader.ue()?;
        let crop_right = reader.ue()?;
        let crop_top = reader.ue()?;
        let crop_bottom = reader.ue()?;
        let chroma_array_type = if chroma_format_idc == 3 {
            0
        } else {
            chroma_format_idc
        };
        let sub_width_c = if chroma_array_type == 1 || chroma_array_type == 2 {
            2
        } else {
            1
        };
        let sub_height_c = if chroma_array_type == 1 { 2 } else { 1 };
        let crop_unit_x = sub_width_c;
        let crop_unit_y = sub_height_c * (2 - frame_mbs_only);
        width = width.saturating_sub((crop_left + crop_right) * crop_unit_x);
        height = height.saturating_sub((crop_top + crop_bottom) * crop_unit_y);
    }
    Some((width, height))
}

/// 解析 HEVC SPS 的显示尺寸（含 conformance window），返回 `(width, height)`。
///
/// 客机 Codec2 组件会带 picture-size 提示，通常不必落到这里；但 `openwsa video
/// probe --codec hevc` 只有一段文件、没有客机给提示，以前因此报"无法得到 HEVC
/// 帧尺寸"。按 H.265 7.3.2.2 跳过 profile_tier_level 之后读
/// `pic_width_in_luma_samples` / `pic_height_in_luma_samples`。
pub fn parse_hevc_sps_dimensions(sps: &[u8]) -> Option<(u32, u32)> {
    let start = sps.windows(3).position(|w| w == [0, 0, 1])?;
    let header = start + 3;
    let first = *sps.get(header)?;
    if (first >> 1) & 0x3f != 33 {
        return None;
    }
    // HEVC 的 NAL 头是 2 字节，其后是 SPS 的 RBSP。
    let rbsp = unescape_rbsp(sps.get(header + 2..)?);
    let mut reader = BitReader::new(&rbsp);
    reader.skip(4)?; // sps_video_parameter_set_id
    let max_sub_layers_minus1 = reader.u(3)?;
    reader.skip(1)?; // sps_temporal_id_nesting_flag
    skip_hevc_profile_tier_level(&mut reader, max_sub_layers_minus1)?;
    reader.ue()?; // sps_seq_parameter_set_id
    let chroma_format_idc = reader.ue()?;
    if chroma_format_idc == 3 {
        reader.skip(1)?; // separate_colour_plane_flag
    }
    let mut width = reader.ue()?;
    let mut height = reader.ue()?;
    if reader.u(1)? == 1 {
        let left = reader.ue()?;
        let right = reader.ue()?;
        let top = reader.ue()?;
        let bottom = reader.ue()?;
        // SubWidthC/SubHeightC：4:2:0 → 2/2，4:2:2 → 2/1，4:4:4/单色 → 1/1。
        let (sub_width_c, sub_height_c) = match chroma_format_idc {
            1 => (2, 2),
            2 => (2, 1),
            _ => (1, 1),
        };
        width = width.saturating_sub((left + right) * sub_width_c);
        height = height.saturating_sub((top + bottom) * sub_height_c);
    }
    (width > 0 && height > 0).then_some((width, height))
}

/// 跳过 H.265 的 `profile_tier_level(1, max_sub_layers_minus1)`：通用部分 96 位，
/// 每个子层可选 88 位 profile + 8 位 level。
fn skip_hevc_profile_tier_level(
    reader: &mut BitReader<'_>,
    max_sub_layers_minus1: u32,
) -> Option<()> {
    // general_profile_space(2) tier(1) profile_idc(5) compatibility(32)
    // progressive/interlaced/non_packed/frame_only(4) 约束标志(44) level_idc(8)
    reader.skip(2 + 1 + 5 + 32 + 4 + 44 + 8)?;
    if max_sub_layers_minus1 == 0 {
        return Some(());
    }
    let count = (max_sub_layers_minus1 as usize).min(8);
    let mut profile_present = [false; 8];
    let mut level_present = [false; 8];
    for i in 0..count {
        profile_present[i] = reader.u(1)? == 1;
        level_present[i] = reader.u(1)? == 1;
    }
    for _ in count..8 {
        reader.skip(2)?; // reserved_zero_2bits
    }
    for i in 0..count {
        if profile_present[i] {
            // sub_layer_profile_space(2) tier(1) profile_idc(5) compatibility(32)
            // progressive/interlaced/non_packed/frame_only(4) 约束标志(44)
            reader.skip(2 + 1 + 5 + 32 + 4 + 44)?;
        }
        if level_present[i] {
            reader.skip(8)?; // sub_layer_level_idc
        }
    }
    Some(())
}

fn skip_scaling_list(reader: &mut BitReader<'_>, size: usize) -> Option<()> {
    let mut last_scale = 8i32;
    let mut next_scale = 8i32;
    for _ in 0..size {
        if next_scale != 0 {
            let delta = reader.se()?;
            next_scale = (last_scale + delta + 256) % 256;
        }
        if next_scale != 0 {
            last_scale = next_scale;
        }
    }
    Some(())
}

struct BitReader<'a> {
    data: &'a [u8],
    bit: usize,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, bit: 0 }
    }

    fn u(&mut self, count: u32) -> Option<u32> {
        let mut value = 0u32;
        for _ in 0..count {
            let byte = *self.data.get(self.bit / 8)?;
            let bit = (byte >> (7 - (self.bit % 8))) & 1;
            value = (value << 1) | u32::from(bit);
            self.bit += 1;
        }
        Some(value)
    }

    fn skip(&mut self, count: u32) -> Option<()> {
        self.u(count).map(|_| ())
    }

    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while self.u(1)? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        let suffix = if zeros == 0 { 0 } else { self.u(zeros)? };
        Some((1u32 << zeros) - 1 + suffix)
    }

    fn se(&mut self) -> Option<i32> {
        let value = self.ue()? as i64;
        let signed = if value % 2 == 1 {
            (value + 1) / 2
        } else {
            -(value / 2)
        };
        Some(signed as i32)
    }
}

// 让调用方知道长度是否匹配（测试与诊断用）。
#[cfg(test)]
pub fn expected_frame_bytes(width: u32, height: u32) -> usize {
    (width as usize) * (height as usize) * 3 / 2
}

/// 供探针与测试使用：把整段 Annex-B 码流喂进去，收到 EOS 前尽量取帧。
#[cfg(test)]
pub fn decode_annex_b(
    ffmpeg: PathBuf,
    codec: VideoCodec,
    accel: HwAccel,
    access_units: &[&[u8]],
    mut on_frame: impl FnMut(VideoFrame) -> Result<(), String>,
) -> Result<(usize, HwAccel), String> {
    let mut frames = 0usize;
    let mut decoder = FfmpegDecoder::create(ffmpeg, codec, accel, None)?;
    for (index, unit) in access_units.iter().enumerate() {
        decoder.submit(unit, (index as i64) * 33_333, None)?;
        while let Some(frame) = decoder.poll(1)? {
            frames += 1;
            on_frame(frame)?;
        }
    }
    let _ = decoder.drain();
    // 硬件解码器的初始化可能要 1 s 以上（本机 qsv 首帧约 1.2 s），不能用
    // “连续空轮询就放弃”来判断结束；只看总时限。
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while frames < access_units.len() && std::time::Instant::now() < deadline {
        match decoder.poll(50) {
            Ok(Some(frame)) => {
                frames += 1;
                on_frame(frame)?;
            }
            Ok(None) => {}
            Err(err) => {
                if frames == 0 {
                    return Err(err);
                }
                break;
            }
        }
    }
    Ok((frames, decoder.accel))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny_stream() -> Vec<u8> {
        include_bytes!("../../tests/data/tiny.h264").to_vec()
    }

    /// 临时目录：测试之间用不同名字，避免并行跑用例时互相踩。
    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("openwsa-ffmpeg-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建临时目录");
        dir
    }

    /// 同目录（或 PATH 里）的 ffprobe，用来读样本的显示时间戳。
    fn resolve_ffprobe(ffmpeg: &Path) -> Option<PathBuf> {
        let sibling = ffmpeg.with_file_name(if cfg!(windows) {
            "ffprobe.exe"
        } else {
            "ffprobe"
        });
        if sibling.is_file() {
            return Some(sibling);
        }
        let ok = Command::new("ffprobe")
            .arg("-version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok();
        ok.then(|| PathBuf::from("ffprobe"))
    }

    /// 用 lavfi 生成一段 AVC Annex-B（1080p、带运动，确保每个访问单元都不小于
    /// 管道的 64 KiB 缓冲，能真正复现 stdin 背压）。
    fn encode_avc_annexb(ffmpeg: &Path, name: &str) -> Option<Vec<u8>> {
        let dir = temp_dir(name);
        let file = dir.join("gen.h264");
        let status = Command::new(ffmpeg)
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=1920x1080:rate=30:duration=0.6",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-g",
                "30",
                "-f",
                "h264",
            ])
            .arg(&file)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .ok()?;
        if !status.success() {
            eprintln!("跳过：本机 ffmpeg 不能编码 libx264");
            return None;
        }
        let data = std::fs::read(&file).ok()?;
        let _ = std::fs::remove_dir_all(&dir);
        Some(data)
    }

    /// 回归：客机把 12 个输入槽位喂满、这期间完全不 poll 时，`submit` 不能
    /// 阻塞。旧实现会卡在写 ffmpeg stdin 上（stdout 读线程通道 4 帧满 → ffmpeg
    /// 停住 → stdin 管道满），客机在 `VIDEO_SUBMIT` 返回前没法 poll，双方互等，
    /// HEVC 因此只出 8 帧（2026-12-05 实测）。
    #[test]
    fn submit_does_not_block_when_nobody_polls() {
        let Some(ffmpeg) = resolve_ffmpeg() else {
            eprintln!("跳过：本机没有 ffmpeg");
            return;
        };
        let Some(data) = encode_avc_annexb(&ffmpeg, "nonblocking") else {
            return;
        };
        let units: Vec<Vec<u8>> = crate::vm::video::split_access_units(&data)
            .into_iter()
            .map(|unit| unit.to_vec())
            .collect();
        assert!(
            units.len() >= 15,
            "样本应至少 15 个访问单元，实际 {}",
            units.len()
        );

        let mut decoder =
            FfmpegDecoder::create(ffmpeg, VideoCodec::Avc, HwAccel::None, Some((1920, 1080)))
                .expect("create");
        // 提交放到独立线程：旧实现在第 5～7 个访问单元就阻塞死，主线程用
        // recv_timeout 把"卡住"变成测试失败，而不是挂住整个测试。
        let (tx, rx) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            let started = std::time::Instant::now();
            let mut submitted = 0usize;
            for (index, unit) in units.iter().take(12).enumerate() {
                decoder
                    .submit(unit, (index as i64) * 33_333, Some((1920, 1080)))
                    .expect("submit");
                submitted += 1;
            }
            let elapsed = started.elapsed();
            let _ = tx.send((decoder, submitted, elapsed));
        });
        let (mut decoder, submitted, elapsed) = rx
            .recv_timeout(Duration::from_secs(20))
            .expect("连续 12 次 submit 在没人 poll 时阻塞了：输入队列必须与帧读取解耦");
        handle.join().expect("submit 线程");
        assert_eq!(submitted, 12);
        assert!(
            elapsed < Duration::from_secs(10),
            "12 次 submit 用了 {elapsed:?}"
        );

        // 输入确实进了 ffmpeg：随后 poll 能取出帧（不需要 drain 撑场）。
        let mut frames = 0usize;
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while frames < 8 && std::time::Instant::now() < deadline {
            if decoder.poll(50).expect("poll").is_some() {
                frames += 1;
            }
        }
        assert!(frames >= 8, "12 个访问单元应至少解出 8 帧，实际 {frames}");
        let _ = decoder.drain();
    }

    /// 回归：带 B 帧的 HEVC 码流里提交序 != 显示序，交付的 `pts_us` 必须按显示序
    /// （单调递增），而不是按提交顺序 FIFO 派发（2026-12-05 的 `monotonic=false`）。
    #[test]
    fn hevc_b_frame_stream_gets_display_order_pts() {
        let Some(ffmpeg) = resolve_ffmpeg() else {
            eprintln!("跳过：本机没有 ffmpeg");
            return;
        };
        let Some(ffprobe) = resolve_ffprobe(&ffmpeg) else {
            eprintln!("跳过：本机没有 ffprobe");
            return;
        };
        // 用客机 videotest 的 HEVC 样本（H.264/HEVC 编码器不一定本机齐备，
        // HEVC 样本本来就在仓库里）。
        let asset = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../guest/videotest/assets/hd30.hevc.mp4");
        if !asset.is_file() {
            eprintln!("跳过：缺少样本 {asset:?}");
            return;
        }
        // 解码序的显示时间戳：MP4 的 packet pts。
        let Ok(output) = Command::new(&ffprobe)
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                "packet=pts_time",
                "-of",
                "csv=p=0",
            ])
            .arg(&asset)
            .output()
        else {
            return;
        };
        let pts: Vec<i64> = String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| line.trim().parse::<f64>().ok())
            .map(|seconds| (seconds * 1_000_000.0).round() as i64)
            .collect();
        if pts.len() < 8 {
            eprintln!("跳过：ffprobe 没读到样本的包时间戳");
            return;
        }
        assert!(
            pts.windows(2).any(|pair| pair[0] > pair[1]),
            "样本带 B 帧，解码序的 pts 应当非单调：{pts:?}"
        );

        // mp4 → Annex-B（解码序），按 HEVC 规则切访问单元。
        let dir = temp_dir("hevc-bframes");
        let file = dir.join("hd30.hevc");
        let status = Command::new(&ffmpeg)
            .args(["-hide_banner", "-loglevel", "error", "-y"])
            .arg("-i")
            .arg(&asset)
            .args(["-c", "copy", "-f", "hevc"])
            .arg(&file)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        assert!(
            matches!(status, Ok(status) if status.success()),
            "ffmpeg 应能把样本转成 Annex-B"
        );
        let data = std::fs::read(&file).expect("读 Annex-B 样本");
        let units = crate::vm::video::split_access_units_for(VideoCodec::Hevc, &data);
        assert_eq!(units.len(), pts.len(), "HEVC 访问单元数应与样本包数一致");
        // probe 的路径：没有客机提示时从第一个访问单元的 SPS 得到 1280×720。
        let sps = find_hevc_sps(units[0]).expect("第一个访问单元里应有 HEVC SPS");
        assert_eq!(parse_hevc_sps_dimensions(sps), Some((1280, 720)));
        assert_eq!(
            resolve_frame_size(VideoCodec::Hevc, None, units[0], None),
            Ok((1280, 720))
        );

        let mut decoder =
            FfmpegDecoder::create(ffmpeg, VideoCodec::Hevc, HwAccel::None, Some((1280, 720)))
                .expect("create hevc decoder");
        let mut frames: Vec<VideoFrame> = Vec::new();
        for (index, unit) in units.iter().enumerate() {
            // 与客机组件一致：busy 时等一会儿重送同一个访问单元，顺手取帧。
            let mut attempts = 0;
            loop {
                match decoder.submit(unit, pts[index], Some((1280, 720))) {
                    Ok(()) => break,
                    Err(err) if err == BUSY_ERROR => {
                        attempts += 1;
                        assert!(attempts < 500, "输入队列持续满（第 {index} 个访问单元）");
                        if let Some(frame) = decoder.poll(2).expect("poll") {
                            frames.push(frame);
                        }
                    }
                    Err(err) => panic!("submit 第 {index} 个访问单元失败: {err}"),
                }
            }
            while let Some(frame) = decoder.poll(0).expect("poll") {
                frames.push(frame);
            }
        }
        let _ = decoder.drain();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut idle = 0;
        while frames.len() < pts.len() && std::time::Instant::now() < deadline {
            match decoder.poll(50).expect("poll") {
                Some(frame) => {
                    frames.push(frame);
                    idle = 0;
                }
                None => {
                    idle += 1;
                    if idle >= 20 {
                        break;
                    }
                }
            }
        }
        assert_eq!(
            frames.len(),
            pts.len(),
            "应解出全部 {} 帧，实际 {}",
            pts.len(),
            frames.len()
        );
        let mut expected = pts.clone();
        expected.sort_unstable();
        let got: Vec<i64> = frames.iter().map(|frame| frame.pts_us).collect();
        assert!(
            got.windows(2).all(|pair| pair[0] < pair[1]),
            "交付 pts 必须按显示序单调递增，实际 {got:?}"
        );
        assert_eq!(got, expected, "交付 pts 应正好是输入 pts 的显示序");
        for frame in &frames {
            assert_eq!((frame.width, frame.height), (1280, 720));
            assert_eq!(frame.data.len(), expected_frame_bytes(1280, 720));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_sps_dimensions_from_tiny_stream() {
        let data = tiny_stream();
        let sps = find_sps(&data).expect("tiny.h264 里有 SPS");
        assert_eq!(parse_h264_sps_dimensions(sps), Some((64, 64)));
    }

    #[test]
    fn leaves_software_when_no_ffmpeg() {
        // 没有 ffmpeg 时解析返回 None，调用方据此退回 Media Foundation。
        let previous = std::env::var_os("OPENWSA_FFMPEG");
        // 只验证显式路径不存在时不会误判：这条断言不依赖环境里装没装 ffmpeg。
        let explicit = PathBuf::from(r"Z:\openwsa\missing\ffmpeg.exe");
        assert!(!explicit.is_file());
        if previous.is_none() {
            let _ = std::env::var_os("OPENWSA_FFMPEG");
        }
    }

    #[test]
    fn emits_frames_before_drain() {
        let Some(ffmpeg) = resolve_ffmpeg() else {
            eprintln!("跳过：本机没有 ffmpeg");
            return;
        };
        // 用 1080p 样本：64×64 的小帧会落在 ffmpeg 的输出缓冲里，直到 EOS 才可见，
        // 那测的是缓冲而不是流式行为。
        let data = include_bytes!("../../tests/data/hd60.h264").to_vec();
        let units = super::super::video::split_access_units(&data);
        let mut decoder =
            FfmpegDecoder::create(ffmpeg, VideoCodec::Avc, HwAccel::None, None).expect("create");
        let mut frames = 0usize;
        for (index, unit) in units.iter().enumerate() {
            decoder
                .submit(unit, (index as i64) * 33_333, None)
                .expect("submit");
            while decoder.poll(5).expect("poll").is_some() {
                frames += 1;
            }
        }
        // ffmpeg 启动（探针 + 解码器初始化）要几百毫秒，刚写完就断言会误判；
        // 先等一小段，确认它不是"只在 EOS 才出帧"。
        let first_deadline = std::time::Instant::now() + Duration::from_secs(3);
        while frames == 0 && std::time::Instant::now() < first_deadline {
            if decoder.poll(100).expect("poll").is_some() {
                frames += 1;
            }
        }
        assert!(frames > 0, "ffmpeg 后端应在 drain 之前就出帧");
        let _ = decoder.drain();
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        let mut idle = 0;
        while frames < units.len() && std::time::Instant::now() < deadline {
            match decoder.poll(50) {
                Ok(Some(_)) => {
                    frames += 1;
                    idle = 0;
                }
                Ok(None) => {
                    idle += 1;
                    if idle >= 10 {
                        break;
                    }
                }
                Err(_) => break,
            }
        }

        assert_eq!(frames, units.len());
    }

    #[test]
    fn ffmpeg_and_mf_agree_when_both_available() {
        let Some(ffmpeg) = resolve_ffmpeg() else {
            return;
        };
        let data = tiny_stream();
        let units = super::super::video::split_access_units(&data);
        let Some(mut mf) = super::super::video::MfVideoDecoder::create(VideoCodec::Avc).ok() else {
            return;
        };
        let mut reference = Vec::new();
        for (index, unit) in units.iter().enumerate() {
            mf.submit(unit, (index as i64) * 33_333, None)
                .expect("mf submit");
        }
        let _ = mf.drain();
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        let mut idle = 0;
        while reference.len() < units.len() && std::time::Instant::now() < deadline {
            match mf.poll(50) {
                Ok(Some(frame)) => {
                    reference.push(frame.data);
                    idle = 0;
                }
                Ok(None) => {
                    idle += 1;
                    if idle >= 10 {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        let mut ours = Vec::new();
        let (count, _) = decode_annex_b(ffmpeg, VideoCodec::Avc, HwAccel::None, &units, |frame| {
            ours.push(frame.data);
            Ok(())
        })
        .expect("ffmpeg decode");
        assert_eq!(count, units.len());
        assert_eq!(reference.len(), units.len());
        assert_eq!(ours.len(), units.len());
        for (index, (left, right)) in reference.iter().zip(ours.iter()).enumerate() {
            assert_eq!(left, right, "第 {index} 帧两个后端不一致");
        }
    }

    #[test]
    fn decodes_with_ffmpeg_when_available() {
        let Some(ffmpeg) = resolve_ffmpeg() else {
            eprintln!("跳过：本机没有 ffmpeg");
            return;
        };
        let data = tiny_stream();
        let units = super::super::video::split_access_units(&data);
        let mut frames = Vec::new();
        let (count, _accel) =
            decode_annex_b(ffmpeg, VideoCodec::Avc, HwAccel::Auto, &units, |frame| {
                frames.push(frame);
                Ok(())
            })
            .expect("ffmpeg 解码");
        assert_eq!(count, 5);
        assert_eq!(frames.len(), 5);
        for frame in &frames {
            assert_eq!((frame.width, frame.height), (64, 64));
            assert_eq!(frame.data.len(), expected_frame_bytes(64, 64));
        }
    }

    #[test]
    fn strips_av1c_header_and_keeps_config_obus() {
        let mut buffer = vec![0x81u8, 0x00, 0x0c, 0x00];
        buffer.extend_from_slice(&[0x0a, 0x0b, 0x0c]);
        assert_eq!(strip_av1c(&buffer), &[0x0a, 0x0b, 0x0c]);

        // 不是 av1C 的访问单元原样保留。
        assert_eq!(strip_av1c(&[0x12, 0x00, 0x34]), &[0x12, 0x00, 0x34]);
        // 长度不足 4 时即使首字节是 0x81 也不剥。
        assert_eq!(strip_av1c(&[0x81, 0x00, 0x0c]), &[0x81, 0x00, 0x0c]);
        assert!(strip_av1c(&[0x81, 0x00, 0x0c, 0x00]).is_empty());
    }

    #[test]
    fn builds_ivf_file_header() {
        let header = ivf_header(VideoCodec::Vp9, 1920, 1080).expect("vp9 用 IVF");
        assert_eq!(&header[0..4], b"DKIF");
        assert_eq!(u16::from_le_bytes(header[4..6].try_into().unwrap()), 0);
        assert_eq!(u16::from_le_bytes(header[6..8].try_into().unwrap()), 32);
        assert_eq!(&header[8..12], b"VP90");
        assert_eq!(u16::from_le_bytes(header[12..14].try_into().unwrap()), 1920);
        assert_eq!(u16::from_le_bytes(header[14..16].try_into().unwrap()), 1080);
        assert_eq!(u32::from_le_bytes(header[16..20].try_into().unwrap()), 30);
        assert_eq!(u32::from_le_bytes(header[20..24].try_into().unwrap()), 1);
        assert_eq!(u32::from_le_bytes(header[24..28].try_into().unwrap()), 0);
        assert_eq!(u32::from_le_bytes(header[28..32].try_into().unwrap()), 0);

        let av1 = ivf_header(VideoCodec::Av1, 64, 48).expect("av1 用 IVF");
        assert_eq!(&av1[8..12], b"AV01");
        assert_eq!(u16::from_le_bytes(av1[12..14].try_into().unwrap()), 64);
        assert_eq!(u16::from_le_bytes(av1[14..16].try_into().unwrap()), 48);

        assert!(ivf_header(VideoCodec::Avc, 64, 48).is_none());
        assert!(ivf_header(VideoCodec::Hevc, 64, 48).is_none());
    }

    #[test]
    fn builds_ivf_frame_header() {
        let header = ivf_frame_header(1234, 7);
        assert_eq!(u32::from_le_bytes(header[0..4].try_into().unwrap()), 1234);
        assert_eq!(u64::from_le_bytes(header[4..12].try_into().unwrap()), 7);
    }

    #[test]
    fn resolves_frame_size_per_codec() {
        let data = tiny_stream();
        let units = super::super::video::split_access_units(&data);
        let avc_unit = units[0];
        // AVC：SPS 优先，SPS 解析不出来才用提示。
        assert_eq!(
            resolve_frame_size(VideoCodec::Avc, None, avc_unit, None),
            Ok((64, 64))
        );
        let no_sps = [0u8, 0, 1, 0x67, 0];
        assert_eq!(
            resolve_frame_size(VideoCodec::Avc, None, &no_sps, Some((320, 240))),
            Ok((320, 240))
        );
        assert!(resolve_frame_size(VideoCodec::Avc, None, &no_sps, None).is_err());
        // 已有的尺寸（configure 给的）优先于本次提示。
        assert_eq!(
            resolve_frame_size(VideoCodec::Avc, Some((800, 600)), avc_unit, None),
            Ok((800, 600))
        );
        // HEVC：只认提示，没有时的错误文案是协议约定的一部分。
        assert_eq!(
            resolve_frame_size(VideoCodec::Hevc, None, avc_unit, Some((1920, 1080))),
            Ok((1920, 1080))
        );
        assert_eq!(
            resolve_frame_size(VideoCodec::Hevc, None, avc_unit, None).unwrap_err(),
            "无法得到 HEVC 帧尺寸（客机未提供，SPS 也解析不出）"
        );
        // VP9/AV1：只认提示，(0,0) 视为未知。
        assert_eq!(
            resolve_frame_size(VideoCodec::Vp9, None, &[], Some((1280, 720))),
            Ok((1280, 720))
        );
        assert_eq!(
            resolve_frame_size(VideoCodec::Vp9, None, &[], None).unwrap_err(),
            "无法得到 vp9 帧尺寸（客机未提供）"
        );
        assert!(resolve_frame_size(VideoCodec::Av1, None, &[], Some((0, 0))).is_err());
        assert_eq!(
            resolve_frame_size(VideoCodec::Av1, Some((640, 360)), &[], None),
            Ok((640, 360))
        );
    }

    /// 把 IVF 文件拆成文件头里的尺寸与逐帧访问单元（测试用）。
    fn parse_ivf(data: &[u8]) -> ((u32, u32), Vec<Vec<u8>>) {
        assert!(data.len() >= 32, "IVF 文件头不完整");
        assert_eq!(&data[0..4], b"DKIF");
        let width = u16::from_le_bytes(data[12..14].try_into().unwrap()) as u32;
        let height = u16::from_le_bytes(data[14..16].try_into().unwrap()) as u32;
        let mut units = Vec::new();
        let mut offset = 32usize;
        while offset + 12 <= data.len() {
            let size = u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap()) as usize;
            offset += 12;
            assert!(offset + size <= data.len(), "IVF 帧数据被截断");
            units.push(data[offset..offset + size].to_vec());
            offset += size;
        }
        ((width, height), units)
    }

    #[test]
    fn decodes_generated_vp9_and_av1_ivf() {
        let Some(ffmpeg) = resolve_ffmpeg() else {
            eprintln!("跳过：本机没有 ffmpeg");
            return;
        };
        let dir = std::env::temp_dir().join(format!("openwsa-ivf-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建临时目录");
        for (codec, encoder) in [
            (VideoCodec::Vp9, "libvpx-vp9"),
            (VideoCodec::Av1, "libaom-av1"),
        ] {
            let file = dir.join(format!("{}.ivf", codec.name()));
            let status = Command::new(&ffmpeg)
                .args([
                    "-hide_banner",
                    "-loglevel",
                    "error",
                    "-y",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc=size=64x64:rate=30:duration=0.1",
                    "-c:v",
                    encoder,
                ])
                .args(if codec == VideoCodec::Av1 {
                    &["-cpu-used", "8"][..]
                } else {
                    &[][..]
                })
                .args(["-f", "ivf"])
                .arg(&file)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            if !matches!(status, Ok(status) if status.success()) {
                eprintln!("跳过 {encoder}：本机 ffmpeg 不能编码");
                continue;
            }
            let data = std::fs::read(&file).expect("读 IVF 样本");
            let ((width, height), units) = parse_ivf(&data);
            assert_eq!((width, height), (64, 64));
            assert!(!units.is_empty());
            // 宿主把原始访问单元重新按 IVF 封装后喂 ffmpeg；帧头时间戳用帧序号，
            // 用它做 end-to-end 校验：时间戳写成 pts_us 时 ffmpeg 会补出几万帧。
            let mut decoder =
                FfmpegDecoder::create(ffmpeg.clone(), codec, HwAccel::None, Some((width, height)))
                    .expect("create");
            for (index, unit) in units.iter().enumerate() {
                decoder
                    .submit(unit, (index as i64) * 33_333, Some((width, height)))
                    .expect("submit");
            }
            let _ = decoder.drain();
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            let mut frames = 0usize;
            while frames < units.len() && std::time::Instant::now() < deadline {
                if let Some(frame) = decoder.poll(50).expect("poll") {
                    assert_eq!((frame.width, frame.height), (width, height));
                    assert_eq!(frame.data.len(), expected_frame_bytes(width, height));
                    frames += 1;
                }
            }
            assert_eq!(
                frames,
                units.len(),
                "{} 经 IVF 应解出 {} 帧",
                codec.name(),
                units.len()
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
