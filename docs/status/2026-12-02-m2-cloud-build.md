# 2026-12-02 M2 云端镜像构建与 WHP 验收

本文记录 `openwsa_x86_64` 桌面镜像从空构建机到 WHP 上启动验收的全过程。构建、产物校验与启动验收均已完成，剩余项见文末。

## 构建机

阿里云 ECS，Ubuntu 24.04.5，内核 6.8.0-147。16 逻辑 CPU，61.7 GiB 可见内存。系统盘 40 GB 只装系统，源码与产物放在独立数据盘。

| 事项 | 值 |
|---|---|
| 实例 | `i-6wefrbu40sgfbfoxhtga`，ap-northeast-1c |
| 数据盘 | `/dev/nvme1n1`（标签 `openwsa-build`），492 GB ext4，挂 `/data`，UUID 写入 `/etc/fstab` |
| 构建用户 | `builder`，家目录 `/data/builder` |
| 公网计费 | 按使用流量（`PayByTraffic`），平时 10 Mbps，回传时临时 50 Mbps |

数据盘交付时未分区、未格式化，`blkid` 无签名，首尾各 1 MiB 采样全零，格式化后挂载。

依赖：`git` 2.43、`repo` 2.71、`openjdk-21-jdk-headless`、`ccache` 4.9.1、`lz4` 1.9.4、`protoc` 3.21.12、`shellcheck` 0.9.0，以及 AOSP 官方列出的构建依赖。文件句柄上限 1048576，`fs.inotify.max_user_watches` 524288。

该实例没有 `/dev/kvm`，只承担编译；启动验收在 Windows 侧。

## AOSP 17 源码同步

Googlesource 直连可用，不需要镜像：浅克隆 `platform/bionic` 实测 Googlesource 42.2 MB/s、清华镜像 30.4 MB/s。manifest 校验提交 `5bc9a7ce1cd78dd53613bbfd0ebf506e1e4adb0f`，清单内 1087 个项目。

首次同步用脚本默认的 16 并发，在取完约 119 GiB 后失败：Google 返回 `HTTP 429` 与 `remote: RESOURCE_EXHAUSTED`，127 个项目受影响。改为 `-j4` 加退避重试后一轮通过，检出 179 GiB。

据此把 `image/aosp17.sh` 的 sync 默认并发改为 4，新增 `OPENWSA_REPO_JOBS` 覆盖，并写进 [系统镜像构建](../../image/README.md)。

## 客机内核

直接复用本地 Debian WSL2 已合批编译并校验的产物 `kernel-openwsa.Gtevbi`，不在云端重编：

- 版本 `6.12.74-android16-6-g5d97738d6b33`，无 `-dirty` 后缀，132 个模块
- 打包 299 MiB 上传，`image/kernel.sh verify` 复核通过

`image/aosp17.sh stage` 把设备树与内核写入 AOSP 源码树的 `device/openwsa/openwsa_x86_64`：

- 暂存 `updated=141`、`removed=0`
- `kernel-6.12` SHA-256 `b8d7ddde96d3fca5b1b00e162d331b64e151f584a2cda264f9692a54ae8b8464`
- GKI 模块 90 个进 `system_dlkm`，虚拟设备模块 42 个进 `vendor_dlkm`

Digitalis 预编译包仍未到位，本轮未设 `OPENWSA_REQUIRE_DIGITALIS`，镜像不含 NativeBridge（[ADR-0004](../adr/0004-arm-translation-digitalis.md) 继承位留空）。

`preflight --soong` 在完整源码树上用 `m nothing` 完成零编译校验，约 5 分钟通过。

## 构建

`OPENWSA_CCACHE=1 image/aosp17.sh build openwsa_x86_64`，`m droid dist updatepackage`。首次全量计划约 196,000 个动作。

过程被三件事打断，处理后最后一次运行 25,989 步、29 分 20 秒完成：

| 中断 | 原因 | 处理 |
|---|---|---|
| 63% | 账户欠费停机 | 充值后从 `out/` 增量续编 |
| 12% | 再次停机 | 同上，并补上 0 字节中间产物清理 |
| 49% | Trusty 目标 nsjail 失败 | 关闭 AppArmor 对非特权 user namespace 的限制 |

随后在验收中发现 `dummy-cpufreq.ko` 被装进 `vendor_dlkm` 并自动加载，与 [ADR-0011](../adr/0011-guest-cpufreq-idle.md) 冲突，修好后做了一次增量重编（约 9 分钟），最终产物为 `out/m2-dist.7KKQhK`。

