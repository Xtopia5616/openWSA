# 自建 Android 系统镜像

M2 的镜像分两条线构建，互不等待。客机内核用 Kleaf 单独编译，靠直连启动替换进 Google 预编译的 Cuttlefish 镜像，在 Windows crosvm/WHP 上验收。系统镜像从 AOSP `android-17.0.0_r1` 构建原版 `aosp_cf_x86_64_only_phone-aosp_current-userdebug`，取得基线后再逐项加入 OpenWSA 定制。AOSP 平台构建使用源码树中 `kernel/prebuilts` 的预编译内核，不会编译内核。见 [M2 路线图](../docs/roadmap.md#m2-自建镜像流水线)。

## 客机内核

Cuttlefish `16644040` 与 `16968706` 的内核是 `6.12.74-android16-6-g3ec022196c4e-ab15076761`，由 Android CI 构建 `15076761`（`kernel_virt_x86_64`，分支 `common-android16-6.12`）产出。[`kernel/manifest_15076761.xml`](kernel/manifest_15076761.xml) 是该构建的源码清单，`kernel/common` 固定在 `3ec022196c4e9d5c1434599cdda63f622dd6f586`。清单删去了 `superproject` 一行，让 Repo 按清单中的提交检出。

构建机为 x86_64 Linux，需要 Git、[Repo](https://source.android.com/docs/setup/download)、`python3`、`flock` 和 GNU `tar`。编译器、Bazel 和其余工具都由清单里的预编译项目提供。源码放在原生 Linux 文件系统。参考机的 Debian WSL2 有 16 个逻辑 CPU 和 23.5 GiB 可见内存，用 `--jobs=6 --make_jobs=12` 完成了两个变体。实测源码检出约 23 GiB，两个变体的 `out/` 与 Bazel 缓存共约 8 GiB。使用 WSL 时还需检查承载 VHDX 的 Windows 卷空间，并给源码同步和构建预留临时空间。

在 OpenWSA 仓库根目录运行：

```bash
bash image/kernel.sh check "$HOME/openwsa-kernel"
bash image/kernel.sh sync "$HOME/openwsa-kernel"
bash image/kernel.sh preflight "$HOME/openwsa-kernel" openwsa
bash image/kernel.sh build "$HOME/openwsa-kernel" openwsa
```

日常直接构建 `openwsa` 变体即可；`stock` 变体仅在需要与官方预编译内核做二分定位时按需构建。`sync` 以独立清单初始化浅克隆，检出后确认每个项目都在清单提交上。`preflight` 在几十秒内完成 fragment `=m`/`=y` 冲突扫描与 `virtual_device_x86_64_config` 合并校验，避免耗时十余分钟后才暴露配置冲突。`build` 检查工作区干净后，在分离 HEAD 上以临时提交应用补丁（避免 `--config=stamp` 产生 `-dirty` 版本后缀），先跑配置预检再执行 `tools/bazel run --config=stamp //common-modules/virtual-device:virtual_device_x86_64_dist`，构建完成后复位检出并拒绝带 `-dirty` 后缀的产物。产物写入 `out/kernel-<变体>.*`，包含 `bzImage`、`initramfs.img`、虚拟设备模块、`source-manifest.xml`、`kernel-release.txt` 和 `SHA256SUMS`。脚本从 Kleaf 的 `system_dlkm_staging_archive.tar.gz` 提取 GKI 模块到 `system_dlkm/`，供换核时一并使用。能从 `bzImage` 解出配置时另存为 `kernel.config`。脚本检查所有模块的 vermagic 与内核版本一致。传到其他机器后用 `bash image/kernel.sh verify <产物目录>` 复核。

两个变体用同一份源码：

- `stock` 沿用原版配置。已用 `16968706` 镜像在 WHP 验证启动、dm-verity、Vulkan 和 GLES，内核版本为 `6.12.74-android16-6-g3ec022196c4e`。见 [实测记录](../docs/status/2026-11-28-m2-cuttlefish-whp.md#自编-stock-内核)。
- `openwsa` 构建独立的 `//common:kernel_openwsa_x86_64`，通过 [`kernel/openwsa_defconfig`](kernel/openwsa_defconfig) 将 virtio 块设备、PCI、控制台、网络和气球驱动编入内核。Kleaf 校验配置片段。脚本临时应用[基础内核补丁](kernel/common-openwsa-x86_64.patch)、[虚拟设备补丁](kernel/virtual-device-openwsa-x86_64.patch)和 [Goldfish 配置检查补丁](kernel/goldfish-x86_64-no-compat.patch)。虚拟设备和 KUnit 模块使用同一内核构建。Goldfish 的配置检查允许内置 virtio 驱动和关闭 IA32。构建后恢复锁定检出，产物记录配置片段和补丁。

当前片段编入 Hyper-V 客户机支持，并关闭 32 位兼容。客机只有在 CPUID 中看到 "Microsoft Hv" 签名时才启用参考 TSC 页和合成定时器。WHP 的启动日志显示 `Booting paravirtualized kernel on bare hardware`，时钟源为 `tsc`。Hyper-V 的宿主通路与收益在 M5 验证。

OpenWSA 的目标从模块产物列表中移除内置驱动，重新生成 `system_dlkm` 和虚拟设备模块。导出工具按 `modules.builtin` 更新第一阶段的模块加载列表。气球驱动随内核启动，`zram` 等独立模块仍可用 `--ramdisk-module` 加入第一阶段。

## 内核范围与启动参数

内置范围按 [ADR-0010](../docs/adr/0010-kernel-builtin-scope.md) 执行：只内置启动必需的 virtio-blk、virtio-pci、virtio-console、virtio-net 与 virtio-balloon；virtio-gpu、virtio-input、virtio-snd、virtio-media 继续作为模块，不裁剪任何内核子系统。`openwsa_defconfig` 已显式锁定 `CONFIG_HYPERV=y`、`CONFIG_HYPERV_TIMER=y`、`CONFIG_NO_HZ_IDLE=y`、`CONFIG_PAGE_REPORTING=y` 并关闭 `CONFIG_IA32_EMULATION` 供 Kleaf 强校验；`image/kernel.sh` 在分离 HEAD 上以临时提交应用补丁以消除 `--config=stamp` 产生的 `-dirty` 版本后缀。内核源码固定 Android CI 构建 `15076761` 的清单，不随里程碑升级（[ADR-0012](../docs/adr/0012-kernel-pin-android16-6-12.md)）。

客机不做调频，空闲只走 HLT（[ADR-0011](../docs/adr/0011-guest-cpufreq-idle.md)）。命令行加三项：

```text
intel_pstate=disable cpuidle.off=1 cpufreq.default_governor=performance
```

直连启动时由 `prepare-whp.py` 写进 `cmdline.txt`，镜像启动时由 `device/openwsa_x86_64/BoardConfig.mk` 写进 `BOARD_KERNEL_CMDLINE`，两处保持一致。`dummy-cpufreq.ko` 是测试驱动（频率表只有 1 和 2）。它一旦被加载就会注册出活动策略，Android 按 1–2 两个假频率算出的 capacity 会失真，比完全没有策略更糟，所以它不进入任何分区：`BoardConfig.mk` 同时从第一阶段列表和 `BOARD_VENDOR_KERNEL_MODULES` 中过滤它，`aosp17.sh preflight` 与 `verify-modules.py` 强校验它既不在 ramdisk 也不在 `vendor_dlkm`。

开机后核对：`/sys/devices/system/cpu/cpufreq/` 为空、`/sys/devices/system/cpu/cpuidle/current_driver` 无输出、`dmesg` 里 `intel_pstate` 显示已禁用且没有 cpufreq 驱动注册。

宿主摄像头桥接用镜像里已有的两样东西：`vendor_dlkm` 的 `v4l2loopback.ko` 和 V4L2 外接摄像头 HAL（`com.google.emulated.camera.provider.hal.v4l2` APEX）。命令行另加 `v4l2loopback.exclusive_caps=1 v4l2loopback.video_nr=10`，由 `dlkm_loader` 读取并传给模块（`exclusive_caps=1` 让节点在有生产者打开后才呈现为采集设备；`video_nr=10` 避开惯例上被忽略的 `/dev/video0`）。`prepare-whp.py`、`BoardConfig.mk` 与 `aosp17.sh preflight` 三处保持一致，且都不再传 `v4l2loopback.card_label`——内核里的模块是 0.12.7，没有这个参数，传了会被静默忽略（第五批验收实测），节点名用模块默认值。设备树还声明 `android.hardware.camera.external`，并通过 `default-permissions` 给客机代理预授 `CAMERA` 与定位权限。客机代理已实现对该节点的 `VIDIOC_S_FMT` 与持续写帧（`test` 色条源可在客机内独立验证）；app 域写 `video_device` 被 AOSP 的 neverallow 挡住，且代理不在 `camera` 组（Android 9 起 `CAMERA` 不再加该组，实测 `errno=13`），需按 [摄像头视频流的 SELinux 方案](../docs/status/2026-12-03-camera-stream-selinux.md) 同时做 neverallow 豁免、`ueventd.rc` 节点模式与 MLS 豁免（代理带 app 类别，`chr_file` 写约束要求 `mlstrustedsubject`；第九批验收实测 allow 在也会 `errno=13`）三处改动。宿主侧的采集与 `CAMERA_PULL` 已在 `9a6dc97` / `0ac03da` 落地（`openwsa camera stream`，默认 `mjpg`）；Camera2 要看到外接镜头还依赖设备树切的 `.v4l2` provider 变体、`vendor/etc/external_camera_config.xml` 与代理侧的 mmap/buffer 映射，见 [摄像头 provider 记录](../docs/status/2026-12-06-camera-provider-mjpeg.md)。镜像另外默认关闭锁屏与熄屏（覆盖资源，见同一记录），并显式带上 `zh_CN`/`zh_TW`/`zh_HK` 语言包。

## OpenWSA 设备树与自编内核接入

[`device/openwsa_x86_64`](device/README.md) 已按 [ADR-0018](../docs/adr/0018-device-tree-desktop-and-hal.md) 切向桌面产品配置（`PRODUCT_CHARACTERISTICS := desktop`、`large_screen_common.mk`、自由窗口特性），采用 Cuttlefish PC Vendor 基底与 `com.android.hardware.sensors` 静态默认 APEX（解除对 20 路 `virtio-console` 与外部 `sensors-host.py` 的依赖），移除电话/NFC/生物识别等手机专属用户态服务，设置 `ro.vendor.disable_rename_eth0=true` 与 `DEVICE_VIRTWIFI_PORT := eth0` 去掉 `buried_eth0` 障碍；未计费 Wi-Fi 上报不走虚拟 Wi-Fi（内核没有 `cfg80211`），由 `image/patches/device/google/cuttlefish/0003-openwsa-report-transport-wifi.patch` 与 `image/patches/packages/modules/Connectivity/0001-openwsa-report-transport-wifi.patch` 把 `config_ethernet_interfaces` 覆盖成 `eth0;*;;1`（默认能力集 + `TRANSPORT_WIFI`，ADR-0018），并同时预留 Digitalis `digitalis-prebuilts.mk` 与解耦客机桌面代理 `openwsa-agent-prebuilts.mk` 继承位（跳过 `phone` 过渡版云端构建，待云构建机恢复且放入 Digitalis 预编译包后合批执行一次云端构建）。`stage` 先在临时目录完成校验后再增量同步进 AOSP 源码树，内容未变化的文件保留原有时间戳（避免增量云端构建重复打包 `boot.img` / DLKM / `super.img`），并默认拒绝带 `-dirty` 后缀的内核；构建前先用 `preflight` 校验 `lunch` 变量、桌面/HAL/网络配置、已暂存 `PRODUCT_COPY_FILES` 源文件、内核命令行与第一阶段模块列表（在完整源码树上可加 `--soong` 做整树验证：先 `m nothing` 校验 Soong/Kati 依赖图，再编译 `m system_ext_sepolicy.cil` 与 `m services` 这两项失败快的目标，把 SELinux neverallow 与 microG 预签名 APK 的问题从全量编译末尾提前到几分钟内；`--no-failfast` 或 `OPENWSA_PREFLIGHT_FAILFAST=0` 让它保持零编译）：

```bash
OPENWSA_DIGITALIS_SOURCE=1 bash image/aosp17.sh sync "$HOME/openwsa-aosp17"
bash image/aosp17.sh stage "$HOME/openwsa-aosp17" "$HOME/openwsa-kernel/out/kernel-openwsa.XXXXXX" [--agent "$HOME/openwsa-agent-prebuilts"]
OPENWSA_REQUIRE_DIGITALIS=1 bash image/aosp17.sh preflight "$HOME/openwsa-aosp17" openwsa_x86_64 --soong
bash image/aosp17.sh build "$HOME/openwsa-aosp17" openwsa_x86_64
```

Digitalis 走源码集成（[ADR-0004](../docs/adr/0004-arm-translation-digitalis.md)）：`sync` 带 `OPENWSA_DIGITALIS_SOURCE=1` 时写一个 Repo local manifest，把 `frameworks/libs/binary_translation` 换成 Digitalis 的 `android17` 分支并把提交钉死，产品继承该 fork 的 `enable_arm64_to_x86_64.mk`。上游预编译包在 Android 17 上不可用——它用 `PRODUCT_COPY_FILES` 分发 guest ELF 库，Soong 的 fsgen 判为路径越界。overlay 文件一旦存在，后续 `stage`、`preflight`、`build` 自动识别，不必重复设变量；同步结束前脚本会核对 checkout 确实落在 Digitalis 的提交上。开关此选项要在同步阶段决定，不能加进已经同步好的树。过程与取舍见 [Digitalis 接入记录](../docs/status/2026-12-02-digitalis-integration.md)。

microG 默认编入（[ADR-0021](../docs/adr/0021-microg-default-restricted-spoofing.md)）：`stage` 运行 [`microg/fetch.py`](microg/fetch.py)，把 [`microg.lock.json`](microg/microg.lock.json) 固定的 GmsCore 与 FakeStore 发布包下载到 `~/.cache/openwsa/microg`（可用 `--microg <目录>` 或 `OPENWSA_MICROG_CACHE` 改），校验大小、SHA-256 与 microG 发布证书，再连同 [`microg/integration/`](microg/integration) 的 `Android.bp`、权限与 sysconfig 文件和 [`microg/patches/`](microg/patches) 里的框架补丁一起放进设备树的 `microg/`。`preflight` 与 `build` 在检出干净的 `frameworks/base` 上应用该补丁（补丁与 `--patches` 目录并存，构建结束后还原），对不上 Android 17 源码时在 `preflight` 里就失败。不要 microG 时用 `stage --no-microg`（或 `OPENWSA_MICROG=0`），设备树里的 `microg/` 会随之删除；`OPENWSA_REQUIRE_MICROG=1` 要求已编入。升级 microG 只改锁文件。

`--agent <目录>` 或同名 `.tar.gz` 仍用于合批固化客机桌面代理预编译包（强制门禁 `OPENWSA_REQUIRE_AGENT=1`）。`--digitalis` 保留给预编译包路线，仅适用于 Android 16 及更早的包布局。

云端构建效率与次数收敛约定：

- **解耦客机代理迭代**：M3/M4 的桌面集成代理、极简辅助 IME 与 vsock 文件提供者可在本地用 Android SDK/Gradle 独立构建并在现有 M2 镜像上快速迭代，无需每次触发云端 AOSP 重编；到 M3 收口（同时预埋 M4 所需特权权限与 SELinux 策略）及 M4 首发封版时，再通过 `--agent <目录>`（强制门禁用 `OPENWSA_REQUIRE_AGENT=1`）合批固化进系统镜像与 AOT 产物。
- **增量缓存与算力复用**：如果同一次 AOSP 同步已经产出了 `cvd-host_package.tar.gz`，后续增量重编镜像时可设置 `OPENWSA_SKIP_HOST_PACKAGE=1` 跳过重复打包 host tarball；保留云盘源码与 `out/` 时可设置 `OPENWSA_CCACHE=1` 复用主机 `ccache`，按需拉起高核数抢占式实例完成增量编译后立即关机以降低算力费用。
- **上游补丁与 M6 预审**：后续（M3/M4/M6）若需对上游 Repo 项目打补丁，可通过 `--patches <目录>`（按 AOSP 项目相对路径存放 `*.patch`，如 `frameworks/base/0001-*.patch`）在干净检出基础上临时应用补丁，构建与预检结束后自动复位并把补丁哈希记入 `applied-patches.txt`。M6 启用摄像头与硬件解码前先核查 `device/google/cuttlefish/shared/pc/device_vendor.mk` 中已内置的 Camera/Codec2 HAL 能力，无需改镜像时直接复用现有构建。

`stage` 校验内核产物的 vermagic，要求产物里的 `modules.builtin` 与模块目录不重叠，然后把 `bzImage` 写成 `kernel/kernel-6.12`，把 `system_dlkm/` 的 GKI 模块放在 `kernel/` 下，把虚拟设备模块放在 `kernel/vendor_dlkm/`。生成的内核版本、校验和与模块数量写入 `kernel/staged-kernel.txt`，`kernel-release.txt`、`kernel.config` 和 `modules.builtin` 一并保留。设备树与内核都在 AOSP 的 `device/openwsa/` 下，不属于任何 Repo 项目，因此 `repo sync` 不会删除，也不会影响 `build` 的干净检出检查。

`build` 用 `openwsa_x86_64-aosp_current-userdebug` 编译，内核和两个 DLKM 分区都来自自编产物：`boot.img` 的内核是 `kernel/kernel-6.12`，`system_dlkm` 与 `vendor_dlkm` 按模块列表重建。构建前会删除 `out/` 下 0 字节的 `.o`、`.a`、`.so`、`.rsp`：实例被停机或断电时这类空文件会留下，ninja 仍视为最新，随后在无关模块上以 `undefined symbol` 失败。构建结束后脚本核对 `$(PRODUCT_OUT)/kernel` 与暂存产物逐字节一致，读取每个已安装模块的 vermagic，并按分区核对模块集合；模块名相同但来自 Google 内核的旧模块会在这里失败。安装后的模块目录分布在 `system_dlkm/lib/modules/<release>`、`vendor_dlkm/lib/modules/<release>` 和 `vendor_ramdisk/lib/modules/<release>`，第一阶段用到的 GKI 模块在 `system_dlkm` 里也保留一份。

`verify_product_kernel` 只证明构建用上了自编内核；启动、dm-verity 和 GPU 仍按下面的启动验收在 WHP 上核对，`uname -r` 应与 `kernel-release.txt` 一致。

## 系统镜像基线构建

在 x86_64 Linux 构建机上准备 [AOSP 构建依赖和 Repo](https://source.android.com/docs/setup/start/requirements)，配置 Git 姓名和邮箱。构建机按 64 GB 内存和 400 GB 可用磁盘准备，做双变体封版构建时按 600 GB（两套 `out/` 与两套 dist 同时在盘上）；源码和输出放在原生 Linux 文件系统。使用 WSL 时，还要查看 VHDX 所在的 Windows 卷剩余空间。

在 OpenWSA 仓库根目录运行：

```bash
bash image/aosp17.sh check "$HOME/openwsa-aosp17"
bash image/aosp17.sh sync "$HOME/openwsa-aosp17"
bash image/aosp17.sh build "$HOME/openwsa-aosp17"
```

`check` 显示内存、磁盘和基础工具状态。`init` 单独下载并校验 manifest，适合资源有限时确认源码版本。`sync` 会先初始化，再从锁定的 manifest 标签同步源码。源码以 `--depth=1` 浅克隆，检出所需的对象在同步时一次取齐。以部分克隆（partial clone）初始化的旧目录会被拒绝，需换新目录。同步默认 4 个并发，可用 `OPENWSA_REPO_JOBS` 调整：直连 googlesource 时并发过高会被 `HTTP 429 / RESOURCE_EXHAUSTED` 拒绝，2026-12-02 的云端构建用 16 并发在下载约 119 GiB 后有 127 个项目失败，降到 4 并发并让 `repo sync` 跳过已完成项目后一轮通过。`build` 检查项目提交和工作区状态后调用 `m droid dist updatepackage`。每次构建在 AOSP 的 `out/m2-dist.*` 中生成独立产物目录，包含 `aosp_cf_x86_64_only_phone-img-*.zip`、`cvd-host_package.tar.gz` 和记录各项目提交的 `source-manifest.xml`。产物目录里的 `SHA256SUMS` 在检查完必要的镜像和宿主工具条目后生成，可用 `sha256sum -c SHA256SUMS` 校验传输。

## 1.1.0 封版新增

1.1.0 是最终冻结镜像，接口契约见 [镜像接口契约](../docs/design/image-interface.md)。相对 b12 的镜像侧变化：

- **身份**：`ro.openwsa.image.version=1.1.0`；`preflight` 与构建末都会断言，版本不一致直接失败。
- **摄像头**：bootconfig 固定 V4L2 外接摄像头 APEX 变体（`com.google.emulated.camera.provider.hal.v4l2`，`prepare-whp.py`、`BoardConfig.mk` 与 `aosp17.sh` 三处一致）；安装 `/vendor/etc/external_camera_config.xml` 并只保留 `/dev/video10`；代理在 `VIDIOC_S_FMT` 后 mmap loopback 共享 buffer，写完首帧置 `sys.openwsa.camera.stream=1`，`openwsa.rc` 据此重启 `vendor.camera.provider-ext`，停流置 0。
- **共享目录**：`openwsa_sharefs` 编入 `system_ext`，挂 `/mnt/openwsa` 并 bind 到 `/data/media/0/OpenWSA`，复用 5001 的 `FS_*` 协议（ADR-0013）。
- **NativeBridge 解耦**：构建时从 `system/build.prop` 与 Digitalis 的 `enable_arm64_to_x86_64.mk` 删除静态 `ro.dalvik.vm.native.bridge` / `ro.enable.native.bridge.exec`，改由 `openwsa.rc` 按 `androidboot.openwsa.native_bridge=berberis|libndk|off` 在 early-init 写一次；`openwsa run --native-bridge` 与 `prepare-whp.py --native-bridge` 都能切。`binfmt_misc` 也由 `openwsa.rc` 在 early-init **无条件**挂载：Digitalis 的 `berberis.rc` 把挂载挂在 `ro.enable.native.bridge.exec=1` 上，而该属性到 early-init 中段才写入，按解析顺序它的动作已经评估过、不会再触发，否则直接执行 ARM64 ELF 会因 `/proc/sys/fs/binfmt_misc/register` 不存在而失败（见[记录](../docs/status/2026-12-11-binfmt-misc-mount.md)）。
- **代理热更新**：`STATUS_REPORT` 新增 `agent_version`；同源 `platform` 密钥签名的新代理由宿主提示并经 `APK_INSTALL` 覆盖安装。
- **受控属性**：`sys.openwsa.*` 由代理设置，`openwsa.rc` 里对应 provider 重启与 sharefs 启停；SELinux 类型与 `property_contexts` 随代理预编译包一起暂存。

`final-build.sh` 会在开跑前断言上述文件、版本与开关都在；`guest/sharefs` 与 Codec2 组件在 `preflight` 阶段先用 `m` 编一次，头文件或 neverallow 的问题在几分钟内暴露。

## 镜像源

两个脚本都读取 `OPENWSA_AOSP_MIRROR`。设置后，`https://android.googlesource.com/` 的请求改发到该地址，例如清华大学镜像 `https://mirrors.tuna.tsinghua.edu.cn/git/AOSP/`。改写只作用于脚本进程的 Git 环境变量，检出中记录的仍是上游地址，不修改全局 Git 配置，需要 Git 2.31 以上。Repo 工具本身的下载地址由 `REPO_URL` 控制。镜像是否包含内核清单中的全部项目、是否允许按提交浅取，尚未实测。

```bash
export OPENWSA_AOSP_MIRROR=https://mirrors.tuna.tsinghua.edu.cn/git/AOSP/
export REPO_URL=https://mirrors.tuna.tsinghua.edu.cn/git/git-repo
bash image/kernel.sh sync "$HOME/openwsa-kernel"
```

## 云端增量构建与续跑

云端构建可能被停机、欠费或上游限流打断。续跑不需要重新同步源码：源码、`out/` 和 ccache 都在构建机的数据盘上，重新执行 `aosp17.sh build` 即从已有中间产物继续。

几点需要注意：

- `sync` 的并发默认是 4。超过它容易触发 Googlesource 的 `HTTP 429 / RESOURCE_EXHAUSTED`，而失败发生在下载了大半之后；`repo sync` 会跳过已完成的项目，重试即可接着走。
- `build` 开始前会删除 `out/` 下 0 字节的 `.o`、`.a`、`.so`、`.rsp`。这类空文件是进程被强杀时留下的，ninja 仍视为最新，随后会在无关模块上以 `undefined symbol` 失败。
- Ubuntu 24.04 上如果每条编译都打印 `Build sandboxing disabled due to nsjail error`，把 `kernel.apparmor_restrict_unprivileged_userns` 设为 0。Trusty 目标直接调用 nsjail 且没有降级路径，否则会以 `mount('/', '/', MS_REC|MS_PRIVATE): Permission denied` 失败。新实例直接跑 `tools/cloud/prep-build-host.sh --apply`，它会连同依赖包、`builder` 账户、数据盘目录与限额一起配好。
- 构建机的带宽与开关机用 [`tools/cloud/ecs-bandwidth.py`](../tools/cloud/README.md) 管理。带宽档位由用户在控制台决定、设好不动；产物回传与停机用 [`fetch-dist.py`](../tools/cloud/README.md)，任务结束按节能停机。

从零建机、源码同步（含 `OPENWSA_DIGITALIS_SOURCE=1`）与三样本地产物上传见 [`tools/cloud/README.md` 的建机与同步两节](../tools/cloud/README.md)。

一次完整的云端构建、产物校验与 WHP 启动验收记录见 [2026-12-02 M2 云端构建](../docs/status/2026-12-02-m2-cloud-build.md)。

无人值守的构建机建议用 [`tools/cloud/build-image.sh`](../tools/cloud/README.md) 驱动：它先复核内核产物，再跑一次 `stage` 与 `preflight` 并把结果记到源码目录的 `.openwsa-staged`（按变体各一份），之后执行 `build`；中断后重复同一条命令即可，`stage`/`preflight` 会被跳过，ninja 从已有 `out/` 继续。它的 `preflight` 带 `--soong`，因此 SELinux neverallow 与 microG 预签名 APK 的问题在几分钟内失败，而不是在全量编译末尾；调试一棵已知这两项都坏的树时用 `OPENWSA_PREFLIGHT_FAILFAST=0` 恢复零编译。硬停后再跑时，它还会清空 0 字节产物、丢掉截断的 zip 类中间件，并复位被 per-project 补丁弄脏的 AOSP 项目。它还默认把仓库的 `image/patches` 导出为 `OPENWSA_AOSP_PATCH_DIR`（摄像头的 neverallow 豁免在里面），可以用同名环境变量覆盖；构建日志开头会打印实际使用的补丁目录。

`--variants user,userdebug` 从同一棵源码树依次构建两个变体，产物分别落在 `out/dist-user` 与 `out/dist-userdebug`（各自带 `SHA256SUMS`），回传时 [`fetch-dist.py`](../tools/cloud/README.md) 两种目录布局都认。封版轮用 [`tools/cloud/final-build.sh`](../tools/cloud/README.md)：它固定 `OPENWSA_BUILD_JOBS=4` 与 `OPENWSA_CCACHE=1`，导出 `OPENWSA_REQUIRE_{DIGITALIS,AGENT,MICROG}=1`，并在开跑前断言镜像版本、本轮新增文件与 AOSP 树按 Digitalis 源码方式同步过。

```bash
tools/cloud/build-image.sh --source "$HOME/openwsa-aosp17" \
                           --kernel-dist "$HOME/openwsa-kernel/out/kernel-openwsa.XXXXXX" \
                           --variants user,userdebug \
                           --log "$HOME/openwsa-build.log"
```

2026-12-02 在云构建机上实测了两条路径：首次执行会跑 `stage`、`preflight` 与 `build` 并写下 stamp；再次执行打印 `stage/preflight skipped`，只做增量构建。

## 启动验收

在 Linux 或 WSL2 的原生 Linux 文件系统上组装同一构建的镜像 ZIP 和 host tarball。准备 `python3`、`protoc`、`unzip`，按 Cuttlefish 的构建环境配置 `cvdnetwork` 组。换用自编内核还需要 `lz4` 命令或 Python 的 `lz4` 包。`$image_zip`、`$host_tarball`、`$crosvm_src` 分别指向镜像 ZIP、host tarball 和用于构建 Windows 版的 crosvm 源码。输出目录 `$whp_dir` 由脚本创建，放在 Windows 可访问的磁盘上，或整个目录一起传到 Windows。见 [Cuttlefish 环境与 host 包](https://source.android.com/docs/devices/cuttlefish/get-started)。

```bash
cf_dir=$(mktemp -d /var/tmp/openwsa-cf.XXXXXX)
tar -xzf "$host_tarball" -C "$cf_dir"
unzip -q "$image_zip" -d "$cf_dir"
(
  cd "$cf_dir"
  HOME="$cf_dir" ANDROID_HOST_OUT="$cf_dir" ./bin/assemble_cvd \
    --cpus=2 --memory_mb=4096 --gpu_mode=gfxstream_guest_angle --noresume
)
python3 image/prepare-whp.py "$cf_dir" "$whp_dir" \
  --schema "$crosvm_src/protos/src/cdisk_spec.proto"
```

导出工具组合内核、两层 ramdisk 和 bootconfig，按同一构建的 VBMeta 镜像生成摘要参数，并复制 Cuttlefish 的系统盘和持久盘组件。持久盘中的 `frp` 分区建立后，Android 的 PersistentDataBlockService 才能完成初始化。两个盘的组件路径相对各自的 `.cdisk`，复制时保留完整目录结构。每次导出都有独立的可写 `userdata`、`misc`、`metadata` 与 `frp`。

### 换用自编内核

加 `--kernel-dist` 指向 `image/kernel.sh` 的产物目录，导出工具改用其中的 `bzImage`，并在 vendor ramdisk 之后追加一段 LZ4 压缩的 cpio。内核按顺序解开各段，后一段的同名文件覆盖前一段。这一段用产物中的同名模块替换 vendor ramdisk 的全部模块，并按新模块的 modinfo 重写 `modules.load`、`modules.dep` 和 `modules.alias`。原 ramdisk 中的模块若不在产物里，必须列在产物的 `modules.builtin` 中，否则导出失败。所有模块的 vermagic 必须与新内核版本一致。替换结果写入 `$whp_dir/kernel-dist.json`。

```bash
python3 image/prepare-whp.py "$cf_dir" "$whp_dir" \
  --schema "$crosvm_src/protos/src/cdisk_spec.proto" \
  --kernel-dist "$HOME/openwsa-kernel/out/kernel-openwsa.XXXXXX" \
  --ramdisk-module zram.ko
```

`super.img` 里 `system_dlkm` 与 `vendor_dlkm` 的模块仍来自 Google 构建。带符号版本 CRC 的模块可以跨内核构建号加载，兼容性取决于符号 CRC 和其余 vermagic 字段。`stock` 已在第二阶段成功加载镜像里的 `zram.ko` 和带 `create_default_dev=0` 参数的 `vkms.ko`。`--ramdisk-module zram.ko` 将自编的 zram 及依赖加入第一阶段。两个 DLKM 分区会随接入自编内核的系统镜像整体重建。

### 在 Windows 上启动

在 Windows PowerShell 7 中，从仓库根目录运行。`$crosvm` 指向应用了本仓库补丁的 `crosvm.exe`，其匹配的 gfxstream DLL 所在目录需在 `PATH` 中。`$probe_disk` 是 [M1 客机 GPU 探针](../tools/m1/README.md#构建客机探针)输出的扇区对齐镜像。PCI 地址与导出工具写入的 `boot_devices` 对应。

```powershell
$media = (Resolve-Path -LiteralPath $whp_dir).Path
$probe = (Resolve-Path -LiteralPath $probe_disk).Path
.\vmm\crosvm\run-direct.ps1 -Crosvm $crosvm `
    -Kernel "$media/kernel" -Initrd "$media/initrd.img" `
    -CmdlineFile "$media/cmdline.txt" -Disk "$media/os.cdisk" `
    -ExtraBlock @("$media/persistent.cdisk,pci-address=00:14.0", `
        "$probe,ro=true,sparse=false,pci-address=00:15.0") `
    -GpuMode gfxstream-guest-angle -DisplayPreset Legacy `
    -MemoryMiB 4096 -Seconds 180 -ConsoleTimeoutSeconds 240 `
    -ConsoleScript image/whp-smoke.script -LogcatPipe '\\.\pipe\cf-logcat' `
    -LogDir .m2/whp-smoke
```

在 `run.json` 核对启动完成、控制台及 VMM 退出码，在 `console.out.log` 核对 Android API `37`、构建指纹、`enforcing`、`VULKAN=PASS` 和 `GLES=PASS`。两项探针应报告本次 GPU 型号。换用自编内核时，再核对 `uname -r` 与 `kernel-release.txt` 一致、`/proc/config.gz` 中的 `CONFIG_HYPERV` 与 `CONFIG_IA32_EMULATION` 符合变体，以及已加载模块列表包含 `--ramdisk-module` 指定的模块。使用 `openwsa` 时，检查 `CONFIG_VIRTIO_{BLK,PCI,CONSOLE,NET,BALLOON}` 均为 `y`，并核对导出目录的 `kernel-dist.json` 中从 ramdisk 加载列表移除的驱动。见 [virtio 内置验收记录](../docs/status/2026-11-28-m2-cuttlefish-whp.md#virtio-内置)。直连内核的背景见 [crosvm 启动方式](../vmm/crosvm/README.md#直连内核m0-实际使用的启动方式)。

许可证为 Apache-2.0（设备树、框架补丁、构建脚本与配置片段）和 GPL-2.0（内核源码改动）。见 [许可证分层](../LICENSES/README.md)。
