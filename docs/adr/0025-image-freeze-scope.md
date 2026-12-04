# ADR-0025：镜像冻结范围、双变体与冻结前必须进镜像的项

- 状态：已接受（2026-12-05）
- 日期：2026-12-05
- 来源：[剩余构建排期](../status/2026-12-04-remaining-build-plan.md)、[ADR-0018](0018-device-tree-desktop-and-hal.md)、[ADR-0023](0023-guest-codec2-vsock-host-decode.md)、[ADR-0024](0024-ffmpeg-video-backend.md)

## 背景

第十一批之后，镜像要冻结并长期使用，不再按批次迭代。冻结之后，宿主（启动器、crosvm、宿主解码桥）还会继续演进，客机里能更新的只有以应用形式存在的部分（代理、microG、WebView 提供者，以及签名密钥允许时的 APEX）。框架补丁、SELinux 策略、特权白名单、Codec2 组件的注册、Digitalis、客机 gfxstream 库与内核都随镜像一起冻结。

因此要在冻结构建之前，把“以后只能靠改镜像才能加”的东西一次放进去，并把宿主对镜像的依赖写成契约。

## 决策

| 项 | 决定 |
|---|---|
| 签名密钥 | **沿用 AOSP 默认的公开 test-keys**，不换自有发布密钥。代理仍以 `certificate: "platform"` 重签 |
| 构建变体 | **同一份源码出 `user` 与 `userdebug` 两套镜像**，内容只差变体。`user` 是日常使用的发布版，`userdebug` 用于调试与验收 |
| 视频解码 | 客机注册 `c2.openwsa.avc.decoder`、`c2.openwsa.hevc.decoder`、`c2.openwsa.vp9.decoder`、`c2.openwsa.av1.decoder` 四个组件，只声明 8 位 profile；宿主不支持某个编码时组件返回 `C2_NOT_FOUND`，应用落到系统软解 |
| 镜像身份 | 新增只读属性 `ro.openwsa.image.version`（冻结版为 `1.0.0`），代理在 `STATUS_REPORT` 里上报镜像版本、`ro.build.type` 与可用的解码组件 |
| WebView | 用 overlay 覆盖 `config_webview_packages`，在 AOSP 自带的 `com.android.webview` 之外加入可后装的提供者（带证书签名），让冻结后的镜像能换新版 WebView |
| 接口契约 | 宿主必须长期兼容的客机接口写成 [镜像接口契约](../design/image-interface.md)，冻结版之后的宿主改动不得破坏它 |
| 归档 | 不归档 target_files（本机空间不足）；只保留 dist 里的 `source-manifest.xml` 与 `applied-patches.txt`（KB 级），用于复现同一份源码 |

### 双变体的前置条件

`user` 构建里 `ro.debuggable=0`：init 不启动串口 `console` 服务，也没有 `su`。启动器目前有两处依赖 ttyS0 上的 shell：

- 开机探测往串口写 `getprop sys.boot_completed`（`crates/launcher/src/vm/console.rs` 的 `build_boot_probe_command`）；
- 动态 DPI 往串口写 `su 0 wm density`（`apply_dynamic_dpi`）。

所以在出 `user` 镜像之前，启动器必须改为以代理为准：开机完成取 `STATUS_REPORT.boot_completed`（串口探测保留为 userdebug 下的回退），DPI 改由代理执行（新宿主命令 `DISPLAY_DENSITY`，代理已有 `WRITE_SECURE_SETTINGS`）。这两处只改宿主与代理，但代理预编译包必须在冻结构建前重打，镜像里带的就是这一版代理。

### 视频解码的扩展口径

- 协议 `VIDEO_CONFIGURE.codec` 从 `avc|hevc` 扩到 `avc|hevc|vp9|av1`。
- VP9 与 AV1 的访问单元不是 Annex-B：宿主 ffmpeg 后端用 IVF 封装（32 字节文件头 + 每帧 12 字节帧头）喂 `-f ivf`。AV1 的 CSD 若是 `av1C`（首字节 `0x81`），去掉 4 字节头、把其中的配置 OBU 附到首个访问单元前；VP9 的 CSD 忽略。
- Media Foundation 后端只做 `avc|hevc`，对 `vp9|av1` 回 `{"ok":false}`，由 `auto` 选择 ffmpeg。
- 只声明 8 位 profile（HEVC Main、VP9 Profile 0、AV1 Main 8-bit）：组件输出是 YV12，10 位内容交给系统软解，不进组件。

## 后果

- **test-keys 的代价**：平台签名密钥是公开的，任何人都能签出拿到平台签名权限、甚至 `android.uid.system` 的 APK；`Build.TAGS` 为 `test-keys`，部分应用会据此判为已 root。这是有意接受的，客机只是宿主上的一台虚拟机，宿主用户本来就完全控制它。
- **test-keys 的好处**：代理（平台签名）与基于 test-keys 签名的 APEX 在冻结后仍可由项目以“系统应用更新”或“APEX 更新”的方式下发，不需要保管任何私钥。其中 APEX 更新这条路径未实测，作为冻结后的修复手段时要先在 userdebug 上验一次。
- **双变体的成本**：`user` 与 `userdebug` 共用 `out/`，第二个变体要重新规划并重编与变体相关的模块，比单变体多一次构建的大部分时间。两个变体都要各自开机验收。
- **冻结后不再做的项**：机型外观（[第四批记录](../status/2026-12-03-image-batch-4.md)）、GsfProxy（签名伪造只对系统特权应用生效，用户后装也无效）、GCE 的 `VIRTUAL_DEVICE_BOOT_FAILED`（蓝牙）、10 位视频硬解、视频硬件编码。
- **冻结前必须验掉的项**：音频播放与录音（此前只确认了设备存在）、四个解码组件各自出帧（第十一批 AVC 为 `frames=0`，`78b3bf2` 的修复尚未在客机上验证）、一批真实 ARM64 应用的兼容性（Digitalis 随镜像冻结）、两个变体各开机一次并跑通代理链路。
