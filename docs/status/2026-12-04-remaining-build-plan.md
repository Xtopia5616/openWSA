# 剩余镜像构建排期与编译期检查

本文记录 2026-12-04 之后剩余的镜像构建安排，以及为“把问题尽量挪到编译期”新增的预检项。目标函数是**成本**（实例小时 + 流量），不是工时；因此排期的原则是每次构建装尽可能多、且每一项都有独立的验收判据。

## 2026-12-05 范围修订

下一次会话的范围改为三项，均要求在一次会话内收口：

- **视频硬解收口**：第十一批镜像已构建完成。`c2.openwsa.avc.decoder` 能连上 vsock 5002 并完成 `VIDEO_CONFIGURE`，但一帧未出（`frames=0`），根因尚未坐实；修复后按首帧 CRC、首帧延迟与强制失败回退三项验收。
- **窗口拖放端到端**：`0026-windows-gpu-display-drop-and-activate.patch` 已在 crosvm 窗口注册 `DragAcceptFiles` 与 `WM_DROPFILES`，启动器的 `file_drop` 处理与客机 `FILE_RECEIVE` 都已就绪，这一项只做端到端验证与补漏，不是从零实现。2026-12-05 已在本机验收通过（普通文件、中文/空格文件名、APK 安装），见[拖放验收](2026-12-05-window-drag-and-drop.md)。
- **未计费 Wi-Fi 上报**：2026-12-05 决定从“完全去掉”改回本轮范围，按 [ADR-0018](../adr/0018-device-tree-desktop-and-hal.md) 的虚拟 Wi-Fi 通路或框架层能力上报实现；这一步需要改配置或框架，必须进一次镜像构建。

**蓝牙不在本轮实现范围内**：功能本身已在第九批判定达标（`bluetooth_on=0`、`State: OFF`、711 s 内无崩溃、tombstones 为空）。剩余项只有 GCE 把蓝牙当开机依赖后报出的 `VIRTUAL_DEVICE_BOOT_FAILED`，只影响 Cuttlefish 托管语义，不影响桌面功能；本项只记录在案，不实现。

### 镜像级改动清单（2026-12-05 核对）

- **视频**：`guest/codec2/OpenWsaAvcDecoder.cpp` 的改动（init 时把默认 320×240 尺寸提示归零）尚未提交，也不在第十一批镜像里。只要 0 帧的根因落在客机侧，本轮就必须重新构建镜像；宿主侧 `video_ffmpeg.rs` 的修复不需要镜像。
- **未计费 Wi-Fi 上报**：纯镜像级。无论走虚拟 Wi-Fi 还是框架能力上报，都要改设备配置或框架；选虚拟 Wi-Fi 时还要先确认当前镜像带 `mac80211_hwsim` 与 `wpa_supplicant`，否则内核模块与用户态组件也要一并进构建。
- **窗口拖放**：镜像本身不需要改动——`FILE_RECEIVE` 已在第十一批镜像的代理里（代理预编译包 2026-12-04 14:31，早于镜像构建）。但 `--gpu 2d` 验收用的 `.artifacts/crosvm-build/release/crosvm.exe` 构建于 2026-12-02，二进制里没有 `file_drop`，不含 `0026`；`.artifacts/crosvm-gfx/release/crosvm.exe`（2026-12-03 03:34）含。2026-12-05 已从 `.artifacts/crosvm-src/crosvm` 重建 2D 版并完成端到端验收（见[拖放验收](2026-12-05-window-drag-and-drop.md)），本项收口。
- 若 Wi-Fi 上报要改客机代理（例如 `PROXY_INFO` 的 `transport` 字段），代理预编译包必须重打后再构建，否则镜像里仍是旧代理。

### b12 收口（2026-12-05 03:00，上下云前核对）

b12 是 b11 之后唯一一轮构建，构建通过即封版。冻结前在本机完成的内容：

