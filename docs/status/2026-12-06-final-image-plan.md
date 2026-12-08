# 最终轮镜像构建规划与全量验收清单（2026-12-06）

> 状态：代码与脚本已落地（2026-12-08），构建与 13 项验收待执行；进度与剩余清单见 [最终封版轮进度](2026-12-08-final-round-status.md)。目标是在**一次构建机会话内**把所有需要改镜像的修复、未完成功能与验证项全部闭环，产出长期使用的最终冻结镜像（`user` 与 `userdebug` 双变体）。

## 背景与起点

- 前序冻结产物（`.artifacts/image-batch13/`）及编译中间目录（`.work/`）已于 2026-12-06 下午磁盘清理时移除，云端原抢占式实例 `i-6wefrbu40sgfbfoxhtga` 亦已释放。
- 本地基础产物核对现状：
  - **自编内核完整可用**：WSL `Debian` 中的 `/home/Xtopia/openwsa-kernel/out/kernel-openwsa.Gtevbi` 已通过 `image/kernel.sh verify` 校验（`Kernel release 6.12.74-android16-6-g5d97738d6b33, 132 modules`），本轮直接打包上传，无需重编内核。
  - **宿主机 VMM 需本地重编**：`crosvm.exe`（含 `0001`–`0030` 补丁）与 `gfxstream_backend.dll` 需在本地重建并与图形化启动器（`openwsa-gui.exe`）及发行打包脚本 [pack-release.ps1](../../tools/installer/pack-release.ps1) 对齐。
- 本轮策略：先在本地完成所有代码修改、脚本预检与单元测试，再起云主机在单次租用窗口内通过热 `out/` + `ccache` 迭代至全量构建、双变体验收与发行包打包全部通过。**同时将“降依赖/可热更/本地离线微创重打包”机制一并建入本轮镜像与产物交接流程，确保封版后绝大部分后续开发无需再重编整张镜像或依赖远程云构建机。**

---

## 一、镜像侧必改项（已定位故障与版本对齐）

### 1. Codec2 视频硬解闭环（正式编入镜像）

- **代码基础**：[OpenWsaVideoDecoder.cpp](../../guest/codec2/OpenWsaVideoDecoder.cpp) 已在本地修完两处关键问题（`173d6f2` 删除 `noInputLatency()`，由 `kDefaultInputDelay = 8` 拿到 **12** 个输入槽位；`8554d9c` 在 `deliverFrame()` 中按 `pts_us` 精确匹配 `mPending` 工作项并允许乱序 `finish()`）。
- **本轮动作**：
  - 将当前 `guest/codec2/` 源码随 AOSP 重编进 `com.android.media.swcodec` APEX（同时恢复 AOSP 原生 cross-DSO CFI，替代此前的 NDK 临时重打包）。
  - 宿主侧 [video.rs](../../crates/launcher/src/vm/video.rs) 根据新镜像版本自动放开 `hevc` 默认解码（不再依赖 `OPENWSA_VIDEO_HEVC=1` 手工开关）。

### 2. Camera2 看见宿主摄像头（4+1 项镜像与代理改造）

依据 [2026-12-06-camera-provider-mjpeg.md](2026-12-06-camera-provider-mjpeg.md) 的根因链，宿主 `CAMERA_PULL` 与 `--format mjpg` 已就绪，客机与镜像侧需补齐：

1. **固定 V4L2 外接摄像头 APEX 变体**：
   - 在 [prepare-whp.py](../../image/prepare-whp.py)（及设备树 bootconfig）中固定 `androidboot.vendor.apex.com.google.emulated.camera.provider.hal = com.google.emulated.camera.provider.hal.v4l2`。
   - 注：同一包名下内置模拟摄像头（id 0/1/2）与 `.v4l2` 变体二选一；切换到 `.v4l2` 后仅保留外部摄像头设备。
