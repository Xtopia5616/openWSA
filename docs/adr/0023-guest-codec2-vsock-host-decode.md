# ADR-0023：客机 Codec2 组件经 vsock 5002 把码流交给宿主解码

- 状态：已接受（2026-12-04）架构；宿主解码后端已由 [ADR-0024](0024-ffmpeg-video-backend.md) 定为"Media Foundation + 可选 ffmpeg"
- 日期：2026-12-04
- 来源：[M6 评估](../status/m6-virtio-media-and-camera.md)、[宿主解码桥实现与实测](../status/2026-12-04-video-decode-host-bridge.md)

## 背景

M6 的完成标准要求短视频应用使用硬件解码。此前评估已经排除两条路：

- **`virtio-media`**：crosvm 上游只实现 Unix 后端（`v4l2r`、VAAPI、libvda），Windows 没有 Media Foundation/D3D11VA 后端；GKI 6.12 也没有内置 `CONFIG_VIRTIO_MEDIA`。
- **OMX**：Android 17 已不再新增 OMX 组件，且同样没有 Windows 硬解后端。

剩下的落点是客机的 `MediaCodec`/Codec2：应用照常找解码器，由一个自建 Codec2 组件把压缩码流送到宿主，宿主解出 NV12 再回传。应用、`Surface` 与合成都不需要改。

## 决策

**客机加一个 Codec2 组件，宿主加一条 vsock 解码通道，帧以 NV12 回传。**

| 项 | 决定 |
|---|---|
| 客机入口 | 新增 Codec2 组件（H.264 先行），注册为 `c2.openwsa.avc.decoder`，与系统自带软解并列 |
| 传输 | 新增 vsock 端口 **5002**，沿用"客机发起、NDJSON 头 + 二进制载荷"的既有形状（[客机代理协议](../design/guest-agent.md) 3.2） |
| 输入 | 一个访问单元一个样本，Annex-B；时间戳用 `pts_us` 透传；`CSD`（SPS/PPS）随 `VIDEO_CONFIGURE` 或首个样本带过去 |
| 输出 | 宿主回 NV12：`width`、`height`、`stride` 与载荷；客机按 Codec2 的 `C2GraphicBlock` 行宽逐行拷贝，超出显示尺寸的行裁掉（1080p 在 MF 下是 1088 高） |
| 背压 | 客机一次最多两个输入在飞；`VIDEO_POLL` 取不到帧就返回空，不重发旧帧；宿主最多缓存 12 帧，超出丢最旧 |
| 回退 | 宿主没有可用解码器、或连接失败时组件返回 `C2_NOT_FOUND`，`MediaCodecList` 的排序让应用落到系统软解；宿主侧解码失败只影响这一路，不影响 VM |
| 解码后端 | 宿主内部可替换：`auto` 有 ffmpeg 就用 ffmpeg（可硬解），否则 Media Foundation；后端不影响协议与客机组件（[ADR-0024](0024-ffmpeg-video-backend.md)） |

宿主侧已按这个协议实现（`crates/launcher/src/vm/video.rs`）：`\\.\pipe\<guid>\vsock-5002` 服务端、MFT 枚举与解码、比 Annex-B 访问单元、`VIDEO_*` 操作，以及不依赖客机的 `openwsa video probe`。

## 后果

- **协议与客机组件和宿主后端解耦。** 换 QSV、D3D11VA 或第三方解码库时，客机侧与 `VIDEO_*` 不变；这是把后端选型留到构建之后的前提。
- **帧要过一次 vsock 拷贝。** 1080p NV12 每帧约 3.1 MiB，30 fps 约 93 MiB/s。单窗口直上屏与多窗口的共享缓冲方案都不受影响，但 4K 播放会明显吃带宽；阶段二可以按 [ADR-0022](0022-per-app-window-frame-transport.md) 的共享缓冲思路换成零拷贝。
- **宿主要先证明自己真的能硬解。** 参考机（Intel Arc B390、驱动 32.0.101.8860）上 `MFTEnumEx` 的硬件枚举为空，只有微软的软件 H.264 MFT；该 MFT 也不暴露 `MF_SA_D3D11_AWARE`，接不上 D3D11 设备管理器。**因此"MF + 硬件 MFT"在本机不成立**：要么装带 media 组件的 Intel 驱动，要么改用 QSV/oneVPL 或 D3D11VA（`ffmpeg -hwaccel qsv`/`d3d11va` 在同一台机器上可用）。在选定之前，宿主解码是软解，能满足功能验收，不满足"硬件解码"的完成标准。
- **微软的软件 H.264 MFT 只在 EOS 出帧。** 实测 30 帧连续送进去，`ProcessOutput` 一直 `MF_E_TRANSFORM_NEED_MORE_INPUT`，`COMMAND_DRAIN` 之后才把帧全部吐出。所以当前 `openwsa video probe` 与协议里的 `VIDEO_DRAIN` 都是"解完再取"；**流式播放要等真正支持增量输出的后端**（硬件 MFT 或 QSV/D3D11VA）。这一点写进 M6 的判据，避免把"能解码"误当成"能播放"。
- 客机侧还要三处配套，才轮得到构建：Codec2 组件的 Android.bp 与 `media_codecs` 声明、`media_swcodec` 域的 vsock 权限（含 seccomp 策略）、以及把组件放进 `com.android.media.swcodec` 可见的库路径。它们都还没落树，见会话 4 清单。

## 被否的备选

- **宿主实现 `virtio-media` 的 Windows 后端**：协议与内核驱动都要补，收益与工作量不成比例，且仍然绕不开"Windows 侧谁来解码"。
- **给客机直通 GPU 解码**：gfxstream 只传渲染，不传 decode 引擎；WHP 也没有可用的 GPU-PV 视频解码接口。
- **应用侧改代码走宿主播放**：只对自家应用成立，违背"应用不改"的前提。