- **视频硬解**：b11 的 `frames=0` 已有两个根因，都在 b11 之后提交的 `78b3bf2` 里：宿主把 Codec2 组件 init 时的 320×240 默认 picture-size 当真实提示，ffmpeg 的 rawvideo 读线程按 320×240 切 1080p，第一帧就 `failed to fill whole buffer`；客机组件每帧阻塞等输出（首帧 3 s、之后 1 s），60 帧片源 10 秒只送进 3 个访问单元，宿主的 ffmpeg 输入凑不满。修复后首帧出现、输入保持流动；强制失败开关 `OPENWSA_VIDEO_FORCE_FAIL`/`OPENWSA_VIDEO_HWACCEL` 供验收回退与后端对照用。宿主侧改动不需要镜像；`guest/codec2/OpenWsaAvcDecoder.cpp` 的改动随 b12 `--force-stage` 重新进镜像。
- **未计费 Wi-Fi 上报**：按上一节的框架层能力上报落地，两处 `config_ethernet_interfaces` 补丁（Cuttlefish 静态 RRO + `ServiceConnectivityResources` 基础资源），eth0 报 `TRANSPORT_WIFI` + 默认能力集（含 `NOT_METERED`）。预检检查两处补丁都在；不需要改代理，也不动内核。
- **拖放暴露的代理问题**：拖放验收本身证明链路不需要改代理，但镜像里的代理包只靠 `stage` 复制，旧包或半新包能安静地留在镜像里。b12 预检新增两道检查：暂存代理 APK 必须匹配预编译包自带的 `SHA256SUMS`；APK 的 dex 必须含 `FILE_RECEIVE`/`APK_INSTALL`/`WINDOW_CREATE`。`OPENWSA_REQUIRE_AGENT=1` 仍作为构建前置。
- **文档**：ADR-0018 的 Wi-Fi 条目补实现与取舍，视频客机组件记录补 b11 根因与 b12 验收口径；冻结记录见[镜像冻结 b12](2026-12-05-image-freeze-b12.md)。

### 冻结范围扩大（2026-12-05，[ADR-0025](../adr/0025-image-freeze-scope.md)）

镜像冻结后长期不改，所以以后只能靠改镜像才能加的东西要在封版前一次放进去。在上面 b12 的三项之外，封版构建还要包含：

| 项 | 镜像侧 | 镜像外（宿主/代理，但须在封版前完成） |
|---|---|---|
| `user` + `userdebug` 双变体 | 同一份源码各构建一次（`--variant`），`build-image.sh` 按变体分别打包与校验 | 启动器开机判定改用代理 `STATUS_REPORT.boot_completed`（串口 `getprop` 只作 userdebug 回退）；DPI 改为宿主命令 `DISPLAY_DENSITY` 由代理执行，不再 `su 0 wm density`；代理预编译包重打 |
| HEVC / VP9 / AV1 解码组件 | `c2.openwsa.{hevc,vp9,av1}.decoder`：组件源码、`Android.bp`、frameworks/av 补丁（`C2Store.cpp`、registrant、`media_codecs_sw.xml`）、预检与构建末断言；只声明 8 位 profile | `VIDEO_CONFIGURE.codec` 扩 `vp9\|av1`；ffmpeg 后端 IVF 封装、AV1 `av1C` 处理；MF 对 `vp9\|av1` 回 `ok:false` |
| 镜像身份 | `ro.openwsa.image.version=1.0.0` | 代理 `STATUS_REPORT` 加 `image_version`、`build_type`、`decoders`；启动器记录并在 `status` 输出 |
| WebView 提供者 | overlay `config_webview_packages`，保留 `com.android.webview`，加可后装提供者（带证书签名，`user` 构建要验签） | — |
| 接口契约 | — | 新增 `docs/design/image-interface.md`：vsock 5000/5001/5002、hvc 编号、PCI 地址、内核命令行参数、客机 gfxstream 版本、代理协议字段，宿主以后不得破坏 |

封版前必须验掉：两个变体各开机一次且代理链路通（`user` 下没有串口 shell，验收全走代理与 `openwsa` 命令）；四个解码组件各自出帧与强制失败回退；音频播放与录音实测；一批真实 ARM64 应用跑 `run-compat.py`。签名沿用 AOSP test-keys；不归档 target_files（本机空间不足）。

**2026-12-05 本地收口（上云前，已完成）**：上表五项都已落进工作区并通过本地验证，实现位置与验证记录见[镜像冻结 b12](2026-12-05-image-freeze-b12.md)。关键实现选择：