2. **`v4l2loopback` 共享 buffer 映射（`mmap`）**：
   - 在 [agentbridge.c](../../guest/agent/jni/agentbridge.c) 的 `V4l2Sink.nativeOpen` 中，完成 `VIDIOC_S_FMT` 后执行 `VIDIOC_REQBUFS` / `VIDIOC_QUERYBUF` / `mmap`（标记 `V4L2_BUF_FLAG_MAPPED`），避免外部摄像头 HAL 在 `configureV4l2StreamLocked` 丢首帧调用 `VIDIOC_DQBUF` 时触发 `-EINVAL`（`-38`）。
3. **生产者写帧就绪后触发 provider 重新枚举**：
   - [CameraStream.java](../../guest/agent/src/org/openwsa/agent/CameraStream.java)：打开 `/dev/video10` 并写完首帧后设置系统属性（如 `vendor.openwsa.camera.stream=1`）；在停流或切换分辨率时复位并再次触发，避免 HAL 缓存旧格式。
   - [image/device/openwsa_x86_64/](../../image/device/openwsa_x86_64/openwsa_x86_64.mk)：新增 vendor init `.rc` 规则 `on property:vendor.openwsa.camera.stream=1` → `restart vendor.camera.provider-ext`。
   - SELinux：定义对应属性类型与 `property_contexts`，授权 `openwsa_agent` 设置该属性，并通过 `m system_ext_sepolicy.cil` 与 `m se_freeze_test`。
4. **提供 `/vendor/etc/external_camera_config.xml`**：
   - 在设备树新增该配置文件并安装至 vendor，解除缺省配置下 720p 上限 7.5 fps、1080p 上限 5 fps 的限制（放开至 30 fps），并过滤非 `/dev/video10` 节点。
5. **默认格式对齐与第三方兼容兜底（已授权源码补丁）**：
   - [CommandRouter.java](../../guest/agent/src/org/openwsa/agent/CommandRouter.java) 与 [cli.rs](../../crates/launcher/src/cli.rs) 将 `camera stream` 默认格式由 `yuyv` 调整为 `mjpg`。
   - 切到 `.v4l2` 后内置模拟摄像头消失、仅保留 `device@1.1/external/110`（`LENS_FACING_EXTERNAL`）。实测时同步验证 Camera1 与常用扫码应用；**若第三方应用跳过 `EXTERNAL` 镜头，直接对 Cuttlefish / AOSP external camera HAL 源码打补丁**，将外接镜头朝向映射为 `BACK`（或可配置）。

### 3. 客机代理 `OpenWSAAgent` 整合与修复

- 编入已在源码树但未进上轮镜像的 **单窗口 `Display 0` 右键/滚轮注入**（[WindowHost.java](../../guest/agent/src/org/openwsa/agent/WindowHost.java) 的 `window_id=0` / `input_ready` 分支与 [InputInjector.java](../../guest/agent/src/org/openwsa/agent/InputInjector.java) 的 `SOURCE_MOUSE` / 滚轮修复）。
- 修复 [ClipboardSync.java](../../guest/agent/src/org/openwsa/agent/ClipboardSync.java) 中 `coerceToText(null)` 传 `null` 导致的潜在 `NullPointerException`（改为传入 `Context`）。
- 本地重建 `openwsa-agent.apk` 并运行 [make-agent-prebuilts.ps1](../../guest/agent/make-agent-prebuilts.ps1) 更新 `SHA256SUMS` 与策略文件。

### 4. 镜像身份版本号升级

- 将 [openwsa_x86_64.mk](../../image/device/openwsa_x86_64/openwsa_x86_64.mk)、[aosp17.sh](../../image/aosp17.sh)、[test_image_scripts.py](../../image/tests/test_image_scripts.py) 与云构建脚本中的 `ro.openwsa.image.version` 从 `1.0.0` 升级至 **`1.1.0`**，供宿主精确识别新版冻结镜像并自动启用 HEVC 硬解。

