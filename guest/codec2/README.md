# 客机 Codec2 视频解码组件

`c2.openwsa.avc.decoder`：把 H.264 访问单元经 vsock 5002 交给宿主解码，再把宿主
解出的 NV12 帧拷进 Codec2 的 `C2GraphicBlock`。设计见
[ADR-0023](../../docs/adr/0023-guest-codec2-vsock-host-decode.md)，协议见
[客机代理协议](../../docs/design/guest-agent.md) 3.2，宿主实现是
`crates/launcher/src/vm/video.rs` 与 `video_ffmpeg.rs`。

客机这一侧不做解码。宿主既没有 ffmpeg、也没有可用的 Media Foundation 解码器时，
组件在 `onInit` 返回 `C2_NOT_FOUND`；`MediaCodec` 的候选列表由应用逐个尝试，系统
软解（`c2.android.avc.decoder`）仍是兜底。宿主有 ffmpeg 时流式播放走 ffmpeg
（可硬解，见 [ADR-0024](../../docs/adr/0024-ffmpeg-video-backend.md)）。

## 文件

| 文件 | 内容 |
|---|---|
| `OpenWsaAvcDecoder.h` / `.cpp` | `SimpleC2Component` 组件：接口参数、工作项与帧的对应、NV12→YV12 拷贝、CSD 缓存、drain/flush |
| `OpenWsaVideoChannel.h` / `.cpp` | vsock 5002 客户端：连接、NDJSON 头、裸载荷、`VIDEO_*` 请求与字段解析 |
| `Android.bp` | 模块 `libcodec2_soft_openwsa_avcdec`，用 `libcodec2_soft-defaults`，与其他软解组件同构 |

组件的输出块用 `HAL_PIXEL_FORMAT_YV12` 取（与 `C2SoftAvcDec` 一致），声明的仍是
灵活的 `HAL_PIXEL_FORMAT_YCBCR_420_888`。NV12 的 UV 交织按 `C2PlaneInfo.colInc`
拆到 U/V 两个平面；宿主行宽与块行宽不同时逐行按宽度拷，对齐多出的列不碰。

## 镜像集成

`bash image/aosp17.sh stage` 会把本目录复制到
`device/openwsa/openwsa_x86_64/codec2/`。让它真正被用起来还需要
`image/patches/` 里的五处改动（都由 `preflight --soong` 检查）：

1. `frameworks/av/media/codec2/vndk/C2Store.cpp`：平台组件的库列表加
   `libcodec2_soft_openwsa_avcdec.so`。
2. `frameworks/av/media/module/codecserviceregistrant/Android.bp`：
   `libcodec2-runtime-libs` 的 `runtime_libs` 加同名模块，库才会进
   `com.android.media.swcodec` APEX。
3. `frameworks/av/media/libstagefright/data/media_codecs_sw.xml`：声明
   `c2.openwsa.avc.decoder`，`rank="512"` 让它排在进程内软解之前。**不标
   `software-codec`**：宿主用 d3d11va/qsv 时这是真的硬件解码，标成软解会让要求
   硬件加速的应用直接跳过它。
4. `system/sepolicy/private/mediaswcodec.te`：`unconstrained_vsock_violators` 与
   `vsock_socket` 的 allow 规则。
5. `frameworks/av/services/mediacodec/seccomp_policy/mediaswcodec-x86_64.policy`：
   放行 `socket` / `connect` / `poll`。

构建末 `aosp17.sh` 还会拆开 `com.android.media.swcodec.apex`，确认
`lib64/libcodec2_soft_openwsa_avcdec.so` 与 APEX 内 `etc/media_codecs.xml` 的条目
都在——只检查输入文件的话，`runtime_libs` 写错或 XML 装到别的路径都能编过。

## 分发

宿主解码是可选运行时依赖，仓库不提交任何 ffmpeg 二进制：

- 解析顺序 `OPENWSA_FFMPEG` → `openwsa.exe` 同目录 → `PATH`；没有时退 Media
  Foundation（参考机上只有软解，且软解在 EOS 前不出帧，不能流式播放）。
- 随产品分发 ffmpeg 时按 [ADR-0024](../../docs/adr/0024-ffmpeg-video-backend.md)
  的口径：优先 LGPL 构建（`--disable-gpl`，H.264/HEVC 解码、D3D11VA/QSV 都在
  LGPL 范围），随附许可证与对应源码（或书面要约）；H.264/HEVC 的专利许可另行评估。
- `LICENSES/README.md` 记录这条运行时依赖；安装器/文档给出版本与获取方式。

## 已知限制

- 一个组件实例一条连接，进程内不共享解码器；同时播放多路会各起一个宿主 ffmpeg。
- 1080p NV12 每帧约 3.1 MiB，30 fps 约 93 MiB/s。4K 会明显吃带宽，共享缓冲的
  零拷贝方案见 [ADR-0022](../../docs/adr/0022-per-app-window-frame-transport.md)。
- 宿主 ffmpeg 后端按**提交顺序**给帧配时间戳；带 B 帧的码流时间戳单调但不是严格
  的显示顺序。验收用无 B 帧/基线流；完整重排留待后续。
- 不支持播放中改分辨率（APEX 的 XML 因此没有声明 `adaptive-playback`）。