| 事项 | 值 |
|---|---|
| 构建指纹 | `OpenWSA/openwsa_x86_64/openwsa_x86_64:17/CP2A.260605.016/eng.builde:userdebug/test-keys` |
| 内核模块 | 131 个：`system_dlkm` 90、`vendor_dlkm` 33、`vendor_ramdisk` 11，vermagic 均为 `6.12.74-android16-6-g5d97738d6b33` |
| `boot.img` | 65 MB，内核与暂存 `bzImage` 逐字节一致 |
| `system.img` / `super.img` | 911 MB / 1.6 GB |

## 产物

`out/m2-dist.4FIBMe`（含 dummy-cpufreq 修复与 NFC 应用剔除）：

| 文件 | 大小 | SHA-256 |
|---|---|---|
| `openwsa_x86_64-img-builder.zip` | 1041 MB | `73cd14d3361c8fbe7291e318e7290e5097f51dfed6c2955437e194e5998fb909` |
| `cvd-host_package.tar.gz` | 857 MB | `3e648383e2af5ce2e1791ff80ba44b76c7f63dae1eafdd764c046525c987c53d` |
| `source-manifest.xml` | 247 KB | `bf899d1468b31536794c54d4ef680102a7eb8a162af84daf6879a63bab79d131` |

期间产生过三个中间版本，差别只在于打进镜像的模块与 APK：

| 镜像 SHA-256 | 差异 |
|---|---|
| `64c91954…7baf25e90` | 首版，`vendor_dlkm` 多带 `dummy-cpufreq.ko` |
| `b663a498…e2b0e3b` | 去掉 `dummy-cpufreq.ko`，`vendor_dlkm` 由 34 降到 33 |
| `64d5a514…a3d8114` | 在此基础上剔除 NFC 应用 |

`cvd-host_package.tar.gz` 与 `source-manifest.xml` 在四次构建中完全一致，说明改动只影响系统镜像内容。三份产物下载到本机后 `sha256sum -c` 均通过（`.artifacts/aosp17-openwsa-dist*`）。`image/aosp17.sh verify` 报告 `Cuttlefish archive layout verified.`。

## NFC 剔除

AOSP 的 `handheld_product.mk` 会带入 `NfcNci`。桌面产品没有 NFC 硬件，[ADR-0018](../adr/0018-device-tree-desktop-and-hal.md) 也要求移除手机专属用户态服务，因此在 `openwsa_x86_64.mk` 末尾过滤掉 `NfcNci`，并把该模块加进 `aosp17.sh preflight` 的禁用列表。

结果：`system/app` 下不再有 `NfcNci`，`pm list packages` 里也没有 `com.android.nfc`。仍有三个与 NFC 相关的系统组件，都不是用户可见应用：

- `/system/apex/com.android.nfcservices.apex`：平台 NFC 服务 APEX，属于 AOSP 系统镜像的一部分。
- `com.android.nfc_extras` 框架 jar：平台库。
- `cuttlefish_overlay_nfc` RRO：8 KB，指向的应用已经不存在，属惰性文件。

产品层的 `PRODUCT_PACKAGES` 过滤对最后这个 RRO 无效——AOSP 的产品继承在自定义 mk 求值之后才合并，因此它仍会被 `shared/device.mk` 装进 `/product/overlay`。要彻底去掉这一条需要改 AOSP 侧的模块列表。若连平台 NFC 栈也要去掉，同样得在 AOSP 侧动手，超出当前设备树的控制范围。

## Windows 启动链路

### 重建 crosvm

2026-12-01 的清理删除了 `.m1/` 下的 crosvm 与 gfxstream 产物，本轮全部重建，均为便携式，不进系统目录：

| 组件 | 做法 | 结果 |
|---|---|---|
| LLVM 21.1.8 | 官方 `LLVM-21.1.8-win64.exe` 用 7-Zip 解压到 `.artifacts/llvm` | `clang-cl` 21.1.8 |
| Ninja 1.13.2 | `ninja-win.zip` 解压到 `.artifacts/tools` | `ninja.exe` |
| gfxstream | `cmake -G Ninja` + `clang-cl`，Release，`-DWIN32_LEAN_AND_MEAN`，源为 `.artifacts/crosvm-src/gfxstream`（`b8537e6d`，补丁已应用） | `gfxstream_backend.dll`，240 个目标，约 6 分钟 |
| 导入库 | `tools/m1/new-gfxstream-import-lib.ps1 -Dll gfxstream_backend.dll -OutputDir .artifacts/gfxstream-import` | `gfxstream_backend.lib` |
| crosvm | `cargo build --release --features all-msvc64,whpx,stats,composite-disk,gfxstream,gfxstream_display`，`GFXSTREAM_PATH_RELEASE` 指向导入库目录 | `.artifacts/crosvm-gfx/release/crosvm.exe`，4 分 04 秒 |