---

## 二、本轮会话一并攻克的文档未完成功能（镜像侧前置）

### A. 多窗口虚拟显示本地输入法（IME）、焦点同步与横向滚轮

- **客机代理**：
  - 在 [WindowSession.java](../../guest/agent/src/org/openwsa/agent/WindowSession.java) 创建可信虚拟显示后通过 `IWindowManager.setDisplayImePolicy(displayId, 0)` 启用本地 IME（代理已持有 `INTERNAL_SYSTEM_WINDOW` 权限）。
  - **点击应用窗口同步虚拟显示焦点 + `IME_POLL` 路由校验**：当某扇宿主应用窗口被点击激活时同步将客机焦点切换至该 `displayId`，[ImeService.java](../../guest/agent/src/org/openwsa/agent/ImeService.java) 与宿主 `IME_POLL` 按目标窗口/显示校验后再上屏，防止字符输入串窗到 `Display 0` 或其他应用窗口；同时核对 `user` 变体下的权限完整性。
- **宿主与 crosvm**：在 [window.rs](../../crates/launcher/src/vm/window.rs) 补充应用窗口 `WM_IME_COMPOSITION`/`WM_IME_CHAR` 与焦点同步；在 `vmm/crosvm/0030-windows-gpu-display-mouse-bridge.patch` 顺带补充 `WM_MOUSEHWHEEL` 横向滚轮转发。

### B. `--share` 共享目录真·POSIX FUSE 直访（方案 B1，[ADR-0013](../adr/0013-file-sharing-vsock.md)）

- **目标**：保留现有 SAF [OpenWsaDocuments.java](../../guest/agent/src/org/openwsa/agent/OpenWsaDocuments.java) 的同时，新增**不拷贝、实时零占本地空间**的 FUSE 直访挂载，使不走 SAF、直接扫描存储路径的应用也能看到 `--share` 授权目录。
- **选定方案（B1）**：
  - 在客机侧实现独立原生 C++ FUSE 守护进程 `openwsa_sharefs`（挂载 `/dev/fuse`，通过 vsock `5001` 复用现有 `FS_ROOTS`/`FS_LIST`/`FS_STAT`/`FS_READ`/`FS_WRITE` 协议与宿主通信）。
  - 由设备树 init `.rc` 启动并配置专用 SELinux 域规则（避免违背 Android 17 对 app 域禁止挂载的 neverallow），挂载至 `/mnt/openwsa/<alias>` 并进一步验证在 `MediaProvider` FUSE 之下暴露至 `/storage/emulated/0/OpenWSA`（或同等共享路径）的 UID/GID 权限与读写兼容性，全程在云端过 `m system_ext_sepolicy.cil` 与 `m se_freeze_test`。

### C. `libndk_translation` 解耦与本地重打包切换（方案 1.1 + C2，[ADR-0004](../adr/0004-arm-translation-digitalis.md)）

- **目标**：支持用户在 `Digitalis`、`libndk_translation`（用户自备）与关闭之间切换，且不要求在 `crosvm` 运行期额外挂载第 3 块运行时块设备。
- **选定方案（1.1 解耦 + C2 本地微创重打包/APEX）**：
  1. **解除静态属性锁死（1.1）**：修改 `enable_arm64_to_x86_64.mk` / 镜像构建补丁，不再把 `ro.dalvik.vm.native.bridge=libberberis_arm64.so` 静态写死在 `system/build.prop`；改为保留 `TARGET_NATIVE_BRIDGE_*`（`arm64-v8a` ABI 列表）与 Digitalis 文件，由 `bootconfig`（例如 `androidboot.openwsa.native_bridge=berberis|libndk|off`）配合 `init` 早期在 `zygote` 启动前动态写入，使启动器参数与 [prepare-whp.py](../../image/prepare-whp.py) 可直接切换。
  2. **本地替换与重打包交付（C2）**：`libndk_translation` 兼容库不随仓库或公共镜像分发；本轮在镜像/火种包中验证并固定好本地 WSL2 分区微创重打包（或预留 APEX 替换）脚本与 `linkerconfig`/SELinux 标签。用户自备 `libndk_translation` 包后，通过本地脚本校验哈希、将库置入对应分区/APEX 并用公开 testkey 重签 `vbmeta`（全程在本地 WSL2 1–3 分钟完成，保持 `dm-verity enforcing`），再配合 `bootconfig` 开关在 `Digitalis / libndk / 关闭` 之间切换。

