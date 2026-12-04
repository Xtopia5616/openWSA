# 宿主解码桥实现与实测（M6 · 会话 4 之前）

2026-12-04。按 [ADR-0023](../adr/0023-guest-codec2-vsock-host-decode.md) 与 [ADR-0024](../adr/0024-ffmpeg-video-backend.md) 落了宿主侧：vsock 5002 服务端、Media Foundation 解码、可选的 ffmpeg 子进程后端、`openwsa video` 命令与一组不依赖客机的验证。客机 Codec2 组件与镜像集成尚未开始，见文末"下一步"。

## 已实现

| 位置 | 内容 |
|---|---|
| `crates/launcher/src/vm/video.rs` | MFT 枚举（硬件优先、退软件）、同步/异步 MFT 路径、NV12 取出（`IMF2DBuffer2` 行宽优先）、Annex-B 访问单元切分、`VIDEO_*` 协议、`probe_file`、后端选择 |
| `crates/launcher/src/vm/video_ffmpeg.rs` | ffmpeg 子进程后端：解析路径与 hwaccel、SPS 尺寸解析、PTS 队列、读线程与背压、失败回退 |
| `crates/launcher/src/vm/bridge.rs` | `HostBridge` 新增 `\\.\pipe\<guid>\vsock-5002` 服务端，连接线程交给 `video::handle_video_connection` |
| `crates/launcher/src/cli.rs`、`vm/mod.rs` | `openwsa video list`、`openwsa video probe <文件> [--codec avc\|hevc] [--out <目录>] [--backend auto\|mf\|ffmpeg] [--hwaccel auto\|qsv\|d3d11va\|none]` |
| `crates/launcher/tests/data/` | `tiny.h264`（5 帧 64×64）、`hd60.h264`（60 帧 1920×1080），本机 ffmpeg 生成 |

`VIDEO_CONFIGURE` 新增可选 `backend` / `hwaccel` 字段，应答带 `backend`；`VIDEO_STATS` 回 `hardware`、`backend`、尺寸与丢帧数。协议全文见[客机代理协议](../design/guest-agent.md) 3.2。

## 验证结果（本机，2026-12-04）

```
> openwsa video list
{"codec":"avc","mf":[{"name":"Microsoft H264 Video Decoder MFT","hardware":false}],
 "ffmpeg":{"path":"ffmpeg","accels":["cuda","vaapi","dxva2","qsv","d3d11va","opencl","vulkan","d3d12va","amf"]}}
```

300 帧 1080p H.264（10 s，`bench1080.h264`，本机样本，未进仓库）：

| 后端 | hardware | 帧数 | 耗时 | 掉帧 |
|---|---|---|---|---|
| `ffmpeg --hwaccel d3d11va` | true | 300 | **1.54 s** | 0 |
| `ffmpeg --hwaccel qsv` | true | 300 | 2.08 s | 0 |
| `ffmpeg --hwaccel none` | false | 300 | 1.34 s | 0 |
| `mf` | false | 300 | 1.84 s | 0 |

- `cargo test --offline`：**95 项通过**，其中 `vm::video` / `vm::video_ffmpeg` 十项——访问单元切分、MFT 枚举、真实解码到 NV12、命名管道跑完整 `VIDEO_*`、SPS 尺寸解析、ffmpeg 解码、**drain 之前就出帧**、**ffmpeg 与 MF 两后端逐字节一致**。
- `cargo clippy --offline --all-targets -- -D warnings` 通过。
- 1080p 经 ffmpeg 输出 1920×1080（不补到 1088）；MF 输出 1088，客机组件要按 Codec2 的尺寸裁掉多余行。

## 关键发现

### 1. 参考机上没有 Media Foundation 的硬件解码 MFT

`MFTEnumEx(MFT_CATEGORY_VIDEO_DECODER, MFT_ENUM_FLAG_HARDWARE, H264→NV12)` 返回 **0 个**；软件枚举只有 `Microsoft H264 Video Decoder MFT`。旁证：`HKLM\SOFTWARE\Microsoft\Windows Media Foundation\HardwareMFT` 的 `EnableDecoders=1`；`System32`/DriverStore 里没有 `mfx_mft_*`；微软 MFT 的 `MF_SA_D3D11_AWARE` 返回 `MF_E_ATTRIBUTENOTFOUND`（0xC00D36B3）。

结论：**MF 这条路在参考机上只有软解**；硬件解码能力在，只是不经 MF 暴露。

### 2. 硬件解码经 ffmpeg 可用（ADR-0024 选它）

同一台机器上 `ffmpeg -hwaccel qsv` 与 `-hwaccel d3d11va` 都能解 1080p，且经我们的后端跑通 300 帧（`hardware:true`）。ffmpeg 的 GPL/LGPL 与子进程边界的处理写在 ADR-0024。

### 3. 微软的软件 H.264 MFT 只在 EOS 出帧

30 帧连续 `ProcessInput`、每次跟一次 `ProcessOutput`：帧数为 **0**，一直 `MF_E_TRANSFORM_NEED_MORE_INPUT`；`COMMAND_DRAIN` 之后才一次性吐出。已排除输出类型预置/延迟协商、`MF_LOW_LATENCY`、clean point、样本时长、线程与尺寸等变量。**MF 后端只适合整段解码（`video probe`），流式播放必须用 ffmpeg 后端。**

### 4. ffmpeg 子进程的两个坑

- **输入缓冲约 32 KiB**：一次只喂几 KB 又不等更多数据时，ffmpeg 会攒到 EOS 才出帧。探测/验收要用 ≥100 KiB 的码流；桥的输入按在飞字节数（256 KiB 上限）控制节奏，避免管道互锁。
- **Windows 计时片 15.6 ms**：`poll` 里睡 1–2 ms 等帧会把吞吐压到 ~16 fps。现在先自旋 2 ms 再阻塞等待；背压时按"在飞字节"而不是"在飞帧数"判断，否则 ffmpeg 会因凑不满输入缓冲而卡住。

## 下一步

1. **客机 Codec2 组件**（会话 4 主体）：`c2.openwsa.avc.decoder`（`SimpleC2Component` + vsock 客户端 + NV12 拷进 `C2GraphicBlock`）、`Android.bp`、`media_codecs.xml` 声明、`com.android.media.swcodec` 的可见性与 seccomp、`media_swcodec` 的 vsock sepolicy。清单见 `.work/session-4.md`。
2. **镜像集成**：`stage` 装组件与声明，`preflight --soong` 增加 `m <组件模块>`，构建末断言 `/vendor/etc/media_codecs*.xml` 含 `c2.openwsa.avc.decoder`。
3. **开机验收**：`dumpsys media.codec` 能看到组件；解 1080p H.264，`logcat` 出现宿主 `video.log` 的 `configure codec=avc hardware=true backend=ffmpeg(d3d11va)`；画面正确、时间戳单调；首帧延迟（含 ffmpeg 启动 ~0.3–0.5 s）记进验收。
4. **分发**：安装器/文档要说明 ffmpeg 是可选运行时依赖，给出版本、许可证与获取方式（ADR-0024）。
