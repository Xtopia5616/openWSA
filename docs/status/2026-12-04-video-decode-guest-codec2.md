# 客机 Codec2 视频解码组件与第十一批镜像（M6 · 会话 4）

2026-12-04。按 [ADR-0023](../adr/0023-guest-codec2-vsock-host-decode.md) 把视频解码的客机侧补完：`c2.openwsa.avc.decoder` 组件、镜像注册与策略、构建期断言，以及一段不依赖第三方播放器的验收工具。宿主侧与协议见[宿主解码桥实测](2026-12-04-video-decode-host-bridge.md)。

## 实现

| 位置 | 内容 |
|---|---|
| `guest/codec2/OpenWsaAvcDecoder.{h,cpp}` | `SimpleC2Component` 组件：接口参数（尺寸、profile/level、颜色、输出延迟 0）、工作项与解码帧的对应、NV12→YV12 拷贝、CSD 缓存、flush/drain |
| `guest/codec2/OpenWsaVideoChannel.{h,cpp}` | vsock 5002 客户端：连接重试、NDJSON 行、裸载荷、`VIDEO_*` 字段解析与错误上报 |
| `guest/codec2/Android.bp` | 模块 `libcodec2_soft_openwsa_avcdec`，与 AOSP 软解组件共用 `libcodec2_soft-defaults` |
| `image/patches/frameworks/av/0001-*` | `C2Store.cpp` 库列表、`libcodec2-runtime-libs` 的 `runtime_libs`、`media_codecs_sw.xml` 声明、x86_64 seccomp |
| `image/patches/system/sepolicy/0002-*` | `mediaswcodec` 的 `unconstrained_vsock_violators` 与 `vsock_socket` allow |
| `image/aosp17.sh` | `stage` 收录组件；`preflight --soong` 检查五处注册并编译模块；构建末检查 APEX 暂存树里的库与 XML |
| `guest/videotest/` | 验收 APK：解 assets 里的 1080p H.264，报告候选解码器、帧数、尺寸、时间戳、首帧延迟与首帧 NV12 CRC |

### 组件行为

- **一帧进、一帧出**：`process()` 送一个访问单元后最多等一帧（首帧 3 s，之后 1 s），把最早的待完成工作项交出去；等不到就先把工作项挂着，由下一次输入或 drain 收尾，避免应用“送一帧等一帧”时死锁。
- **CSD**：Codec2 把 SPS/PPS 作为 `FLAG_CODEC_CONFIG` 工作项单独送来。组件把它缓存后附到第一个访问单元前面一起 `VIDEO_SUBMIT`，不单独提交——宿主 `video_ffmpeg.rs` 每收到一次 submit 就排一个 `pts_us`，单独提交 CSD 会让后续时间戳整体错一位。
- **输出块**：声明 `HAL_PIXEL_FORMAT_YCBCR_420_888`，按 `HAL_PIXEL_FORMAT_YV12` 取块（与 `C2SoftAvcDec` 一致），NV12 的 UV 交织按 `C2PlaneInfo.colInc` 拆到 U/V 平面；宿主行宽与块行宽不同时逐行按画面宽度拷，对齐多出的列不碰。
- **回退**：连接失败、`VIDEO_CONFIGURE` 失败时 `onInit` 返回 `C2_NOT_FOUND`。验收工具按候选列表逐个尝试，组件失败后落到 `c2.android.avc.decoder`。
- **XML 声明**：`rank="512"` 让它排在进程内软解之前；**不标 `software-codec`**，因为宿主用 d3d11va/qsv 时这是真的硬件解码，标成软解会让要求硬件加速的应用直接跳过它。

## 构建

第十一批（`b11`）在 `openwsa-aosp17` 上以 `-j4`、ccache 全量构建。改动是框架级（`C2Store.cpp`、APEX 依赖、系统策略、新增模块），Soong 重新规划了约 6.5k 步。

- 预检：`m nothing`、`m system_ext_sepolicy.cil`、`m se_freeze_test`、`m services`、`m libcodec2_soft_openwsa_avcdec` 全部通过；`plat_sepolicy.cil` 在正式构建中编译，`mediaswcodec` 的 vsock 规则没有触发 neverallow。
- 模块编译：第一次预检在 `OpenWsaAvcDecoder.h` 漏包含 `OpenWsaVideoChannel.h`（`OpenWsaFrame` 未声明）处失败，补包含后通过。
- 产物：`com.android.media.swcodec` 的 `canned_fs_config` 含 `/lib64/libcodec2_soft_openwsa_avcdec.so` 与 `/etc/media_codecs.xml`。

<!-- 结果与验收在下一节补齐 -->