---

## 三、降依赖与本地可迭代架构设计（封版后摆脱云端重编）

为避免日后每改一小项逻辑都要重编 400 GB 的 AOSP 源码或再租云主机，本轮把"系统冻结层"与"功能演进层"拆开：

### 1. 镜像内建的四条解耦机制

1. **`OpenWSAAgent` 同源 `platform` 密钥签名 + 带提示的热更新**
   - 本地 [build-agent.ps1](../../guest/agent/build-agent.ps1) 直接使用与镜像相同的 AOSP 公开 `platform` 密钥（[platform.pk8](../../tools/dev/android-test-keys/platform.pk8) / [platform.x509.pem](../../tools/dev/android-test-keys/platform.x509.pem)）签名。
   - `STATUS_REPORT` 新增 `agent_version`（`versionCode`）上报。当宿主启动器检测到内置 `OpenWSAAgent.apk` 版本高于客机当前运行版本时，**在 CLI / GUI 向用户弹出升级提示并由用户确认**，确认后通过 `APK_INSTALL` 通道在 `user` / `userdebug` 两种变体上完成覆盖安装（代理自带 `INSTALL_PACKAGES` 特权，避免无提示重启代理造成连接意外中断）。
2. **受控系统属性触发器与运行时可调参数（Thin-Guest 原则）**
   - 在设备树 init `.rc` 与 `sepolicy` 中为 `openwsa_agent` 预留受控属性触发器（摄像头 provider 重启、`openwsa_sharefs` FUSE 服务启停等），避免日后为加一条 `on property:` 重编镜像。
   - [OpenWsaVideoDecoder.cpp](../../guest/codec2/OpenWsaVideoDecoder.cpp) 的可调参数（如 `input_delay`、轮询超时等）改为可由协议/属性覆盖，不必为参数调优重编 `.so`；协议解析、切帧、映射等复杂逻辑全部留在宿主 Rust 侧。
3. **`bootconfig` 开关解耦与本地单分区重打包（C2 方案）**
   - 启动级切换开关（如 `androidboot.openwsa.native_bridge`、GPU 模式与内核参数）统一走 [prepare-whp.py](../../image/prepare-whp.py) 写入 `initrd.img` 尾部 `bootconfig`，不修改只读系统分区。
   - 需要增减或替换系统侧二进制（如用户自备的 `libndk_translation`、新 HAL 配置等）时，直接利用本地离线火种包 + WSL2 分区重打包工具链在 1–3 分钟内本地替换并重签 `vbmeta.img`。
4. **本地 NDK + APEX 重打包热修复通道**
   - 沿用 [2026-12-05-hevc-input-slots.md](2026-12-05-hevc-input-slots.md) 验证的"本机 NDK + shadow `__config_site` + 公开模块密钥重签 APEX"路径，保留 `com.android.media.swcodec` 的本地构建与重打包脚本。

### 2. 停机前从云端拉回的"本地离线火种包"

云构建收口、实例节能停机前，顺手从构建机取回以下基准资产（仅百 MB 级），后续在本地 WSL2（`Debian`）1–3 分钟即可完成子分区微创重打包与 `vbmeta` 重签，彻底脱离 64 GB / 600 GB 远程 AOSP 环境：

