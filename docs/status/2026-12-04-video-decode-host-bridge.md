# 宿主解码桥实现与实测（M6 · 会话 4 之前）

2026-12-04。按 [ADR-0023](../adr/0023-guest-codec2-vsock-host-decode.md) 落了宿主侧：Media Foundation 解码、vsock 5002 服务端、`openwsa video` 命令与一组不依赖客机的验证。客机 Codec2 组件与镜像集成尚未开始，见文末"下一步"。

## 已实现

| 位置 | 内容 |
|---|---|
| `crates/launcher/src/vm/video.rs` | MFT 枚举（硬件优先，退软件）、同步/异步 MFT 两条路径、NV12 取出（`IMF2DBuffer2` 对齐行宽优先）、Annex-B 访问单元切分、`VIDEO_*` 协议、`probe_file` |
| `crates/launcher/src/vm/bridge.rs` | `HostBridge` 新增 `\\.\pipe\<guid>\vsock-5002` 服务端，连接线程交给 `video::handle_video_connection` |
| `crates/launcher/src/cli.rs`、`vm/mod.rs` | `openwsa video list`、`openwsa video probe <文件> [--codec avc\|hevc] [--out <目录>]` |
| `crates/launcher/tests/data/` | `tiny.h264`（5 帧 64×64，baseline，keyint=1）、`tiny30.h264`（30 帧 64×64）、`hd1080.h264`（10 帧 1920×1080），都由本机 ffmpeg 生成，命令写在测试注释里 |

`VIDEO_*` 的操作与语义写进了[客机代理协议](../design/guest-agent.md) 3.2：`VIDEO_CONFIGURE` / `VIDEO_SUBMIT`（行头后跟二进制载荷）/ `VIDEO_POLL` / `VIDEO_FLUSH` / `VIDEO_DRAIN` / `VIDEO_CLOSE` / `VIDEO_STATS`。

## 验证结果（本机，2026-12-04）

```
> openwsa video list
[{"name":"Microsoft H264 Video Decoder MFT","hardware":false}]

> openwsa video probe crates\launcher\tests\data\tiny.h264
{"codec":"avc","hardware":false,"mft":"Microsoft H264 Video Decoder MFT","width":64,"height":64,"frames":5,"elapsed_ms":162,"dropped":0}

> openwsa video probe crates\launcher\tests\data\hd1080.h264
{"codec":"avc","hardware":false,"mft":"Microsoft H264 Video Decoder MFT","width":1920,"height":1088,"frames":10,"elapsed_ms":182,"dropped":0}
```

- `cargo test --offline`：**90 项通过**，其中 `vm::video` 四项——访问单元切分（5 帧切成 5 段、每段一个 `first_mb_in_slice=0`）、MFT 枚举非空、真实解码 5 帧到 NV12（校验 `stride×64×3/2` 与亮度方差）、经命名管道跑完整 `VIDEO_*` 协议。
- `cargo clippy --offline --all-targets -- -D warnings` 通过。
- **正确性对照**：`video probe tiny.h264 --out …` 落盘的 5 帧 NV12 与 `ffmpeg -i tiny.h264 -pix_fmt nv12 -f rawvideo` 的输出**逐字节一致**（5 帧各 6144 字节，差异 0）。
- 1080p 的输出高度是 **1088**（NV12 对齐），客机组件要按 Codec2 的 `C2StreamPictureSizeInfo` 裁掉多出来的行。
- **吞吐**：300 帧 1080p H.264（10 s，`bench1080.h264`）用 MF 软解 1.67 s（约 180 fps），0 丢帧。对照同一段码流的 ffmpeg：软解 0.22 s、`-hwaccel qsv` 1.45 s、`-hwaccel d3d11va` 0.80 s——**1080p H.264 上硬解的初始化开销比解码本身还大**。硬解的收益要到 4K/HEVC/AV1 或宿主同时跑别的负载时才显出来，因此"是否真的硬解"的验收要拿 4K/HEVC 样本，不能只看 1080p。

## 关键发现

### 1. 参考机上没有 Media Foundation 的硬件解码 MFT

`MFTEnumEx(MFT_CATEGORY_VIDEO_DECODER, MFT_ENUM_FLAG_HARDWARE, H264→NV12)` 返回 **0 个**；软件枚举只有 `Microsoft H264 Video Decoder MFT`。旁证：