### 启动中介文件

在 WSL Debian 中用同次构建的 host 包与镜像 ZIP 组装 Cuttlefish，再由 `image/prepare-whp.py` 导出：

- `kernel` 22 MB，SHA-256 `b8d7ddde…`，与暂存 `kernel-6.12` 一致
- `initrd.img` 21 MB
- `cmdline.txt` 含 `intel_pstate=disable cpuidle.off=1 cpufreq.default_governor=performance`
- `os.cdisk` 与 `os/`、`persistent.cdisk` 与 `persistent/`

输出在 `.artifacts/whp-m2-openwsa2/`。

## WHP 验收结果

crosvm 以 `-GpuMode gfxstream-guest-angle -DisplayPreset Legacy -MemoryMiB 3072 -Cpus 2` 启动，两轮数据：

| 运行 | 启动耗时 | console | stop | VMM | valid |
|---|---|---|---|---|---|
| `whp-run5` | 29.86 秒 | 0 | 0 | 0 | true |
| `whp-run6` | 20.96 秒 | 0 | 0 | 0 | true |

客机侧核对（`whp-run5`、`whp-run6`）：

| 检查 | 结果 |
|---|---|
| `sys.boot_completed` | 1 |
| `ro.build.characteristics` | `desktop`（[ADR-0018](../adr/0018-device-tree-desktop-and-hal.md)） |
| `ro.boot.veritymode` | `enforcing`，dm-verity 生效 |
| `uname -r` | `6.12.74-android16-6-g5d97738d6b33`，与 `kernel-release.txt` 一致 |
| `/proc/config.gz` | `CONFIG_HYPERV=y`、`# CONFIG_IA32_EMULATION is not set` |
| `/sys/devices/system/cpu/cpufreq/` | 空（按 [ADR-0011](../adr/0011-guest-cpufreq-idle.md)） |
| `/sys/devices/system/cpu/cpuidle/current_driver` | 无输出 |
| 传感器 HAL | 静态 `com.android.hardware.sensors` APEX 在 `/vendor/apex/`，已挂载到 `/apex/com.android.hardware.sensors@1`，不依赖宿主模拟器 |
| `ro.vendor.disable_rename_eth0` / `ro.vendor.virtwifi.port` | `true` / `eth0`，网卡未被重命名成 `buried_eth0` |
| 自由窗口特性 | `pm list features` 含 freeform |
| 手机专属服务 | Dialer、EmergencyInfo、rild 均已移除 |
| `ro.dalvik.vm.native.bridge` | `0`，未含 Digitalis |
| GLES / Vulkan | `ro.opengles.version=196609`（3.1）、`ro.hardware.egl=angle`、`ro.hardware.vulkan=ranchu` |
| 画面 | `screencap` 得到 720×1080 帧，壁纸与状态栏正常上屏 |

日志与截图位于 `.artifacts/whp-run5/`、`.artifacts/whp-run6/`。

### GPU 读回探针

`tools/m1/guest-gpu-probe` 用 Android NDK `28.2.13676358` 交叉编译，产物补齐到 512 字节对齐后作为只读磁盘挂在 `00:15.0`（`vdc`）。客机内复制到 `/data/local/tmp` 再执行，读回结果：

| 探针 | 结果 |
|---|---|
| `vulkan` | `Vulkan device=Virtio-GPU GFXStream (Intel(R) Arc(TM) B390 GPU) vendor=0x8086 device=0xb080 type=1 api=1.4.313` → `VULKAN=PASS` |
| `gles` | `GLES renderer=ANGLE (Intel, Vulkan 1.4.313 (Virtio-GPU GFXStream (Intel(R) Arc(TM) B390 GPU) (0x0000B080)), Intel-26.0.99) version=OpenGL ES 3.2` → `GLES=PASS` |

运行 `whp-run11`：启动 31.40 秒，console、停机、VMM 退出码均为 0，`valid=true`。探针确证 4 KiB `vkCmdFillBuffer` 读回与 GLES 像素校验都在宿主 Arc B390 上完成，而不是软件实现。