- **全套 AOSP 公开测试密钥**：`build/make/target/product/security/` 与 `frameworks/av/apex/` 等 APEX 签名密钥（`com.android.media.swcodec` 的容器签名 `.pk8`/`.x509.pem` 与 AVB 私钥 `.pem` 都在 `frameworks/av/apex/` 里，2026-12-05 §十已核对，不存在"构建期生成、随机器丢失"的私钥）；
- **AOSP 17 头文件与设备侧链接库快照**：`libc++.so`、`liblog.so` 及 Codec2/Native/FUSE 所需平台头文件，供本机 NDK 直接编译二进制兼容的 `.so`/守护进程；
- **子分区拆包基线与复现配方**：`source-manifest.xml`、`applied-patches.txt`、`SHA256SUMS` 与各子分区镜像（可由 `lpunpack` 从 `super.img` 解出）；
- **本地 WSL2 工具链**：`lpunpack` / `lpmake` / `mkfs.erofs` / `avbtool` / `apksigner` 封装脚本，支持只解包替换单个小分区（`vendor`/`system_ext`/`product`）并保持 `dm-verity enforcing`。

### 3. 职责边界：云端一次定型 vs 本地随时演进

| 层级 | 本轮云端一次定型 | 封版后纯本地迭代 |
|---|---|---|
| Java 框架（`services.jar`、`framework-res.apk`、microG/Wi-Fi 补丁） | 必须本轮编完（Soong/`r8` 需 64 GB 内存） | — |
| Digitalis 引擎源码编译（`frameworks/libs/binary_translation`） | 必须本轮编完（解除 `ro.dalvik.vm.native.bridge` 静态写死） | 通过 `bootconfig` 开关 + 本地 WSL2 重打包接入 `libndk_translation` |
| 基础 SELinux 策略与 `se_freeze_test`（含摄像头/FUSE/`libndk`/多窗口） | 本轮编完并过 freeze 校验 | 已有域内只改配置/脚本/APK |
| Linux 内核（`6.12.74`） | 本机 WSL2 已可全量编译 | 本地 `image/kernel.sh` + `prepare-whp.py` |
| `OpenWSAAgent` 全部交互与桌面桥接逻辑 | 同源 `platform` 密钥进系统 | 宿主通过 `APK_INSTALL` 热更新 |
| 原生 `.so` / Codec2 / `.rc` / XML 微调 | 预留触发器与火种包 | 本地 NDK + WSL2 分区重打包（1–3 分钟） |
| 宿主机全部功能（DXGI 零拷贝、GUI、游戏映射、VMM 性能） | — | 纯本地 Rust/C++，100% 脱离镜像与云端 |

---

## 四、已确认保持不变的既有镜像基线

- **内核**：`android16-6.12`（`6.12.74-android16-6-g5d97738d6b33`，Hyper-V 支持、无滴答、气球页回报、五大启动 virtio 驱动内置、关闭 IA32、`v4l2loopback.ko`）。
- **设备树与系统裁剪**：`PRODUCT_CHARACTERISTICS := desktop`、`com.android.hardware.sensors` APEX、移除手机用户态服务与 NFC 应用/APEX/RRO（保留 `framework-nfc` 与 `nfc_extras`）、蓝牙默认关闭（`def_bluetooth_on=false`）、默认不锁屏与不熄屏 overlay、中文语言包 `zh_CN/zh_TW/zh_HK`。
- **网络与系统集成**：未计费 Wi-Fi 上报（`eth0;*;;1` 补丁）、microG + `signingInfo` 伪造补丁、Digitalis `android17` 源码集成（`5d66dd11`）、WebView 静态 `overlay_static/`（`com.android.webview` + `org.openwsa.webview`）。
- **基础策略**：`openwsa_agent.te`（`coredomain`、vsock、`video_device`、`gpu_device`、`display_service`、`input_service`、`seapp_contexts` `levelFrom=none`）与 `mediaswcodec` vsock/seccomp 补丁。