- 双变体：`tools/cloud/build-image.sh --variants user,userdebug`，stage 一次、preflight 按变体各一次、产物落 `out/dist-<variant>/` 各自 `sha256sum -c SHA256SUMS`；`image/aosp17.sh` 构建末断言 `build.prop` 的 `ro.build.type` 与 `ro.openwsa.image.version`。
- 开机判定：启动器优先轮询 `guest-status.json` 的 `boot_completed`；串口 `getprop` 只在看到 userdebug 的 `console:/ $`/`#` 提示符后才作为回退（`user` 镜像没有 console 服务）。
- DPI：宿主命令 `DISPLAY_DENSITY` → 代理写 `Settings.Secure.DISPLAY_DENSITY_FORCED` 并反射 `IWindowManager.setForcedDisplayDensityForUser`（反射失败报 `:saved_until_reboot`），`su 0 wm density` 已删除。
- 解码：通用 `OpenWsaVideoDecoder` + 四个 .so + 纯 C++ `OpenWsaBitstreamNormalizer`（avcC/hvcC→Annex-B、长度前缀 NAL→起始码，真实 MediaExtractor 路径必需）；宿主 `VideoCodec` 扩 vp9/av1、IVF（帧头 timestamp 用 30/1 时间基下的帧序号）、AV1 av1C 剥离、MF 只收 avc/hevc。
- 镜像身份与 WebView：`ro.openwsa.image.version=1.0.0`；`config_webview_packages` 放**单独的静态 overlay 根** `overlay_static/` 并排除出 RRO（运行期 RRO 改不了 `startCoreServices` 用系统 context 读的列表），既有 framework-res overlay 行为不变；预检与构建末分别断言 overlay 与 `framework-res.apk` 内容。
- 接口契约：`docs/design/image-interface.md`。

## 成本结构

一次构建的固定开销与装了几个功能基本无关：

| 成本项 | 量级 | 合批能否摊薄 |
|---|---|---|
| 实例开机到停机 | 小改 20–40 分钟，框架级 1.5 小时，含预检与打包约 2 小时 | 能 |
| 产物回传 | 镜像 zip 约 1.15 GB | 能 |
| 源码同步 | 约 119 GB | 不能，只能靠保留数据盘、不重同步 |
| microG 下载 | 约 113 MB | 能 |

由此得到两条硬规则：每次失败都等于再付一份固定成本；每多合一轮就省一份。所以合批的收益和风险都乘在同一个数上，判断标准是“这次失败的概率是否低于 50%”。

## 已完成的一轮（第八批）

内容：microG `signingInfo`、摄像头 DAC 与 neverallow、代理语言修复、蓝牙剔除。03:17 构建完成、产物校验后节能停机，本地 WHP 验收见[第八批验收](2026-12-04-image-batch-8-acceptance.md)。收尾动作按计划执行：

1. 产物落盘并 `sha256sum -c` 通过后 `ecs-bandwidth.py stop`，确认 `Stopped` + `StopCharging`。
2. 验收在本地 WHP 上做，不占实例。
3. 编译级失败（`m nothing` 的重复目标、覆盖资源路径、`se_freeze_test`）当场改完续跑。
4. 行为级失败（摄像头 DAC、蓝牙）按约定停机，并入下面的会话 2。

## 会话 2：第八批两项返工 + 低风险合批（约 2 小时实例）

不引入新权限与新服务，一次开机可以各查各的：

