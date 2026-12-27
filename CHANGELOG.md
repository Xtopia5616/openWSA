# 变更记录

格式参考 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/)，版本号遵循 [语义化版本](https://semver.org/lang/zh-CN/)。0.1.0 是仓库公开时的状态；0.2.x 是带成品安装包的版本，0.2.1 修掉了 0.2.0 的安装缺陷。

## [Unreleased]

- 客机 HWC3 的模式变化上报补丁（`image/patches/device/generic/goldfish/0001-openwsa-hwc3-report-mode-changes.patch`）已进仓库并通过 `git apply --check`，等双变体镜像重建后随下一个版本发布；届时把 0.2.4「已知问题」里分辨率跟随那几条改成已完成并补实测数据（900×1000 / 1400×900、连拖十次、最大化/还原）。构建机阻塞与恢复步骤见[进度记录](docs/status/2026-12-11-display-follow-progress.md)。
- 修直接执行 ARM64 ELF：`openwsa.rc` 在 early-init 无条件挂载 `binfmt_misc`。此前 NativeBridge 解耦把 `ro.enable.native.bridge.exec` 的写入挪到 early-init，Digitalis `berberis.rc` 的挂载动作以该属性为条件、按解析顺序先评估而被永久跳过，`/proc/sys/fs/binfmt_misc/register` 不存在，`linker64` 等 ARM64 可执行文件无法直接运行；APK 的 JNI 库走 NativeBridge，不受影响。原因、实机证据与新镜像验收判据见[记录](docs/status/2026-12-11-binfmt-misc-mount.md)。

## [0.2.4] — 2026-12-10

修窗口缩放：拖动窗口改变大小后，客机画面跟着窗口一起缩放，不再停在启动尺寸上。

### 修复

- **gfxstream 后端的缩放消息走错了分支。** 这棵树的 `gfxstream_display` 构建里 `HostDisplayWrapper` 也是 `Cpu`（Vulkan 显示未启用），`WM_SIZE` 因此命中 2D 的 DIB 分支：只重画、不更新投影框，`gfxstream_backend_setup_window` 不再被调用，渲染子窗口一直停在启动尺寸。表现是放大窗口后画面周围留空、缩小窗口后画面被裁掉。补丁按“父窗口下有没有 gfxstream 建的 `subWin`”区分运行时后端（2D 后端没有这个子窗口），gfxstream 时把新的客户区交给投影更新。
- **投影框改为铺满窗口。** 保持客机宽高比、取能放下的最大矩形并允许放大，窗口变大画面跟着变大；投影框尺寸同时作为 `gfxstream_backend_setup_window` 的颜色缓冲区尺寸（两者必须一致，否则整帧会被裁成左上角一块），父窗口只把留白刷黑。0.2.3 把颜色缓冲区固定成客机分辨率，与 gfxstream 的 1:1 视口对不上，窗口一旦不等于客机分辨率画面就会被裁。
- 补丁见 [`0032-windows-gpu-display-live-resize.patch`](vmm/crosvm/0032-windows-gpu-display-live-resize.patch)，`virtual_display_manager` 的投影计算加了 6 个单元测试。
- **`--dpi auto` 把宿主缩放乘了两遍。** 窗口客户区本来就是客机屏幕的物理像素（`mode=windowed[720,1600]` 直接当客户区尺寸），`host_scaled_dpi` 又按宿主 192 dpi / 96 乘了一次，720×1600 的屏幕被算成 640 dpi：Android 只看到 180×400 dp，图标、文字全部放大一倍，主屏一行只剩两个图标。现在 auto 直接用预设的基准密度（Phone 320，对应 360×800 dp），宿主缩放不再参与。

### 实测

- gfxstream：720×1600 窗口缩到 1100×600 时投影框 `270×600` 居中（x=415），放大到 900×1900 时投影框 `855×1900`；两种情况下渲染子窗口都跟随投影框，画面不变形。
- 2D（`--gpu 2d`）：DIB 视口同步更新为同一个等比矩形，缩放行为不变，没有 gfxstream 子窗口时仍走原来的 DIB 分支。
- 密度：720×1600 的客机在 640 dpi 下主屏一行只有两个图标、文字明显偏大；同一窗口下发 `DISPLAY_DENSITY 320` 后恢复成 360×800 dp 的正常手机布局。
- 宿主侧稳定性（`--display-follow`，只走 virtio-gpu 热插拔）：连续拖 10 次（900×1000、1400×900 及 8 个其它尺寸）+ 最大化/还原 ×2 + 额外 14 次热插拔，客户区每次都精确到位，`crosvm` 与 `openwsa` 全程存活，结束后客机 `sys.boot_completed` 仍为 `1`；客机 connector 的首选模式随最后一次热插拔变成 `1480x960`，而 SurfaceFlinger 仍是 720×1600（未修镜像的预期结果，见「已知问题」）。0.2.4 之前记的「`wm size` 与热插拔叠加导致虚拟机退出」没有复现——那条通路已经从窗口跟随线程里删掉。

### 已知问题

- **客机分辨率跟随窗口的镜像侧修复还没有随本版发布。** 拖动窗口时画面仍是**整体等比缩放**（`0032` 保证不变形），Android 不会按新尺寸重新排版：窗口变宽只是把同样的界面放大，看不到更多内容。`--display-follow`（默认关）会在窗口稳定后发 `gpu resize-display` 把新尺寸交给 virtio-gpu，但当前镜像里的 HWC 不会把这个变化转给 SurfaceFlinger。原因已经查清并写成补丁（`image/patches/device/generic/goldfish/0001-openwsa-hwc3-report-mode-changes.patch`），双变体镜像还没有重建，所以本版不带这项修复，默认仍关闭 `--display-follow`。
- 退回层在客机 HWC，不在内核、不在 gfxstream composer：`gpu resize-display` 之后内核 connector 的首选模式已经变成新尺寸（`card0-Virtual-1/modes` 首项 `720x1600` → `896x1000`），HPD 也到达了用户态，但 `DrmDisplay::checkAndHandleHotplug()` 把新模式重设到 CRTC 之后返回“无变化”，`DrmClient` 因此不上报 hotplug 事件，SurfaceFlinger 收不到连接事件就不重读 configs，继续按 720×1600 提交，原子提交持续返回 `EINVAL`（`RanchuHwc: Commit:51: atomic commit failed: Invalid argument`）。重启 HWC 与 SurfaceFlinger 之后新模式立即生效，说明初始化路径能读到新模式、只有运行期热插拔路径漏报。证据与日志原文见[诊断记录](docs/status/2026-12-11-display-follow-diagnosis.md)。
- 0.2.4 之前的归因「gfxstream composer 收到新 virtio-gpu 模式后退回启动尺寸」不成立：这个镜像跑的是 `hwcomposer.ranchu`（`ro.boot.hardware.hwcomposer=ranchu`、`ro.vendor.hwcomposer.display_finder_mode=drm`），交换链按 720×1600 重建只是跟随客机仍然停在旧模式这一结果。
- 宿主侧不再叠 `wm size`：`--display-follow` 只发 `gpu resize-display`，`DISPLAY_SIZE` 通路从窗口跟随线程里删掉了。同时用 forced size 与热插拔会把客机拉回 forced size。
- 验收记录与未完成项见[验收记录](docs/status/2026-12-11-display-follow-acceptance.md)。

## [0.2.3] — 2026-12-10

修窗口比例：启动后画面立即按客机分辨率显示，不再被拉伸。

### 修复

- crosvm 的 `virtual_display_manager` 用客机分辨率去“适配”窗口，窗口比客机分辨率大时把整帧放大，投影框宽度还会被算成窗口宽度的两倍；同时 `gfxstream_backend_setup_window` 把投影框尺寸当成颜色缓冲区尺寸传入，交换链跟着窗口走。现在颜色缓冲区固定为客机分辨率，投影框只做“装不下等比缩小、装得下 1:1 居中、四周留黑边”，并对 0 或负数的客户区兜底。补丁见 [`0031-windows-gpu-display-projection-fix.patch`](vmm/crosvm/0031-windows-gpu-display-projection-fix.patch)。
- 实测：启动第一帧的投影框为 `720x1600`（窗口 720×1600），把窗口压成方形时画面保持 720:1600，不再变形。

### 已知问题

- 拖动窗口改变大小后，gfxstream 的渲染子窗口不跟随新尺寸：画面停在旧大小，放大窗口后周围留空。缩放时 `WM_SIZE` 没有到达 crosvm 的投影更新路径，原因仍在排查，本版未修复。
- 镜像仍是 2026-12-09/10 的封版构建（`android-17.0.0_r1` 源码清单，系统版本 1.1.0）；`r2` 已固定在 `image/aosp17.sh`，尚未重建。

## [0.2.1] — 2026-12-10

修复 0.2.0 的发行包装不起来的问题。

### 修复

- **安装后的 crosvm 缺依赖 DLL，进程 0xC0000135 直接退出。** 运行时包与整合包里四个文件都齐（`crosvm.exe`、`gfxstream_backend.dll`、`libslirp-0.dll`、`r8Brain.dll`），但 `install-openwsa.ps1` 只拷了 `crosvm.exe` 与 `gfxstream_backend.dll`，装完的实例一启动 crosvm 就在加载阶段退出，日志里没有内容。现在安装脚本会把 crosvm 同目录的 DLL 全部装上，装完立刻用 `crosvm.exe --help` 自检，返回 `0xC0000135` 就报错并列出实际安装的 DLL。
- 启动器内置的组件安装（`components.rs`）同样加上了装后自检，缺依赖时给出可读错误而不是装出一个起不来的实例。

已经装过 0.2.0 的机器，重新运行 0.2.1 的安装脚本或把 `libslirp-0.dll` 与 `r8Brain.dll` 直接放进安装目录即可。

## [0.2.0] — 2026-12-10

第一个提供成品安装包的版本。发布包见 GitHub Releases：启动器、VMM 运行时（crosvm 与 gfxstream 等 DLL）、Android 系统镜像与开箱即用整合包，以及 `SHA256SUMS.txt`。

### 新增

- `tools/installer/pack-release.ps1` 生成四种发行包与校验清单；VMM 运行时包与整合包现在同时带上 `libslirp-0.dll` 与 `r8Brain.dll`，此前只发 `crosvm.exe` 与 `gfxstream_backend.dll`，缺这两个文件 crosvm 会静默退出。
- 启动器「组件与下载」页默认指向本仓库的 Releases（`Xtopia5616/openWSA`），可用 `OPENWSA_RELEASE_REPO` 覆盖；此前内置的是占位符 `OpenWSA/OpenWSA`。

### 升级

- AOSP 源码清单由 `android-17.0.0_r1`（`5bc9a7ce`）升到 `android-17.0.0_r2`（`8946a827`）。
- 客机代理 `0.2.0`（versionCode 2）升到 `0.2.1`（versionCode 3），启动器会在首次启动时提示升级客机代理。
- 启动器 `windows-sys` 由 0.61 升到 0.101；其余 Rust 依赖随 `cargo update` 取当前最新（`eframe` 0.38、`rfd` 0.18 已是 crates.io 上最新）。

### 变更

- 仓库不再提交 APK、`classes.dex`、`.class`、`debug.keystore` 等构建产物；`guest/agent/build-agent.ps1` 一次生成代理 APK 与 `stage --agent` 预编译包，首次 clone 后先跑它再构建镜像。
- 平台签名密钥移到 `tools/dev/android-test-keys/`，附 [NOTICE](tools/dev/android-test-keys/NOTICE.md)：经 SHA-256 核对为 AOSP 公开的 `test-keys`。
- `tools/dev/check-links.py` 只检查本仓库文档，并支持仓库根相对链接；此前的扫描范围包含 `.m0/`、`.m1/` 里的上游源码，CI 必然失败。
- 提交要求 DCO 签署，全文见 [DCO](DCO)。

### 文档

- 文档索引 [docs/README.md](docs/README.md)、当前进度与交接 [docs/status/2026-12-10-handoff.md](docs/status/2026-12-10-handoff.md)、[CHANGELOG.md](CHANGELOG.md)、[CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md) 与 [CITATION.cff](CITATION.cff)。
- GitHub 的 issue 表单、PR 模板与 Dependabot 配置。

## [0.1.0] — 2026-12-10

首个公开状态，功能范围以 [README](README.md) 与 [路线图](docs/roadmap.md) 为准。

### 启动器

- `openwsa` 单文件双入口：无参数打开 `eframe`/`egui` 图形启动器，带子命令时是命令行工具；`openwsa-gui.exe` 为无控制台入口。
- 子命令：`setup`、`doctor`、`run`、`stop`、`balloon`、`display`、`apps`、`launch`、`kill`、`install`、`status`、`focus`、`ime`、`shortcuts`、`snapshot`、`location`、`camera`（含 `stream` / `stop`）、`video`、`keymap`、`tray`、`settings`、`gui`、`version`、`help`，完整选项见 `openwsa help`。
- `doctor` 检查 Windows 版本、WHP、VBS、Vulkan 硬件设备、可用提交内存与监控程序厂商，`--strict` 供脚本与 CI 使用。
- 图形界面七个页面、`Ctrl+1..7` 页面切换、窗口尺寸与主题记忆（`%LOCALAPPDATA%\OpenWSA\gui.toml`）、系统托盘、拖放 `.apk` 安装（[记录](docs/status/2026-12-09-gui-polish.md)）。
- 命令管道读写加超时，客机代理未接通时不再永久阻塞启动流程（[记录](docs/status/2026-12-09-camera-auto-and-mouse-bridge-fix.md)）。
- `openwsa run --camera-auto` 启动后自动把宿主摄像头接进客机，默认关闭，`--camera-auto-size` 可选档位。

### 镜像与内核

- 自建 AOSP 17（`android-17.0.0_r1`，`5bc9a7ce`）`openwsa_x86_64` 桌面产品，x86_64_only，`user` 与 `userdebug` 双变体，`test-keys`。
- 自编内核 `6.12.74-android16-6-g17d50baab172`：Hyper-V 客户机支持、无滴答、只走 HLT、气球与页回报、v4l2loopback 摄像头通路。
- Digitalis 以源码方式接入 ARM64 翻译；microG 默认编入，签名伪造限定在固定包名与证书。
- 启动验收：11 项判据在两个变体上全部通过，`sys.boot_completed` 28.4–62.6 s，Vulkan 与 GLES 3.2（ANGLE）走宿主 Intel Arc B390（[user](docs/status/2026-12-09-user-acceptance.md)、[userdebug](docs/status/2026-12-09-userdebug-acceptance.md)）。
### VMM

- crosvm（WHP 后端）为唯一底座，28 个补丁覆盖合成时钟与合成特性、Doorbell 通知端口、纯 Win32 受限令牌沙箱、气球页回报与工作集丢弃、gfxstream 窗口显示、输入法上屏桥、拖放、鼠标桥与 vsock RX 修复。
- 纯 Win32 沙箱不依赖调试版 UCRT（[记录](docs/status/2026-12-02-pure-win32-sandbox.md)）。

### 客机代理

- `OpenWSAAgent`（平台签名系统应用）：应用列表、`APK_INSTALL`、输入注入、输入法、通知、剪贴板、定位、摄像头视频流、窗口托管、代理热更新、SAF 文档提供者与 `openwsa_sharefs` FUSE 共享目录（[设计](docs/design/guest-agent.md)）。
- `openwsa_sharefs`、`c2.openwsa.*` Codec2 解码组件（H.264 / HEVC / VP9 / AV1），码流经 vsock 5002 交给宿主 ffmpeg 解码（[ADR-0023](docs/adr/0023-guest-codec2-vsock-host-decode.md)、[ADR-0024](docs/adr/0024-ffmpeg-video-backend.md)）。

### 工具

- `tools/cloud`：云构建机的建机准备、带宽与停机、镜像构建、产物回传、火种包、本机 WSL2 封版驱动。
- `tools/m2/accept.ps1` 一条命令完成解包、`assemble_cvd`、`prepare-whp`、启动与判据解析。
- `tools/compat/run-compat.py` 兼容性测试平台与自动生成的[兼容性报告](docs/compat/COMPATIBILITY.md)。
- `tools/installer`：安装、卸载、发布包打包与 `doctor --strict` 预检。

### 已知限制

- 首发只启用单窗口；多窗口（ADR-0022）已在本机落代码，尚未随镜像发版。
- 32 位应用不支持；ARM 应用依赖 Digitalis。
- 不实现 Play Integrity 通过或绕过，不对抗模拟器检测（[ADR-0006](docs/adr/0006-play-integrity.md)、[ADR-0007](docs/adr/0007-emulator-detection.md)）。
- `docs/saf-probe` 等探针与测试应用只用于开发验收，不属于发行内容。