---

## 五、上云前准备与构建期预检

### 5.1 本地收口（起云主机之前）

1. **代码与脚本**：
   - 完成一、二、三部分的代码修改；[aosp17.sh](../../image/aosp17.sh) 中清理重复的 `mediaswcodec` 校验行，`AGENTOPS` dex 校验列表覆盖 `window_id` 与摄像头属性字符串；预检与构建末断言覆盖新增 init `.rc`、`external_camera_config.xml`、`ro.openwsa.image.version=1.1.0`、`openwsa_sharefs` 与 `NativeBridge` 解耦配置。
   - [guest/sharefs/Android.bp](../../guest/sharefs/Android.bp) 的原生 C++ 在本地做一次编译或 `-fsyntax-only`：它现在的首次编译落在云端 preflight，头文件/API 漂移会在付费实例上才发现。
   - `videotest`/`audiotest` 按验收项 3、5 重新打包（不进镜像，但验收要用）。
   - 工作区按主题提交，至少确认上传清单：当前有大量未提交修改与未跟踪新文件（`openwsa.rc`、`external_camera_config.xml`、`guest/sharefs/`、`pack-seed-bundle.sh` 等），`git clone` 拿不到它们，云上必须按文件同步（见 5.2）。
   - 同步更新 [test_image_scripts.py](../../image/tests/test_image_scripts.py)（已覆盖新文件），云端构建脚本改为 [tools/cloud/final-build.sh](../../tools/cloud/final-build.sh)。
2. **本地工具链检查**：
   - `cargo test --offline`、`cargo clippy --offline --all-targets -- -D warnings`、`cargo fmt --check`；
   - `python image/tests/test_image_scripts.py`、`python -m unittest discover -s tools/cloud/tests`；
   - 本地重编译 `openwsa-agent.apk`（[build-agent.ps1](../../guest/agent/build-agent.ps1) + [make-agent-prebuilts.ps1](../../guest/agent/make-agent-prebuilts.ps1)，输出带 `SHA256SUMS`）、`crosvm.exe`（含 `0030` 横向滚轮）及 `gfxstream_backend.dll`；
   - 把 WSL 的 `kernel-openwsa.Gtevbi` 整理成 `image/kernel.sh` 的 dist 目录（`bzImage`、`kernel-release.txt`、`kernel.config`、`modules.builtin` 与两处 `.ko`），校验后待传。
3. **火种包材料**：`frameworks/av/apex/` 下的 `com.android.media.swcodec` 签名材料在源码树里（见第三.2 节），[pack-seed-bundle.sh](../../tools/cloud/pack-seed-bundle.sh) 会收进火种包，不需要额外找构建期私钥。

### 5.2 构建机准备（从零，控制台 + 上机脚本）

