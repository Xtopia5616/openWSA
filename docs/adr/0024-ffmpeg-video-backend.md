# ADR-0024：视频解码增加可选的 ffmpeg 子进程后端

- 状态：已接受（2026-12-04）
- 日期：2026-12-04
- 来源：[ADR-0023](0023-guest-codec2-vsock-host-decode.md)、[宿主解码桥实测](../status/2026-12-04-video-decode-host-bridge.md)

## 背景

ADR-0023 把解码放到宿主，客机只负责把访问单元送过来。宿主后端一开始用 Media Foundation，但实测在参考机（Intel Arc B390、驱动 32.0.101.8860）上：

- `MFTEnumEx` 的硬件枚举为空，只有微软的软件 H.264 MFT；
- 该 MFT 不暴露 `MF_SA_D3D11_AWARE`，接不上 D3D11 设备管理器；
- 同一台机器上 D3D11VA 与 QSV 都能硬解（`ffmpeg -hwaccel d3d11va|qsv` 实测）。

也就是说硬件解码能力在，只是 MF 不暴露。自己实现 QSV/oneVPL 或 D3D11VA 后端要写一大层 FFI 与 H.264 切片级逻辑；而本机已经有 ffmpeg，且它的 d3d11va/qsv 后端可直接解出 NV12。

## 决策

**ffmpeg 作为可选后端，以子进程方式接入，不链接 libav\*。**

| 项 | 决定 |
|---|---|
| 解析顺序 | `OPENWSA_FFMPEG` 环境变量 → `openwsa.exe` 同目录的 `ffmpeg.exe` → `PATH` |
| 不提交二进制 | 仓库不收 ffmpeg 可执行文件；由用户或安装器提供，许可证与源码随提供方 |
| 进程形状 | `ffmpeg -f h264|hevc -i pipe:0 -f rawvideo -pix_fmt nv12 pipe:1`，一个解码实例一个进程 |
| 硬件加速 | `auto` 按 `ffmpeg -hwaccels` 选 qsv → d3d11va → 无；显式值可由 CLI `--hwaccel` 或 `VIDEO_CONFIGURE.hwaccel` 指定；失败自动退软件 |
| 选择策略 | `--backend auto`（默认）有 ffmpeg 就用 ffmpeg，否则退 Media Foundation；`mf` / `ffmpeg` 可强制 |
| 帧尺寸 | 从首个访问单元的 SPS 解析（`parse_h264_sps_dimensions`），不依赖 ffmpeg 探测；1080p 输出 1920×1080（不补到 1088） |
| 时间戳 | 帧按显示顺序出，时间戳取自已提交 `pts_us` 的升序队列，不用 ffmpeg 生成的均匀帧率 |
| 背压 | 在飞输入的字节数上限 256 KiB；`VIDEO_POLL` 拿不到帧返回空，不重发。少量输入（<32 KiB）会落在 ffmpeg 的输入缓冲里，直到 EOS 才出帧，这是 ffmpeg 的行为，不是我们的丢帧 |

许可证与分发按下面的口径处理，见"后果"。

## 后果

- **许可证**：启动器是 GPL-3.0-or-later，ffmpeg 的 GPL 构建是 GPL-2.0-or-later，两者兼容；子进程边界让我们不把 libav\* 链进启动器。若随产品分发 ffmpeg 二进制，需要随附对应源码（或书面要约）、许可证文本与声明，不能附加额外限制；优先选 LGPL 构建（`--disable-gpl`，H.264/HEVC 解码、D3D11VA、QSV 都在 LGPL 范围）以放宽义务。H.264/HEVC 的**专利许可**是另一回事，GPL/LGPL 都不覆盖，分发前要单独评估。仓库本身不提交二进制，`LICENSES/README.md` 记录这条运行时依赖。
- **性能**：实测 300 帧 1080p H.264（`bench1080.h264`）解码耗时——`ffmpeg(d3d11va)` 1.54 s、`ffmpeg(qsv)` 2.08 s、`ffmpeg(none)` 1.34 s、`mf` 1.84 s。每帧多一次 3.1 MiB 的管道拷贝；这个合成片源上软解反而更快，硬解的收益在 4K/HEVC/AV1 或宿主有其它负载时才会显现。
- **已知的坑**：Windows 的 Condvar 短超时按 ~15.6 ms 计时，轮询里睡 1–2 ms 会把吞吐压到 16 fps，所以 `poll` 先自旋 2 ms 再阻塞；ffmpeg 的输入缓冲约 32 KiB，喂太小的片断要等 EOS 才出帧，探测/验收要用 ≥100 KiB 的码流。
- **启动开销**：每个解码实例一次进程启动（约 0.3–0.5 s）。Codec2 组件会在 `init` 时预热，首帧延迟要计入验收。
- **失败回退**：ffmpeg 起不来、中途退出或解码报错时退到软件（同后端 `none`），再不行由组件返回 `C2_NOT_FOUND` 让应用落到系统软解。

## 被否的备选

- **链接 libav\***：构建要引入 ffmpeg 开发包与 ABI 约束，且把 GPL 合并进启动器的主许可证范围，收益只是省一次进程与管道。
- **自研 QSV/oneVPL 或 D3D11VA 后端**：可以做到零外部依赖与更低的拷贝次数，但工作量大一个数量级；等 ffmpeg 路径跑通、有性能数据后再评估。
- **只装 Intel media 组件让 MF 出现硬件 MFT**：依赖参考机的驱动安装状态，产品无法假设用户环境，不作为主路径。