| 检查 | 结果 |
|---|---|
| `HKLM\SOFTWARE\Microsoft\Windows Media Foundation\HardwareMFT` | `EnableEncoders=1`、`EnableDecoders=1`（策略没关） |
| `C:\Windows\System32\mfx_mft_*` / DriverStore | 不存在（Intel 的 MF 解码 MFT 没装） |
| `Win32_VideoController` | `Intel(R) Arc(TM) B390 GPU`，驱动 `32.0.101.8860` |
| 微软 MFT 的 `MF_SA_D3D11_AWARE` | `MF_E_ATTRIBUTENOTFOUND`（0xC00D36B3），接不上 D3D11 设备管理器 |

结论：**装完整的 Intel 驱动（带 media 组件）才可能出现硬件 MFT**；否则 MF 这条路只有软解。

### 2. 硬件解码本身可用，但不经 MF

同一台机器上：

```
> ffmpeg -hwaccel d3d11va -i tiny.h264 -f null -
[h264] Decoder GUIDs reported as supported:
{ee27417f-…} 103 106   {bf22ad00-…} 103 106   {1b81be68-…} 103 106

> ffmpeg -hwaccel qsv -i hd1080.h264 -f null -
Stream #0:0 -> #0:0 (h264 (h264_qsv) -> wrapped_avframe (native))
```

D3D11VA 报出支持 NV12 的解码 GUID，QSV 也能解 1080p。**所以"硬解不可用"是 MF 枚举的问题，不是 GPU 的问题**；后端可以换成 QSV（oneVPL）、D3D11VA 或 ffmpeg，三者都不影响 [ADR-0023](../adr/0023-guest-codec2-vsock-host-decode.md) 的协议与客机组件。

### 3. 微软的软件 H.264 MFT 只在 EOS 出帧

30 帧连续 `ProcessInput`、每次跟着 `ProcessOutput`：帧数为 **0**，`ProcessOutput` 一直 `MF_E_TRANSFORM_NEED_MORE_INPUT`；发 `MFT_MESSAGE_COMMAND_DRAIN` 之后，下一次 `ProcessOutput` 先回 `MF_E_TRANSFORM_STREAM_CHANGE`，再一次性吐出全部帧。已排除的变量：输出类型预置/延迟协商、`MF_LOW_LATENCY`、`MFSampleExtension_CleanPoint`、样本时长、`MF_MT_ALL_SAMPLES_INDEPENDENT`、1080p 与 64×64 两种尺寸、是否在独立线程解码。

因此当前 `probe` 与协议里的 `VIDEO_DRAIN` 都是"解完再取"。**这满足功能验证，不满足流式播放**；要等真正增量输出的后端（硬件 MFT 或 QSV/D3D11VA）再接客机做播放验收。这也是会话 4 不能只做"stage + 全量构建"的原因：后端选型要先定。

## 下一步

1. **宿主后端选型**（会话 4 之前定）：装 Intel media 组件后复测硬件 MFT；或实现 QSV/D3D11VA 后端；或引入 ffmpeg 作为可选后端。判据是同一段 1080p 码流连续送 300 帧，`VIDEO_POLL` 能在 1 秒内取到 30 帧而不是等 `VIDEO_DRAIN`。
2. **客机 Codec2 组件**：`c2.openwsa.avc.decoder` 实现（`SimpleC2Component` + vsock 客户端 + NV12 拷进 `C2GraphicBlock`）、`Android.bp`、`media_codecs.xml` 声明、`com.android.media.swcodec` 的可见性与 seccomp 策略、`media_swcodec` 的 vsock sepolicy。清单见 `.work/session-4.md`。
3. **镜像集成**：`stage` 把组件与声明装进去，`preflight --soong` 增加 `m <组件模块>`，构建末断言 `/vendor/etc/media_codecs*.xml` 里有 `c2.openwsa.avc.decoder`。
4. **开机验收**：`cmd media.codec list`（或 `dumpsys media.codec`）能看到组件；`MediaCodec` 解 1080p H.264，`logcat` 出现宿主 `video.log` 的 `configure codec=avc hardware=…`；画面正确、时间戳单调。