> 没有云实例时走本机 WSL2 路线：用 `tools/cloud/windows-build-host.ps1` 把 Windows 主机准备成 WSL2 构建机，再用 `tools/cloud/final-build-local.sh` 顺序跑两个变体——门禁、`--force-stage` 与产物断言与云端相同，只是每个变体之间把 dist 移出 `out/` 并删树。两条路的输入清单与默认路径见 [云构建机工具](../../tools/cloud/README.md#本机封版没有云实例)。

1. **控制台**：Ubuntu 24.04、64 GB 内存、独立 ext4 数据盘 ≥600 GB 挂 `/data`、`PayByTraffic`（不要固定带宽）、抢占式；记录实例 ID（用 `OPENWSA_ECS_INSTANCE` 传给脚本）、SSH 密钥与安全组。
2. **先传仓库**：`rsync -a --exclude target --exclude .artifacts --exclude .work ./ root@<ip>:/data/builder/openwsa/`。未提交的修改与未跟踪的新文件只有按文件传才在，`git clone` 会丢；建机脚本本身也在仓库里，必须先传再跑。
3. **再跑建机脚本**：`ssh root@<ip> 'bash /data/builder/openwsa/tools/cloud/prep-build-host.sh --apply'`——userns sysctl、文件句柄/inotify 限额、依赖包（含 `ccache`、`repo` 与 AOSP 构建依赖）、`builder` 账户、数据盘目录、root 的 SSH 授权与仓库属主一次配好；`/data` 不是独立挂载或余量不足时它在动账户/目录之前退出。
4. **传三份产物**（用 `builder@<ip>`）：`kernel-dist/`、`agent-prebuilts/`、`microg-cache/` 到 `/data/builder/` 下对应目录。
5. **同步源码**：`OPENWSA_DIGITALIS_SOURCE=1 OPENWSA_REPO_JOBS=4 bash image/aosp17.sh sync /data/builder/openwsa-aosp17`。Digitalis 的接入方式只能在同步前决定，漏了只能整树重来；119 GiB 下载，30 Mbps 下约 9–10 小时。

### 5.3 构建期纪律与收尾

- **驱动脚本**：`su - builder -c 'setsid nohup /data/builder/openwsa/tools/cloud/final-build.sh >/dev/null 2>&1 &'`。它固定 `OPENWSA_BUILD_JOBS=4`、`OPENWSA_CCACHE=1`，导出 `OPENWSA_REQUIRE_{DIGITALIS,AGENT,MICROG}=1`，以 `--force-stage --variants user,userdebug` 跑两套；开跑前断言 1.1.0 与本轮新增文件、检查数据盘余量与 userns sysctl，避免构建完才发现镜像内容不对。
- **中断续跑**：重跑同一条命令。`build-image.sh` 会清理 0 字节产物与截断 zip，并复位被补丁弄脏的 AOSP 项目；`.openwsa-staged*` 存在时跳过 stage/preflight，需重跑时加 `--force-stage`。
- **收尾**：云端用本机 `python tools/cloud/fetch-dist.py --seed-bundle ... --stop` 拉两套 dist（`out/dist-user`、`out/dist-userdebug`）与火种包并逐个校验哈希，随后确认 `Status=Stopped` 且 `StoppedMode=StopCharging`；本机路线由 `final-build-local.sh` 把 dist 停放到 `~/openwsa-dists` 并在那里 `sha256sum -c`，不需要回传与停机。最后把新实例 ID 与密钥更新回 [AGENTS.md](../../AGENTS.md)。
- **时间预算**：同步 9–10 小时 + 冷 ccache 双变体构建（首轮接近全量，两套合计按 6–10 小时估）+ 回传 1–2 小时，按 15 小时以上排窗口；不要按 b12 热树的 3.5 小时估。

---

## 六、最终冷启动全量验收清单（`user` + `userdebug` 双变体）

两套变体各自通过 `assemble_cvd` + [prepare-whp.py](../../image/prepare-whp.py) 重新导出，在参考机 WHP（`--sandbox` + `gfxstream`，必要对照用 `--gpu 2d`）上逐项跑绿：

| 序号 | 验收项 | 硬判据 |
|---|---|---|
| 1 | **镜像身份与完整性** | `ro.openwsa.image.version=1.1.0`；`ro.build.type` 分别匹配 `user`/`userdebug`；`uname -r = 6.12.74-android16-6-g5d97738d6b33`；`ro.boot.veritymode=enforcing`、`getenforce=Enforcing`；`openwsa status` 显示 `image_version`/`build_type`/`decoders` |
| 2 | **`user` 变体无串口可用性** | `boot_source=agent`；`DISPLAY_DENSITY` 下发切换生效（`CMD_RESULT ok=true`）；`APP_LAUNCH`/`DISPLAY0_FOCUS` 无 BAL 拦截 |
| 3 | **视频硬解全四项** | 默认开启状态下 `c2.openwsa.{avc,hevc,vp9,av1}.decoder` 全部通过（AVC 60/60、HEVC 30/30、VP9 30/30、AV1 30/30，`fallback=false`，`monotonic=true`，首帧 CRC 与软解一致）；`OPENWSA_VIDEO_FORCE_FAIL=1` 四项干净回退系统软解；真实播放器播带音轨 MP4 流畅无音画错位 |
| 4 | **摄像头端到端（Camera2 + Camera1）** | `openwsa camera stream`（默认 `mjpg`）后 `/dev/video10` 为 `0666`，provider 重启枚举出 `device@1.1/external/110`，`com.android.camera2` 正常实时预览与拍照（无 `DQBUF -EINVAL`）；验证分辨率切换与停流复位；实测至少一款 Camera1 / 扫码类第三方应用能正常调起镜头 |
| 5 | **音频播放与录音** | `audiotest.apk` 修正 `pm grant`（装包后授权）后在 `userdebug` 实测 `play_ok=true` 且 **`record_ok=true`（样本非零）**；`user` 变体确认 `play_ok=true` |
| 6 | **单窗口 `Display 0` 鼠标与拖放** | `Display 0` 右键调出上下文菜单（如浏览器/文本框）、中键与**竖向/横向滚轮**方向正确；资源管理器拖入普通文件、中文/空格文件名落 `Download`、拖入 `.apk` 静默安装 |
| 7 | **多窗口模式（含本地 IME 与焦点同步）** | `--window-mode multi` + `openwsa launch <包> --window` 出现宿主窗口，左/右/中/侧键、滚轮与拖放正常；点击应用窗口同步该虚拟显示焦点，**虚拟显示内输入框可直接用宿主输入法上屏且不串窗**；窗口缩放去抖与关窗释放正常；并发 2 个以上应用窗口不互串；回退 `Display 0` 正常 |
| 8 | **文件共享（SAF + FUSE 直挂）** | `--share` 下 SAF `OpenWsaDocuments` 读写正常；**`openwsa_sharefs` FUSE 直挂生效**，不走 SAF 的第三方应用可直接扫描/读写共享目录且不占额外本地拷贝空间 |
| 9 | **microG 与联网/区域** | microG 自检页 **5 项全绿**（含 `signingInfo` 签名伪造两项）；`openwsa location` 与 `openwsa location host` 生效；`dumpsys connectivity` 报 `Transports: WIFI` + `NOT_METERED` + `VALIDATED`；中文语言包与宿主时区自动应用 |
| 10 | **WebView 后装切换** | 在 **`user`** 变体上实际安装一个 `testkey` 签名的 `org.openwsa.webview` 包并切换生效，验证不被 `WebViewUpdateServiceImpl2.validityResult()` 拦截 |
| 11 | **ARM64 翻译与切换（1.1 + C2）** | `tools/compat/run-compat.py` 跑通探针及**一批真实商业 ARM64-only 应用**并更新 [COMPATIBILITY.md](../compat/COMPATIBILITY.md)；验证 **`bootconfig` 在 Digitalis / `libndk`（经本地重打包注入）/ 关闭之间三态切换** |
| 12 | **性能、沙箱与一键发行包** | `--sandbox` 受限 GPU 子进程全链路通过；空闲 CPU ≤ 1%、气球工作集 ≤ 2 GB；用 `openwsa-gui.exe` + [pack-release.ps1](../../tools/installer/pack-release.ps1) 打出 `win64-media.zip` 与 `win64-bundle.zip` 并验证解压即用闭环 |
| 13 | **去云端依赖闭环（提示热更与本地重打包）** | 在 **`user`** 变体上实测同源 `platform` 密钥签名的新版 `openwsa-agent.apk` 触发升级提示，用户确认后经 `APK_INSTALL` 覆盖升级生效；验证本地火种包 + WSL2 单分区微创重打包与 `avbtool` 重签后仍以 `veritymode=enforcing` 启动 |
