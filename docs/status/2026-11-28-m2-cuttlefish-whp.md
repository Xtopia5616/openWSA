# 2026-11-28 M2 Cuttlefish 启动验收

本轮用 Google 预编译的 Cuttlefish `16644040` 镜像和下载锁文件中 `16968706` 的 host 包，验证从 Linux 组装到 Windows crosvm/WHP 启动的流程。后续验收应使用同一构建的镜像与 host 包。复现命令见 [系统镜像构建](../../image/README.md#启动验收)。

## AOSP 源码

`aosp17.sh init` 已在 Debian WSL2 上校验 `android-17.0.0_r1` manifest 提交 `5bc9a7ce1cd78dd53613bbfd0ebf506e1e4adb0f`。WSL2 直连 Googlesource 超时，本轮由 Windows 下载 Git 缓存，WSL2 从缓存运行 Repo。试同步在 `~/openwsa-aosp17-pilot` 完成，checkout 占用约 157 MiB。

| 项目 | 实际提交 |
|---|---|
| `build/release` | `c85f4aebe46714235599a9bd6430a0fe30c6e8d5` |
| `build/make` | `5ce6f787337d0223710bf7d4a16dbe6d2a35f777` |
| `device/google/cuttlefish` | `283645aacf6cdb56cc31a9362f54d412dbc132a1` |

后续验证了 WSL2 可通过 Windows 本地代理访问 Googlesource，并在 `~/openwsa-aosp17-full` 初始化同一标签的浅克隆。全量同步首次在 `platform/cts` 检出时失败。单独重试停在 Git 请求缺失对象，已结束该重试，约 2.3 GiB 的已有检出保留。这次同步以部分克隆初始化，检出时才按需取对象，推测失败与此有关，未复现确认。`aosp17.sh` 已改为 `--depth=1` 浅克隆，并拒绝在部分克隆的旧目录上继续同步。Debian 构建依赖已安装。宿主 D 盘在本轮开始时约余 116 GiB，试同步后实测约余 94 GiB，完整同步和构建仍需更多空间。同步日志位于 `.m2/aosp17-full-sync.log`。见 [AOSP 磁盘预算](https://source.android.com/docs/setup/start/requirements)。

## 客机内核

两个官方镜像的内核相同，版本为 `6.12.74-android16-6-g3ec022196c4e-ab15076761`，由 Android CI 构建 `15076761`（`kernel_virt_x86_64`）产出。该构建的源码清单已存为 `image/kernel/manifest_15076761.xml`，其中 `kernel/common` 的提交与版本串中的 `g3ec022196c4e` 一致。AOSP 平台构建只复制 `kernel/prebuilts` 下的预编译内核，自编内核改由 `image/kernel.sh` 用 Kleaf 构建。

从 `bzImage` 解出的内置配置中，`CONFIG_HYPERV` 未设置，`CONFIG_KVM_GUEST=y`，`CONFIG_HZ=250` 且为 `NO_HZ_IDLE`。`VIRTIO_PCI`、`VIRTIO_BLK`、`VIRTIO_BALLOON` 为模块，`PAGE_REPORTING=y`，`IA32_EMULATION=y`，`MODVERSIONS=y`，模块签名开启但不强制。vendor ramdisk 含 19 个模块，第一阶段全部加载。第二阶段从 `system_dlkm` 加载 `zram.ko`，从 `vendor_dlkm` 加载 `vkms.ko`。

本轮客机启动日志为 `Booting paravirtualized kernel on bare hardware`，时钟源依次切换到 `tsc-early` 和 `tsc`。crosvm 在 WHP 上没有向客机报告虚拟机签名，内核中已编入的 `KVM_GUEST` 也未生效。

## WHP 实测

Intel Arc B390（`8086:b080`，驱动 `32.0.101.8860`），2 vCPU、4096 MiB、720×1080。`assemble_cvd` 从发布包生成系统盘与持久盘。导出工具提取内核与 ramdisk，给直连启动补齐 VBMeta 链的摘要和长度，客机首阶段初始化建立 dm-verity 映射。持久盘提供 `frp`，PersistentDataBlockService 完成初始化。`boot_devices` 写入两个 PCI 路径后，客机为系统盘和持久盘建立正确的分区链接。

| 检查 | 结果 |
|---|---|
| `sys.boot_completed=1` | 41.74 秒 |
| Android 版本 | API 37，`generic/aosp_cf_x86_64_only_phone/vsoc_x86_64_only:17/CP2A.260605.016/16644040:userdebug/test-keys` |
| dm-verity | `ro.boot.veritymode=enforcing`，启动日志显示创建 verity 映射 |
| Vulkan | Intel Arc B390，Vulkan 1.4.313，4 KiB 读回通过 |
| GLES | Intel Arc B390，ANGLE GLES 3.2，像素读回通过 |
| 停机 | 控制台、`crosvm stop` 和 VMM 退出码均为 0，已保存客机截图 |

原始日志位于 `.m2/whp-smoke/20261128-195724-7cb2cc5f93b142bbac0d2b11f8ab25d7/`。本轮镜像 ZIP 的 SHA-256 为 `eccdb248e171af6cb98711a6f2fbd5e5017e9c3a6e82337580181bbd4bb2c41b`，host tarball 为 `ee82ac50bbd1307238eb1193211af71c1dc0b6bdddf0562346ff06891f3351e8`。

## 2026-11-29 同构建包复验

镜像 ZIP 和 host tarball 均来自 `16968706`，两个 SHA-256 与 [下载锁](../../tools/m0/cuttlefish.lock.json)一致。4096 MiB 的首次启动在宿主分配客机共享内存时遇到 Windows 错误 1450。随后用 2 vCPU、2048 MiB 和相同的 gfxstream 渲染器复测，56.11 秒观察到 `sys.boot_completed=1`。客机报告 Android API 37、构建指纹 `generic/aosp_cf_x86_64_only_phone/vsoc_x86_64_only:17/CP2A.260605.016/16968706:userdebug/test-keys`、dm-verity `enforcing` 和官方内核 `6.12.74-android16-6-g3ec022196c4e-ab15076761`。Intel Arc B390 的 Vulkan 4 KiB 读回和 ANGLE GLES 3.2 像素校验均通过。控制台、停机命令和 VMM 退出码均为 0。

日志位于 `.m2/whp-kernel-official-smoke/20261129-000916-bb0c86d7ac064aec80f86408ce7faf41/`。

### 自编 `stock` 内核

Debian WSL2 完成锁定源码同步和提交校验。Clang 和 Rust 的浅克隆遇到代理 TLS 中断，单独按锁定提交浅取后，完整同步成功。用 `--jobs=6 --make_jobs=12` 构建 `stock` 用时 10 分 26 秒。内核版本为 `6.12.74-android16-6-g3ec022196c4e`。产物中的 45 个独立模块加上 `system_dlkm` 归档中提取的 96 个模块均通过 SHA-256 和版本标记校验。

直连启动替换 `16968706` 的 `bzImage` 和 19 个第一阶段模块，沿用官方内核复验的系统盘、持久盘和 2048 MiB 客机配置。50.15 秒观察到 `sys.boot_completed=1`，运行中的内核版本与产物一致。Android API 37、dm-verity `enforcing`、Intel Arc B390 的 Vulkan 和 GLES 探针通过，控制台、停机命令和 VMM 退出码均为 0。客机第二阶段仍从原镜像成功加载了 `vkms` 和 `zram`。

编译日志位于 `.m2/kernel-stock.log`，启动日志位于 `.m2/whp-kernel-stock-smoke/20261129-002748-50868229fe7844ceb20e7c9c2eb3365f/`。

### 自编 `openwsa` 内核

关闭 IA32 后，首次构建在 Goldfish 外部模块的 `CONFIG_COMPAT` 检查处失败。为 x86_64 放宽这一检查后，Kleaf 完成构建，141 个模块通过 SHA-256 和版本标记校验。产物记录 [Goldfish 补丁](../../image/kernel/goldfish-x86_64-no-compat.patch) 和配置片段，构建完成后锁定检出恢复干净。

在同一组 `16968706` 磁盘上启动，客机确认 `CONFIG_HYPERV=y`、`CONFIG_IA32_EMULATION` 关闭、`CONFIG_NO_HZ_IDLE=y`。Vulkan 和 GLES 通过。`virtio_balloon`、`zram` 和依赖 `zsmalloc` 从新内核的第一阶段 ramdisk 加载，`/proc/swaps` 显示 zram 已启用。两颗 vCPU 都记录到空闲态 `tick_stop: success=1`。开启空闲页回报后，客机分配并释放 64 MiB，再次分配并校验读回。此轮 WHP 累计处理 1288 段回报，共 1269 MiB，累计值可以重复计入同一页。

宿主气球命令依次充到 256 MiB、回收到 0，两个 `--wait` 命令均返回 0。客机控制台随后继续响应，控制台、停机命令和 VMM 退出码均为 0。前一次验证把等待上限设为 12 秒，充气尚在处理时提交回收，触发 Windows crosvm 控制线程的未实现分支。增加等待时间并等充气返回后再回收，复测通过。

预编译镜像中的部分第二阶段模块因 `module_layout` CRC 不同而被拒绝，包括 `vkms`。本次 Vulkan 和 GLES 均通过，剩余 DLKM 模块随接入自编内核的系统镜像重建。Hyper-V 客户机支持已编入，WHP 的合成时钟通路在 M5 验证。

首次编译日志位于 `.m2/kernel-openwsa.log`，补丁后的编译日志位于 `.m2/kernel-openwsa-retry.log`。空闲页回报和气球日志分别位于 `.m2/whp-kernel-openwsa-smoke/20261129-003952-a631aa834e3d47888e4f662d6c3887ad/` 与 `.m2/whp-kernel-openwsa-smoke-r3/20261129-004418-1c380ae8da084fefb614f23ee6dbee4c/`。

### virtio 内置

独立的 Kleaf 目标 `//common:kernel_openwsa_x86_64` 将 virtio 块设备、PCI、控制台、网络和气球驱动编入内核。PCI 的两个辅助驱动与网络的两个 failover 模块也转为内置。产物的 `modules.builtin` 包含这九项，132 个独立模块通过 SHA-256 和版本校验。构建结束后，内核和虚拟设备源码检出均已恢复。内核版本为 `6.12.74-android16-6-g3ec022196c4e-dirty`，后缀记录了编译时应用的基础内核补丁。

用 Cuttlefish `16968706` 的系统盘和持久盘，导出工具按 `modules.builtin` 从第一阶段加载列表移除了八个已内置的模块，并加入自编 zram 及依赖。Windows crosvm/WHP 以 2 vCPU、2048 MiB 启动，在宿主侧 27.51 秒观察到 `sys.boot_completed=1`。客机确认五个 virtio 配置均为 `y`，对应驱动和辅助模块均未出现在 `/proc/modules`。三块 virtio 磁盘和 `/dev/hvc2` 均已出现，`eth0` 绑定 `virtio_net` 并完成到宿主的 TCP 回连。

dm-verity 报告 `enforcing`，Intel Arc B390 的 Vulkan 和 GLES 探针通过。气球从 0 充到 256 MiB 并回收到 0，客机随后仍可响应。两颗 vCPU 都记录到空闲停滴答，64 MiB 分配释放后重读校验通过。控制台、停机命令和 VMM 退出码均为 0。预编译镜像的部分第二阶段模块仍出现 `module_layout` CRC 不匹配，系统镜像接入自编内核时重建两个 DLKM 分区。

构建日志位于 `.m2/kernel-openwsa-builtin-r3.log`，启动日志位于 `.m2/whp-kernel-openwsa-builtin-smoke/20261129-015017-dac696e3696b44db9c9adce4f10ed109/`。

## 2026-11-29 AOSP 云端构建

香港 Linux 云主机运行 Ubuntu 24.04，规格为 16 vCPU 和 64 GiB 内存，系统可见 61.7 GiB。同步开始时，原生 ext4 系统盘约有 516 GiB 可用。Googlesource 直连可用，Repo 核对了 `android-17.0.0_r1` 的 manifest 提交。01:26 启动后台任务，全量同步成功后会编译和校验产物。

系统盘已关闭随实例释放。将按流量计费的公网峰值调到 100 Mbps 后，12 秒采样的入网流量约为 150 MiB，调整前约为 1 MiB/s。

构建服务为 `openwsa-aosp17.service`，云端日志位于 `/srv/openwsa/work/m2-aosp17.log`。

### 自建系统镜像验收

云端完成 AOSP 17 Cuttlefish 基线构建。将同次构建的镜像 ZIP、host 包、源码清单和 `SHA256SUMS` 下载到本机后，三项 SHA-256 均通过。下载目录为 `.m2/aosp17-cloud-dist/`。

Windows crosvm/WHP 使用 2 vCPU、2048 MiB 内存和 gfxstream guest ANGLE。宿主侧 66.73 秒观察到 `sys.boot_completed=1`。客机报告 Android API 37、dm-verity `enforcing` 与构建指纹 `generic/aosp_cf_x86_64_only_phone/vsoc_x86_64_only:17/CP2A.260605.016/eng.openws:userdebug/test-keys`。Intel Arc B390 的 Vulkan 和 GLES 探针通过，控制台、停机命令和 VMM 退出码均为 0。基线使用内核 `6.12.74-android16-6-g3ec022196c4e-ab15076761`。

日志和客机截图位于 `.m2/whp-aosp17-cloud-smoke/20261129-204039-1195c0dc938842cdab004a20ef0f781c/`。

## 2026-11-29 OpenWSA 设备树与桌面窗口

### 设备树与内核接入

新增 `image/device/openwsa_x86_64/`，从 `aosp_cf_x86_64_only_phone` 派生，产品名 `openwsa_x86_64`，设备名同名。`BoardConfig.mk` 在包含 Cuttlefish 配置前把 `SYSTEM_DLKM_SRC`、`KERNEL_MODULES_PATH` 指向暂存的内核产物，使 `boot.img` 使用自编 `bzImage`，并从产物模块重建 `system_dlkm` 与 `vendor_dlkm`。内置的 virtio 与 vsock 驱动在产物里没有 `.ko`，包含之后把第一阶段模块列表过滤为实际存在的模块。

`image/aosp17.sh` 增加 `stage` 和按产品构建。`stage` 校验产物 vermagic、确认 `modules.builtin` 与模块目录不重叠，按 Cuttlefish 的预编译布局写入设备树，并记录内核版本、sha256 和模块数量。`build openwsa_x86_64` 完成后核对 `$(PRODUCT_OUT)/kernel` 与暂存 `bzImage` 一致，读取每个已安装模块的 vermagic，并核对 `system_dlkm`、`vendor_dlkm`、`vendor_ramdisk` 的模块集合。

本地已完成设备树解析和模块校验：在 `android-17.0.0_r1` 的试同步检出上，`BoardConfig.mk` 解析出 90 个 GKI 模块、34 个第二阶段虚拟设备模块、11 个第一阶段模块；产物里内置的 virtio、failover 与 vsock 驱动都没有 `.ko`，相应条目从第一阶段列表移除。`verify-modules.py` 用模拟的安装目录通过了正向用例，并拒绝了另一个内核构建的模块（vermagic 不同）。

完整构建尚未执行：香港构建机 `47.238.185.151` 的 22 端口和 ICMP 都不通，实例可能已关机或换了地址；本机 WSL 经代理访问 Googlesource 约 15 KB/s，不适合重新全量同步。构建与 WHP 复验等构建机恢复后进行。

### 自由窗口探针

在自建的 Cuttlefish 基线镜像上检查桌面窗口能力。客机 `ro.build.characteristics` 为 `default`，没有 `android.software.freeform_window_management`，`ro.dalvik.vm.native.bridge` 为 `0`。开启 `enable_freeform_support` 与 `force_resizable_activities` 后，用 `am start --windowingMode 5` 分别启动 Settings 与 Contacts，任务栈里出现两个 `mode=freeform` 的任务，截图中两个窗口带有标题栏并互相重叠：

![自由窗口](2026-11-29-m2-freeform-windows.png)

这说明电话产品也能在运行时撑起自由窗口，但它没有桌面优先的任务栏与桌面窗口特性，仍保留手机的状态栏、导航栏和锁屏布局。真正的桌面窗口模式要按 Cuttlefish 的 desktop 产品配置（`PRODUCT_CHARACTERISTICS := desktop`、`large_screen_common.mk`、桌面任务栏等）构建，属于下一轮镜像构建的工作；本轮只留下运行时探针和日志。

日志、截图与探针脚本位于 `.m2/whp-desktop-freeform/20261129-214725-3d8365fd75354dd2a70c591917eea848/` 与 [`tools/m2/desktop-freeform.script`](../../tools/m2/desktop-freeform.script)。该轮控制台与 VMM 退出码均为 0，宿主侧 47.95 秒观察到 `sys.boot_completed=1`，任务栈里有两个 `mode=freeform` 任务。复现命令见 [M2 客机验证工具](../../tools/m2/README.md)。

## 2026-12-01 最终内核合批重编与桌面设备树本地校验

### 干净版本号 `openwsa` 内核

在本地 Debian WSL2 执行 `bash image/kernel.sh preflight ~/openwsa-kernel openwsa`（30.8 秒通过）与 `bash image/kernel.sh build ~/openwsa-kernel openwsa --jobs=6`（543.0 秒完成），产出目录为 `~/openwsa-kernel/out/kernel-openwsa.Gtevbi`：

- 版本号：`6.12.74-android16-6-g5d97738d6b33`（无 `-dirty` 后缀），132 个模块通过 `image/kernel.sh verify` 校验。
- 提取的 `kernel.config` 确认：`CONFIG_HYPERV=y`、`CONFIG_HYPERV_TIMER=y`、`CONFIG_NO_HZ_IDLE=y`、`CONFIG_PAGE_REPORTING=y`、`# CONFIG_IA32_EMULATION is not set`，且 `VIRTIO_BLK`、`VIRTIO_PCI`、`VIRTIO_CONSOLE`、`VIRTIO_NET`、`VIRTIO_BALLOON` 均为 `y`。

### 桌面设备树改造与试同步检出校验

`image/device/openwsa_x86_64/openwsa_x86_64.mk` 切向桌面产品配置与 Cuttlefish PC Vendor 基底：

- 系统与产品层使用 `core_64_bit_only.mk`、`generic_system.mk`、`handheld_system_ext.mk`、`handheld_product.mk`、`large_screen_common.mk`，设置 `PRODUCT_CHARACTERISTICS := desktop` 并安装 `android.software.freeform_window_management.xml`，不再继承 `telephony_system_ext.mk` 与 `aosp_product.mk`（`telephony_product.mk`）。
- Vendor 层基于 `device/google/cuttlefish/shared/pc/device_vendor.mk`，提前设置 `LOCAL_SENSOR_PRODUCT_PACKAGE := com.android.hardware.sensors`、`CF_VENDOR_NO_UWB := true`、`CF_VENDOR_NO_THREADNETWORK := true`、`DEVICE_VIRTWIFI_PORT := eth0`，并写入 `ro.vendor.disable_rename_eth0=true`；预留 `device/openwsa/openwsa_x86_64/digitalis/digitalis-prebuilts.mk` 与 `vendor/digitalis/prebuilts/digitalis-prebuilts.mk` 继承位，`image/aosp17.sh` 同步增加 `stage --digitalis` 与 `preflight` 不变量校验。
- 在本地 `~/openwsa-aosp17-pilot` 试同步检出执行 `image/aosp17.sh stage` 写入上述干净内核并经 GNU Make 求值校验：`BoardConfig.mk` 解析出 90 个 GKI 模块、34 个第二阶段虚拟设备模块、11 个第一阶段模块（不含 `dummy-cpufreq.ko` 与已内置的 virtio 驱动）；`openwsa_x86_64.mk` 求值确认 `PRODUCT_CHARACTERISTICS=desktop`、`com.android.hardware.sensors` 已启用、手机/传感器旧包已移除、`ro.vendor.disable_rename_eth0=true` 与 `ro.vendor.virtwifi.port=eth0` 到位。
