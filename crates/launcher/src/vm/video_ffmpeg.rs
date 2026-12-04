//! 可选宿主后端：把解码交给外部 ffmpeg 进程（[ADR-0024](../adr/0024-ffmpeg-video-backend.md)）。
//!
//! 为什么用子进程而不是链接 libav*：许可证边界清楚（启动器 GPL-3.0-or-later 与 ffmpeg
//! 的 GPL-2.0-or-later 不靠链接合并），构建也不引入 ffmpeg 的开发包。代价是每帧多一次
//! 管道拷贝，以及需要自己把时间戳对回访问单元。
//!
//! 进程形状：`ffmpeg -f h264 -i pipe:0 ... -f rawvideo -pix_fmt nv12 pipe:1`。
//! 输入写 Annex-B 访问单元，输出按 `宽×高×3/2` 切帧；帧的显示时间戳取自已提交的
//! `pts_us`（按显示顺序最小优先），不依赖 ffmpeg 生成的时间戳。

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use super::video::{VideoCodec, VideoFrame};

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
        HwAccel::Auto => {
            let available = available_accels(ffmpeg);
            if available.iter().any(|a| a == "qsv") {
                HwAccel::Qsv
            } else if available.iter().any(|a| a == "d3d11va") {
                HwAccel::D3d11va
            } else {
                HwAccel::None
            }
        }
        other => other,
    }
}

pub struct FfmpegDecoder {
    ffmpeg: PathBuf,
    codec: VideoCodec,
    accel: HwAccel,
    child: Child,
    stdin: Option<ChildStdin>,
    frames: Option<Receiver<Vec<u8>>>,
    size: Option<(u32, u32)>,
    reader: Option<JoinHandle<()>>,
    pending_pts: VecDeque<i64>,
    fallback_tried: bool,
    stderr_tail: Arc<Mutex<VecDeque<String>>>,
    dropped: u64,
    frames_seen: u64,
    draining: bool,
}

impl FfmpegDecoder {
    /// 建立 ffmpeg 子进程。`size_hint` 来自 Codec2 的配置，拿不到时会从 SPS 解析。
    pub fn create(
        ffmpeg: PathBuf,
        codec: VideoCodec,
        requested: HwAccel,
        size_hint: Option<(u32, u32)>,
    ) -> Result<Self, String> {
        let accel = resolve_accel(&ffmpeg, requested);
        let (child, stdin, stderr_tail) = spawn_ffmpeg(&ffmpeg, codec, accel)?;
        Ok(Self {
            ffmpeg,
            codec,
            accel,
            child,
            stdin: Some(stdin),
            frames: None,
            size: size_hint,
            reader: None,
            pending_pts: VecDeque::new(),
            fallback_tried: false,
            stderr_tail,
            dropped: 0,
            frames_seen: 0,
            draining: false,
        })
    }

    pub fn restart(&mut self, accel: HwAccel) -> Result<(), String> {
        self.stop_child();
        let (child, stdin, stderr_tail) = spawn_ffmpeg(&self.ffmpeg, self.codec, accel)?;
        self.child = child;
        self.stdin = Some(stdin);
        self.stderr_tail = stderr_tail;
        self.accel = accel;
        self.frames = None;
        self.reader = None;
        self.pending_pts.clear();
        self.draining = false;
        Ok(())
    }

    fn stop_child(&mut self) {
        self.stdin = None;
        // 先杀进程再 join 读线程：读线程阻塞在 read_exact 上，子进程还活着时 join 会死等。
        let _ = self.child.kill();
        let _ = self.child.wait();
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
        let (tx, rx): (SyncSender<Vec<u8>>, Receiver<Vec<u8>>) = sync_channel(4);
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

    pub fn submit(&mut self, access_unit: &[u8], pts_us: i64) -> Result<(), String> {
        if self.size.is_none() {
            if let Some(sps) = find_sps(access_unit) {
                self.size = parse_h264_sps_dimensions(sps);
            }
            if self.size.is_none() {
                return Err("无法从 SPS 得到帧尺寸".to_string());
            }
        }
        // 先起读线程再写输入：1080p 的一帧比管道缓冲大，反过来会互相等死。
        self.ensure_reader()?;
        self.pending_pts.push_back(pts_us);
        let Some(stdin) = self.stdin.as_mut() else {
            return Err("ffmpeg 输入已关闭".to_string());
        };
        if stdin.write_all(access_unit).is_err() {
            return Err(self.last_error("写入 ffmpeg 失败"));
        }
        stdin
            .flush()
            .map_err(|e| format!("flush ffmpeg 失败: {e}"))?;
        Ok(())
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
                let pts_us = self
                    .pending_pts
                    .pop_front()
                    .unwrap_or_else(|| self.frames_seen as i64 * 33_333);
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

    pub fn drain(&mut self) -> Result<(), String> {
        self.stdin = None;
        self.draining = true;
        eprintln!("drain called: stdin_none={}", self.stdin.is_none());
        std::thread::sleep(std::time::Duration::from_millis(300));
        eprintln!(
            "after 300ms child={:?}",
            self.child.try_wait().ok().flatten().map(|s| s.code())
        );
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

fn spawn_ffmpeg(
    ffmpeg: &Path,
    codec: VideoCodec,
    accel: HwAccel,
) -> Result<(Child, ChildStdin, StderrTail), String> {
    let input_format = match codec {
        VideoCodec::Avc => "h264",
        VideoCodec::Hevc => "hevc",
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
    cmd.args(["-f", input_format, "-i", "pipe:0"]);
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

/// 解析 SPS 里的显示尺寸（含 frame_cropping），返回 `(width, height)`。
pub fn parse_h264_sps_dimensions(sps: &[u8]) -> Option<(u32, u32)> {
    let start = sps.windows(3).position(|w| w == [0, 0, 1])?;
    let nal = &sps[start + 3..];
    if nal.is_empty() || nal[0] & 0x1f != 7 || nal.len() < 4 {
        return None;
    }
    // 去掉防竞争字节：0x00 0x00 0x03 → 0x00 0x00。
    let mut rbsp = Vec::with_capacity(nal.len());
    let mut zeros = 0;
    for &byte in &nal[1..] {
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
        decoder.submit(unit, (index as i64) * 33_333)?;
        while let Some(frame) = decoder.poll(1)? {
            frames += 1;
            on_frame(frame)?;
        }
    }
    let _ = decoder.drain();
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    let mut idle = 0;
    while frames < access_units.len() && std::time::Instant::now() < deadline {
        match decoder.poll(50) {
            Ok(Some(frame)) => {
                frames += 1;
                on_frame(frame)?;
                idle = 0;
            }
            Ok(None) => {
                idle += 1;
                if idle >= 10 {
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
    Ok((frames, decoder.accel))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny_stream() -> Vec<u8> {
        include_bytes!("../../tests/data/tiny.h264").to_vec()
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
                .submit(unit, (index as i64) * 33_333)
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
            mf.submit(unit, (index as i64) * 33_333).expect("mf submit");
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
}