- **摄像头 DAC（第八批返工）**：第八批把规则挂到 `/odm`，镜像里没有那个文件，`/dev/video10` 仍是 `0660`、`CAMERA_STREAM` 仍 `errno=13`。代码已改为产品自己拥有 `/vendor/etc/ueventd.rc`：`stage` 把 AOSP 的 `device/google/cuttlefish/shared/config/ueventd.rc` 与本仓库规则拼成一个文件；Cuttlefish 那个会装同一路径的模块，用 `image/patches/device/google/cuttlefish/0001-*` 从 AOSP 的包列表里去掉（产品 mk 的 `filter-out` 不生效，继承列表在 `product_config.mk` 里后合并）；预检与构建末各有一条断言。本轮构建后开机判据：`/dev/video10` 为 `crw-rw-rw- system camera`，`am broadcast -a org.openwsa.agent.CAMERA_STREAM -n org.openwsa.agent/.CameraTestReceiver --es op start --es source test` 返回 `ok`，且 `/vendor/etc/ueventd.rc` 里 Cuttlefish 的 `/dev/hvc*`、`/dev/dri` 规则仍在（`ls -l /dev/hvc2` 仍是 `0660 system logd`）。
- **蓝牙崩溃循环（第八批返工）**：应用由 `com.android.bt` APEX 的 `app/Bluetooth.apk` 提供，过滤 `PRODUCT_PACKAGES` 无效，`droid.bluetooth` 仍每 25 s `sig=6` 一次。已提交的改法是把 `def_bluetooth_on` 覆盖成 `false`（新建 userdata 时 `Settings.Global.BLUETOOTH_ON` 就是 0，适配器不再被使能，APEX 与 `BOOTCLASSPATH` 不动）。现有镜像上还查到第二条线索：`com.android.google.gce.gceservice` 的 `GceBluetoothChecker` 每约 5 s 读一次适配器名，`am_proc_start … com.android.bluetooth,bound-service,…AdapterService` 就是它触发的，崩溃后 `am_schedule_service_restart` 再拉起来——所以“默认关”是否足够，要看 GCE 的查询会不会仍然 bind 服务。本轮判据：全新 userdata 开机 5 分钟内 `logcat` 无 `droid.bluetooth`、无 `Can't start HAL`、无对应 `SIGABRT`，`/data/tombstones` 不新增；若 GCE 仍把服务拉起来，再决定停掉它的蓝牙查询还是接受该循环。
- NFC 平台栈清理：`com.android.nfcservices` APEX、`nfc_extras`、`cuttlefish_overlay_nfc` RRO，改 AOSP 模块列表。
- 未计费 Wi-Fi 上报（设计定稿则并入；它本来就要改配置/框架）。
- 客机侧调优项——只装验收数据证明在客机侧的部分；宿主侧杠杆（帧率、气球、显示配置）在现有镜像上复测，不占构建。

两项返工都有明确的“之前错在哪、这次看什么”，判据互不重叠，可以合在同一轮里；任一失败也不影响另一项的结论。

结果见[第九批验收](2026-12-04-image-batch-9-acceptance.md)：蓝牙那一项达标（`bluetooth_on=0`、`State: OFF`、711 s 内无崩溃、tombstones 为空）；摄像头 DAC 达标（`0666`、规则落在 `/vendor/etc/ueventd.rc`），但写入在 Enforcing 下被 MLS 的 `chr_file` 写约束挡住——代理带 app 类别 `s0:c39,c256,c512,c768`，节点是 `s0`，`eq l1 l2` 不成立，allow 规则在也不生效。这条已按方案 1 改完（在代理的类型声明上加 `mlstrustedsubject`，与 AOSP 的 `device_as_webcam` 同一先例，并补回被该属性减掉的 app 数据目录创建权限；预检与测试同步），随下一轮构建验证，判据是 `setenforce 1` 下写节点成功且无对应 AVC。第十批预检与一次构建把这条推翻重建了两轮：`mlstrustedsubject` 撞 `app_data_file` neverallow，`system_app_data_file` 只允许 `user=system`；最终不申请豁免，改让级别相等（`seapp_contexts` 的 `levelFrom=none`，进程与节点都在 `s0`），属性与数据目录类型回到普通 app。NFC 与未计费 Wi-Fi 上报仍未做。

## 会话 3：摄像头复验 + NFC 清理 + 多窗口最小闭环（约 2 小时实例）

2026-12-04 定下的范围（`1+多窗口`）：