最终镜像 `73cd14d3…` 重新组装后在 `whp-final` 复验：启动 28.48 秒，`VULKAN=PASS`、`GLES=PASS`、`cpufreq` 为空、指纹 `OpenWSA/openwsa_x86_64/...`、`desktop`、`enforcing`、内核版本一致，三个退出码均为 0。

探测盘首次挂载时出现过启动停在 `system_server` 的情况，原因是重复导出时沿用了已被启动过的持久盘；重新执行一次 `assemble_cvd` 得到干净的 `userdata` 后即正常。

## 本轮修掉的问题

1. **sync 并发过高触发 429**：默认并发改为 4，可用 `OPENWSA_REPO_JOBS` 调整。
2. **nsjail 无法建立 mount namespace**：Ubuntu 24.04 的 `kernel.apparmor_restrict_unprivileged_userns=1` 使 `builder` 建不了 mount namespace。表现为每条编译都打印 `Build sandboxing disabled due to nsjail error`，并在 Trusty 的 `trusty_security_vm_x86_64.elf` 上以 `mount('/', '/', MS_REC|MS_PRIVATE): Permission denied` 失败。设为 0 后恢复沙箱执行。
3. **硬停机留下 0 字节中间产物**：`out/` 下有 30 个 0 字节 `.o`、3 个 `.a`、1 个 `.so`，ninja 视为最新，随后在无关模块上以 `undefined symbol` 失败（先报 AIDL 的 `BnInterceptor`，再报 perfetto 符号）。续跑脚本已自动清理。
4. **ccache 环境不一致导致重建**：preflight 未开 `OPENWSA_CCACHE` 而 build 开了，Soong 见到 `CC_WRAPPER` 从空变为 `/usr/bin/ccache` 就重建构建图。改为两条命令共用同一环境。
5. **`verify-modules.py` 读不到 Android 17 的 DLKM**：Android 17 把 `system_dlkm` 与 `vendor_dlkm` 直接建成 EROFS 镜像，产物目录只剩 `modules.load` 与 `build.prop`，`.ko` 全在镜像里。脚本改为目录无模块时回退读 `installed-files-<partition>.txt`，并允许第一阶段 ramdisk 携带 GKI 模块。
6. **`dummy-cpufreq.ko` 被装进 `vendor_dlkm`**：验收中发现客机自动加载它，注册出 `policy0/policy1`（`scaling_driver=dummy`），Android 会按 1–2 两个假频率计算 capacity，正是 [ADR-0011](../adr/0011-guest-cpufreq-idle.md) 要避免的情况。`BoardConfig.mk` 增加 `BOARD_VENDOR_KERNEL_MODULES` 过滤，`verify-modules.py` 同步拒绝它出现在任何分区，并补两个单测。

`image/tests` 现为 12 个用例，全部通过；`shellcheck -x` 对三个脚本无告警；Windows 侧 `cargo fmt`、`cargo clippy --workspace --all-targets -D warnings`、`cargo test --workspace`（12 个测试）均通过。

## 成本

构建期间实例因余额耗尽停机一次：公网当时是固定带宽 100 Mbps（约 20 元/小时）。约定已写进仓库根目录 [AGENTS.md](../../AGENTS.md)：开高带宽前先确认降档通道可用、传输结束立刻降档、任务收尾必须包含降档。降档与开关机由 [`tools/cloud/ecs-bandwidth.py`](../../tools/cloud/ecs-bandwidth.py) 执行，凭据走本机 `~/.aliyun/ak.json` 或实例 RAM 角色。

本轮结束时实例已停机，数据盘保留（源码、`out/`、ccache 均在）。

## 剩余项

- Digitalis 已改为源码集成并在 2026-12-02 完成构建（上游预编译包在 Android 17 上不可用），见 [Digitalis 接入记录](2026-12-02-digitalis-integration.md)。ARM64-only APK 的翻译执行仍待在 WHP 上验收。
- 平台 NFC 栈（`com.android.nfcservices` APEX、`com.android.nfc_extras`）与 `cuttlefish_overlay_nfc` RRO 仍在镜像里，属 AOSP 侧组件，去掉需要在 AOSP 侧改模块列表。
- 客机桌面代理预编译包（`--agent`）仍未提供，属 M3 工作；`preflight` 会以提示形式报告其缺失。