- **摄像头复验**：第九批已把 DAC 与 `mlstrustedsubject` 都改了，这一轮只验证——`setenforce 1` 下 `CAMERA_STREAM … --es source test` 返回 `ok`，`dmesg` 无 `avc: denied … video10`。方案 2（`camera` 组辅助进程）不进这一轮。
- **NFC 清理**：把 `com.android.nfcservices` APEX、`NfcNci`、`cuttlefish_overlay_nfc` / `cuttlefish_overlay_nfc_gsi` 两个 RRO 从模块列表里去掉，构建后断言产物里没有这些名字。落地方式是两处 AOSP 列表 patch（`image/patches/build/make/0001-openwsa-drop-nfc-stack.patch` 去掉 `base_system.mk` 的应用/APEX 分支、`default_art_config.mk` 的 APEX boot jar 与 `nfc_apex_bootclasspath_fragment` 开关、`android_soong_config_vars.mk` 的同名开关；`image/patches/device/google/cuttlefish/0002-openwsa-drop-nfc-stack.patch` 去掉两个 RRO），预检把 APEX/RRO 名字加进 `PRODUCT_PACKAGES` 的禁止表，构建末再由 `b10-build.sh` 扫产品产物。**`framework-nfc` 仍留在 boot classpath**：第一次构建把 boot jar 一起删掉，镜像开机时 zygote 预载 `android.nfc.NfcManager` 抛 `NoClassDefFoundError`、每 5 秒重启一次，永远到不了 `sys.boot_completed`；`com.android.nfc_extras` 同样保留（框架引用它的 `NfcAdapterExtras`）。预检现在要求 `PRODUCT_BOOT_JARS` 里有 `framework-nfc`。
- **多窗口最小闭环**（[ADR-0022](../adr/0022-per-app-window-frame-transport.md)，只做一个额外窗口）：客机 `WindowHost` 用 `ADD_TRUSTED_DISPLAY` 建可信虚拟显示、`ImageReader` 取帧走数据通道、`INJECT_EVENTS` 注入输入；宿主加 `--window-mode multi` 与 `openwsa launch … --window`，每个应用一个宿主窗口，帧直接 blit；`WINDOW_CREATE` / `WINDOW_RESIZE` / `WINDOW_CLOSE`、`EVENT_POLL` 与 `FRAME_POLL` 按[客机代理协议](../design/guest-agent.md) 3.1 实现；建显命令没有回结果或启动后 30 s 内没有首帧时回退 `Display 0`。
- **不进**：多应用/多窗口扩展、DPI 联动、`user` 变体、摄像头方案 2、GCE 蓝牙上报（接受 `VIRTUAL_DEVICE_BOOT_FAILED`，只影响 Cuttlefish 托管语义）。

2026-12-04 已在本地把多窗口代码落进树（宿主 `vm/window.rs`、桥接 `EVENT_POLL`/`FRAME_POLL`、客机 `WindowHost`/`WindowSession`/`InputInjector`、清单权限与 privapp 白名单、sepolicy 说明），`cargo test`、`cargo clippy -D warnings` 与 `build-agent.ps1` 均通过，细节见[多窗口最小闭环](2026-12-04-multi-window-minimal.md)。下一轮不再写这部分，只做 stage + preflight + 全量构建和开机验收。

顺序：先把 NFC 清理也落进树，再一次 `--force-stage` 预检（几分钟即可暴露策略与权限问题），随后全量构建；失败就地续跑，不为单个行为重开一轮。

开机判据：摄像头（Enforcing）通过；`pm list packages`、`/system/apex`、`cmd overlay list` 里无 NFC；`openwsa run --window-mode multi` + `openwsa launch <包名> --window` 出现一个显示应用画面的宿主窗口，输入能到客机，关窗后虚拟显示释放，权限被拒时回退 `Display 0`。

结果见[第十批验收](2026-12-04-image-batch-10-acceptance.md)：摄像头在 Enforcing 下 `data="ok"`、代理 AVC 计数为 0、数据目录 `app_data_file:s0`；NFC 三处为空，镜像里只留 `framework-nfc` 与 `nfc_extras`；多窗口窗口建出可信显示（`display=2`）、画面可交互、缩放到 684×941、关窗释放。这一轮的实际成本比排期高：三处“只有开机才暴露”的问题（`mlstrustedsubject` 的 neverallow、`system_app_data_file` 只许 `system` uid、`framework-nfc` 被删导致 zygote 起不来）各花了一次构建，外加一次抢占式中断。

## 会话 4：视频硬解（2 小时，可能补一次）

Codec2 → vsock 5002 → 宿主解码是新组件。2026-12-04 已把宿主侧落树并做了实测（见[宿主解码桥实测](2026-12-04-video-decode-host-bridge.md)），但实测把原来的前提打掉了一半：

- **宿主的 Media Foundation 在本机只有软解**：`MFTEnumEx` 的硬件枚举为空，微软的 MFT 也不带 `MF_SA_D3D11_AWARE`；硬件解码本身可用（同一台机器上 `ffmpeg -hwaccel qsv` 与 `d3d11va` 都能解 1080p）。
- **微软的软件 H.264 MFT 在 EOS 之前不出帧**：30 帧连续送进去，`ProcessOutput` 一直 `NEED_MORE_INPUT`，`COMMAND_DRAIN` 之后才一次性吐出。

2026-12-04 已选定后端：**可选的 ffmpeg 子进程**（[ADR-0024](../adr/0024-ffmpeg-video-backend.md)），不链接 libav\*，二进制不进仓库。本机实测 300 帧 1080p：d3d11va 1.54 s、qsv 2.08 s、软解 1.34 s、MF 1.84 s，硬解路径 `hardware:true`，且 drain 之前就能持续出帧。剩余的是客机组件与镜像集成：Codec2 组件、`media_codecs` 声明、`media_swcodec` 的 vsock 权限与 seccomp、构建期断言，清单见 `.work/session-4.md`。宿主协议与 `openwsa video probe` 已可在本机验证，不需要实例。

## 合计

| 会话 | 内容 | 实例小时 |
|---|---|---|
| 第八批（已完成） | microG `signingInfo`、摄像头、语言、蓝牙 | 1.8（含三次失败） |
| 2 | 摄像头与蓝牙返工 + NFC + Wi-Fi 上报 + 客机侧调优 | 2 |
| 3 | 摄像头复验 + NFC 清理 + 多窗口最小闭环 | 2–3 |
| 4 | 视频硬解（含一次修正） | 2–4 |

## 编译期检查清单

本轮把几类“只有开机才暴露”的失败挪到了预检。它们都在 `image/aosp17.sh preflight`（产品为 `openwsa_x86_64`）里，耗时以秒计：

| 失败类别 | 以前何时发现 | 现在何时发现 |
|---|---|---|
| microG 框架补丁对不上 Android 17 | 全量编译末尾或 `m services` | `preflight --soong` 的 `git apply --check` 与 `m services` |
| 摄像头 `video_device` neverallow | 策略编译（可能是全量末尾） | `m system_ext_sepolicy.cil` |
| 覆盖资源名或类型写错 | 开机后“设置没生效”，无报错 | 预检对照 `frameworks/base` 与 `SettingsProvider` 源码里的 `<bool>/<integer>` 定义，直接失败 |
| 代理的 `signature\|privileged` 权限漏进白名单 | 开机 `system_server` 在 `systemReady` 崩溃 | 预检用代理预编译包里的 `AndroidManifest.xml` 对照框架 `protectionLevel` 与白名单，缺失或多余都失败 |
| 代理预编译包过期（源码改了没重打） | 开机后功能照旧失败 | 预编译包现在随带 `AndroidManifest.xml`；缺包或与白名单不一致都会在预检报错 |
| 蓝牙应用残留 | 开机后每 25 秒一次 `SIGABRT` | **静态检查拦不住**：应用随 `com.android.bt` APEX 交付，`PRODUCT_PACKAGES` 里没有对应模块；改为在现有镜像上定位开机使能点，见会话 2 |
| `card_label` 回潮 | 静默无效 | 命令行检查 |
| `ueventd.rc` 目的地冲突 | Soong 阶段 | 预检（模块已过滤、目的地是 vendor、暂存文件带规则） |
| `ueventd.rc` 规则没进镜像 | 开机后 `/dev/video10` 仍是 `0660`（第八批） | 构建末断言安装出来的 `vendor/etc/ueventd.rc` 带 `/dev/video10 0666` |

仍然只能在开机后发现的：microG 自检页两项、`/dev/video10` 的实际模式与写入、音频输出与录音、联机 `VALIDATED`、空闲与冷启动数字、蓝牙不再出现。这些是验收清单，不是可静态化的项；摄像头与蓝牙这两项已按会话 2 的判据排进下一轮。

## 止损规则

- 编译级失败就地修，利用热 `out/` 与 ccache，不重开一轮。
- 行为级失败先停机，并入下一次会话，不为单个行为开新轮次。
- 合批只在判据可分时做；两个改动若失败后无法区分是谁的问题，就不合。
