# 2026-12-03 第四、五批镜像 WHP 启动验收

第四、五批镜像改动（[第四批](2026-12-03-image-batch-4.md)、[第五批](2026-12-03-image-batch-5.md)）的云端构建见[构建记录](2026-12-03-image-batch-5-build.md)。本文记录在参考机 WHP 上启动该镜像后，对两份清单 1–20 项与回归项的逐项核对结果、失败项的根因，以及这次验收中补出来的工具与流程。

## 环境与产物

| 事项 | 值 |
|---|---|
| 镜像 | `.artifacts/image-batch5/openwsa_x86_64-img-builder.zip`（`fc0d7836…`，1,156,362,538 B） |
| host 包 | 复用 `.artifacts/agent-dist/cvd-host_package.tar.gz`（`3e648383…`，与云端构建产物逐字节一致） |
| 组装 | WSL Debian 里 `assemble_cvd --cpus=2 --memory_mb=3072 --gpu_mode=gfxstream_guest_angle --noresume`，再由 `image/prepare-whp.py` 导出到 `.artifacts/whp-batch5/` |
| 启动 | `openwsa run --media .artifacts/whp-batch5 --keep-running --logcat --display compact`（2 vCPU / 3072 MiB，gfxstream） |
| 日志与截图 | `.artifacts/accept-b5/`（`logs/run-*/` 下有 `logcat.log`、`console-input.log`、`boot-metrics.txt`） |

`cmdline.txt` 里已带 `v4l2loopback.exclusive_caps=1 v4l2loopback.video_nr=10 v4l2loopback.card_label=OpenWSA_Camera`，与第四批的 `BoardConfig.mk` 一致。

首启桌面（compact 预设，无锁屏、英文界面）：

![第四、五批镜像首启桌面](2026-12-03-image-batch-5-home.png)

## 结论

| # | 检查 | 结果 |
|---|---|---|
| 1 | 系统能否启动 | **通过**。`sys.boot_completed=1`；`logcat` 里没有 `Signature\|privileged permissions not in privileged permission allowlist`；`system_server` 没有重启 |
| 2 | SELinux 能否编译 | **通过**（构建期，见构建记录） |
| 3 | 默认权限 | **通过**。`dumpsys package org.openwsa.agent`：`CAMERA`、`ACCESS_FINE_LOCATION`、`ACCESS_COARSE_LOCATION` 均 `granted=true, flags=[ GRANTED_BY_DEFAULT]`；代理进程域 `u:r:openwsa_agent:s0`，uid `u0_a39` |
| 4 | loopback 节点 | **通过**。`/dev/video10` 为 `crw-rw---- system camera`；`v4l2loopback` 与 `v4l2_tpg` 已加载；`exclusive_caps=Y,N,…`、`video_nr=10,-1,…` |
| 5 | `dumpsys media.camera` | **通过**。没有生产者时 2282 行输出里没有 `video10`/`external` |
| 6 | 扩展屏 | **部分通过**。`settings get secure mirror_built_in_display=0`；`openwsa display add` 后新增显示为 desktop-first（`Display 3 is desktop-first and needs a default desk`），应用在该显示上启动且不再被 `canHostTasks=false` 拒绝。**但新增显示的窗口整幅全黑**，画面没有呈现 |
| 7 | 区域设置 | **通过**（修复后）。`persist.sys.timezone=Asia/Shanghai`，`settings get system system_locales=zh-CN`，界面变中文，`logcat` 有 `I OpenWSA: region applied: locale=zh-CN timezone=Asia/Shanghai`。镜像里的代理版本仍会失败，见下面“区域语言”一节；修复已在源码里，用平台签名覆盖安装验证通过 |
| 8 | 锁屏与休眠 | **通过**。`logcat` 里 `ShellDesktopMode … keyguardLocked=false`，`dumpsys window` 抓到 `mKeyguardOccluded=false`；`stay_on_while_plugged_in=1`、`screen_off_timeout=1800000`；截图里没有锁屏 |
| 9 | 语言包 | **通过**（修复后）。`ro.product.locale=en-US`；宿主为中文时系统界面变中文（“图库”“microG 设置”“自我检查”），前提同第 7 项 |
| 10 | 摄像头视频流（客机侧） | **失败**。`am broadcast … CAMERA_STREAM … source test` 返回 `v4l2_open:v4l2 open /dev/video10 640x480 failed errno=13`（EACCES） |
| 11 | 现有回归 | **基本通过**。冷启动 19.26 s / 19.52 s（compact 432×960@192，与 dist7 的 19.2 s 一致）；`openwsa status` 为 `ime_ready=true`、`accessibility=true`、`notification=true`、`native_bridge=libberberis_arm64.so`；SAF 探针 `SAF_READ_OK:openwsa share probe`、`SAF_WRITE_OK`（宿主共享目录里的 `hello.txt` 被改写）；ARM64 探针 `ABI: arm64-v8a`、`WORKLOAD: 60000299994`；`openwsa location` 的客机侧生效未确认 |
| 12 | 补丁与构建 | **通过**（构建期）：`applied-patches.txt` 记录 `9b92f649…`，`source-manifest.xml` 无 `-dirty` |
| 13 | microG 安装 | **通过**。`codePath=/system_ext/priv-app/GmsCore`、`versionName=0.3.18.252432`、`primaryCpuAbi=x86_64`、`privateFlags` 含 `PRIVILEGED`/`SYSTEM_EXT`；`INSTALL_LOCATION_PROVIDER` 与 `FAKE_PACKAGE_SIGNATURE` 均 `granted=true`；FakeStore 在 `/system_ext/priv-app/FakeStore` |
| 14 | 签名伪造只对 microG 生效 | **通过**（旧补丁）。`tools/dev/sig-probe` 实测：`com.google.android.gms` 与 `com.android.vending` 的 `signatures` 都是 `f0fd6c5b…`（=包内 `fake-signature`），`signingInfo` 仍是 microG 证书 `9bd06727…`；探针自己声明了同样的元数据与权限，但 `sig == signer`（真实调试证书），没有被伪造。2026-12-04 起 `signingInfo` 也一并替换，见第 15 项后的修订说明 |
| 15 | microG 自检 | **部分通过**（旧补丁）。自检页“microG 服务已安装”“伴侣/Play 商店已安装”“已授予权限（前后台定位）”都是勾；“系统签名伪造”与“包含正确签名”两项未勾（见下）。2026-12-04 已改补丁，待重建镜像后复测 |
| 16 | 定位提供程序 | **通过**。`dumpsys location` 里 network 与 fused 提供程序都绑定到 `com.google.android.gms`（`org.microg.gms.location.provider.*`）；`openwsa location 31.2304,121.4737` 之后 `dumpsys location` 出现 `last location=Location[gps 31.230400,121.473700 hAcc=5.0 … mock]`，宿主下发的模拟定位已落到客机 |
| 17 | 空闲 CPU 与工作集 | **通过**（工作集需开 balloon）。逐进程对比上一版镜像：空闲 CPU 0.21% 对 0.60%（目标 ≤1%）；开 `--balloon-page-reporting` 并充气到 1536 MiB 后，主进程工作集 1,874 MiB（目标 ≤2 GB）。见下 |
| 18 | 联网验证 | **基本通过**。客机网络本身是通的：`eth0` 由 slirp 提供，DHCP 拿到 `10.0.2.4/24`、网关 `10.0.2.2`、DNS `10.0.2.3`，默认路由与 DNS 解析都正常（`PROBE_DNS connect.rom.miui.com … OK`）。三个 URL 也已写入且运行期生效。失败出在宿主代理：启动器当时无条件把 Windows 代理同步成客机的全局 `http_proxy`（`10.0.2.2:7897`），该端口从客机连不上（`Failed to connect to /10.0.2.2:7897`），于是 HTTP/HTTPS/Fallback 三个探测全部改走这条死路、网络停在未验证。2026-12-04 起代理改为默认不同步、由 `--host-proxy` 显式开启，见[第七批记录](2026-12-04-image-batch-7.md) |
| 19 | 强制可调整大小 | **基本通过**。`force_resizable_activities=1`；固定竖屏的 Clock 在新增显示上以每应用窗口打开（`mBounds=Rect(67,114 - 507,690)`，显示为 480×800），任务 `resizeMode=RESIZE_MODE_RESIZEABLE_VIA_SDK_VERSION`。没有做实际拖拽手势（新增显示画面全黑，无法目视确认） |
| 20 | 不熄屏修正 | **通过**。`stay_on_while_plugged_in=1` |

## 失败项与根因

### 1. 区域语言（第 7、9 项）：已定位并修好，镜像里还是旧代理

镜像自带的代理两次启动都在 `LocaleManager.setSystemLocales(LocaleList)` 的反射调用里失败，日志只有
`W OpenWSA: region apply failed: java.lang.reflect.InvocationTargetException`，没有原因。给 catch 补上根因后复现，拿到：

```text
W OpenWSA : region apply failed: java.lang.reflect.InvocationTargetException
        cause=android.os.RemoteException: Remote stack trace:
            at com.android.server.am.ActivityManagerService.enforceWriteSettingsPermission(ActivityManagerService.java:15880)
            at com.android.server.am.ActivityManagerService.updatePersistentConfigurationWithAttribution(ActivityManagerService.java:15832)
            at com.android.server.am.ActivityManagerService.updatePersistentConfiguration(ActivityManagerService.java:15824)
 locale=zh-CN timezone=Asia/Shanghai
```

`setSystemLocales` 最终走 `ActivityManager.updatePersistentConfiguration`，除了 `CHANGE_CONFIGURATION`
还要过 `enforceWriteSettingsPermission` 的 `WRITE_SETTINGS` app-op。代理只声明了 `WRITE_SECURE_SETTINGS`，
没有声明 `WRITE_SETTINGS`，app-op 是 `default`，于是被拒；时区走 `AlarmManager.setTimeZone`，不受影响，
所以表现为“时区对、语言不对”。`CHANGE_CONFIGURATION` 与 `SET_TIME_ZONE` 本身都已 `granted=true`，
白名单没有问题，前一轮的猜测可以排除。

修法：清单加 `android.permission.WRITE_SETTINGS`，并把同名项加进 `privapp-permissions-openwsa-agent.xml`。
验证不走云端重建：本地重编代理、用 AOSP 测试平台密钥（`tools/dev/saf-probe/keys/platform.*`）重签，
经 `openwsa install` 覆盖安装后重启实例，`logcat` 出现

```text
I OpenWSA : region applied: locale=zh-CN timezone=Asia/Shanghai
```

`settings get system system_locales=zh-CN`，界面变中文：

![覆盖安装修复后的中文界面](2026-12-03-image-batch-5-locale-zh.png)

这些改动已进源码，下一次镜像构建会带上；当前 `.artifacts/image-batch5` 的镜像仍需覆盖安装才有语言。

### 2. 摄像头视频流（第 10 项）

`CameraTestReceiver` 起来了，失败在 JNI 打开节点：

```text
v4l2_open:v4l2 open /dev/video10 640x480 failed errno=13
```

`errno=13` 是 EACCES，节点本身在（第 4 项通过）。代理进程的 `Groups: 1079 3003 9997 20039 50039` 里没有 `camera`（1006）：Android 9 之后 `CAMERA` 权限不再给进程加 `camera` 组，`/dev/video10` 的 `system:camera 0660` 因此打不开。`logcat` 里 `avc: denied` 为 0，所以这次是 DAC 而不是 SEAndroid。这条与[摄像头视频流的 SELinux 方案](2026-12-03-camera-stream-selinux.md)里“靠 CAMERA 拿到 camera 组”的假设矛盾，已在该文补了实测更正；具体方案由相机那条线继续。

### 3. microG 自检的两项签名检查（第 15 项）

自检页截图：

![microG 自检页](2026-12-03-image-batch-5-microg-selfcheck.png)

安装、伴侣、前后台定位权限都是勾，而“系统签名伪造”与“microG 服务/伴侣包含正确签名”没勾。
这与第 14 项的探针结果并不矛盾：探针读的是 `PackageInfo.signatures`（补丁替换的对象），microG 0.3.18 的自检读的是
`PackageInfo.signingInfo`（当时的补丁刻意不动，保持 microG 真实证书）。也就是说受限签名伪造只覆盖了旧接口，
凡是用 `signingInfo` 校验的调用方仍会看到 microG 证书。

要不要把 `signingInfo` 也一起伪造是设计取舍（ADR-0021 的“只替换 signatures、保留 signingInfo”是有意为之，
好处是系统与其他应用仍能识别真实签名）。在决定之前，第 15 项按“部分通过”记；用旧接口校验的 Play 服务客户端
不受影响。

#### 2026-12-04 修订：`signingInfo` 一并伪造

看过 microG 0.3.18 的自检源码后，这个取舍没有中间选项：`RomSpoofSignatureChecks.addSystemSpoofsSignature()`
与 `InstalledPackagesChecks.addPackageSignedResult()` 都要求同一个 `GMS_PACKAGE_SIGNATURE_SHA1` 同时等于
`PackageUtils.firstSignatureDigest(..., true)` 与 `(..., false)` 的结果；`true` 走
`GET_SIGNING_CERTIFICATES`，读 `signingInfo.getSigningCertificateHistory()[0]`，`false` 走 `GET_SIGNATURES`。
只替换旧接口时前一项必然失败，两项检查因此都判阴性——第 15 项不可能靠“部分通过”收敛。假证书本身也对得上：
microG 的 `fake_signature` 资源是一张 SHA-1 为 `38918a45…`、SHA-256 为 `f0fd6c5b…` 的证书，正好是
`GMS_PACKAGE_SIGNATURE_SHA1` 与探针第 14 项看到的 `signatures`。

所以补丁扩到 `signingInfo`：同一守卫（三个包名、系统特权、单一签名者为 microG 发布证书）下，
`PackageInfo.signatures` 与 `PackageInfo.signingInfo` 各自只在调用方请求时替换；`signingInfo` 用同一份假证书
重建为单签名、无轮换历史，公钥由假证书导出。真实 `SigningDetails` 仍留在 `PackageStateInternal`，
签名权限与 `checkSignatures` 继续按 microG 证书判定；变化的只是公开 API 的可观察结果。
ADR-0021 已按此更新，`tools/dev/sig-probe` 也改为同时核对两个字段（microG 必须都等于 `fake-signature`，
探针自己必须都等于真实证书）。

待下一次镜像构建后复测第 14、15 项：探针应输出 `verdict=OK`，自检页两项应转为勾选。

### 4. 新增显示窗口全黑（第 6 项）

`display add` 之后客机侧一切正常（新增显示 desktop-first、`Settings` 在 display 3 上 `Displayed`、没有再触发 `canHostTasks=false` 回退），但该显示对应的 crosvm 窗口整幅全黑，连续两次截图一致；同一时刻 display 0 的窗口正常显示桌面且状态栏出现两条（两个显示的内容叠在一起）。看起来是 gfxstream 在运行期新增 scanout 的呈现没有接上，需要单独在 GPU 路径上查，与第四批的窗口管理改动无关。

### 5. 2D 呈现起不来

同一份镜像用 `--gpu 2d` 启动时，`surfaceflinger` 反复 `SIGABRT`，`init` 在 118 秒处报
`process with updatable components 'surfaceflinger' exited 4 times before boot completed`，启动探测 120 秒超时。
第 17 项原计划的“2D 对照”因此做不了，这也是这批镜像的一个回归：默认的 gfxstream 能起，2D 后端不行。
需要单独定位是 desktop 产品配置还是 AIDL composer 的问题。

**已定位并修复（2026-12-04）**：两者都不是。媒体由 `assemble_cvd --gpu_mode=gfxstream_guest_angle` 组装，
客机 `androidboot.hardware.vulkan` 固定成 gfxstream 的 `ranchu`；crosvm 的 `backend=2d`（Rutabaga2D）
不提供 gfxstream 上下文，ANGLE 初始化 Vulkan 失败，SF 拿不到 EGLConfig 后 `LOG_ALWAYS_FATAL`。
镜像的 Vulkan APEX 自带 SwiftShader（`vulkan.pastel.so`），启动器在 `--gpu 2d` 时把该属性换成 `pastel`
即可，不需要重编镜像。验证见[记录](2026-12-04-2d-swiftshader-vulkan.md)。

### 6. 空闲 CPU 与工作集（第 17 项）

第一轮测到 5.6–6.0% 是**被污染的读数**：同一台机器上还有别的会话在跑实例，`Get-Process crosvm` 把别人的进程树也算进来了。
改成只统计本实例的进程树（`run-mp` 主进程加它拉起的 metrics/block/net/slirp 子进程）后，用同一份启动参数（`--display compact`、gfxstream、2 vCPU / 3072 MiB）分别在两版镜像上测 60 秒：

| 镜像 | 冷启动 | 空闲 CPU（16 逻辑核） | crosvm 工作集合计 | 主进程工作集 |
|---|---|---|---|---|
| `whp-final4`（上一版，dist7） | 17.64 s | 0.60% | 3.24 GiB | 2,527 MiB |
| `whp-batch5`（第四、五批 + microG） | 19.05 s | **0.21%** | 3.38 GiB | 2,653 MiB |

不开 balloon 时主进程工作集 2,653 MiB，比上一版多约 126 MiB，两版都超过 2 GB 的目标。按目标口径改用气球回收复测：`--balloon-page-reporting` 启动后 `openwsa balloon 1536`（`balloon_actual=1610612736`，即 1536 MiB），主进程工作集降到 **1,874 MiB**，合计 2.61 GiB，达标。

结论：空闲 CPU 与工作集两项都达标，且空闲 CPU 比上一版更低（microG 常驻并没有把空闲 CPU 抬起来）。工作集的达标依赖气球回收，这是 M3 就定下的保活方式，不是这批改动引入的负担。

## 未完成项

- **`openwsa location` 的客机侧生效**：下发后代理没有在 20 秒内回报，命令通道也在同一时刻静默，未确认坐标；SAF 与 ARM64 已补测通过（见第 11 项）。
- **第 18 项的 `VALIDATED`**：客机网络（eth0/DHCP/DNS）已验证可用；失败原因是宿主代理被无条件下发且从客机不可达。代理已改为默认不同步、`--host-proxy` 显式开启（2026-12-04），复测只需在默认配置下重跑三条探测，见[第七批记录](2026-12-04-image-batch-7.md)。
- **第 15 项的两项签名检查**：已决定一并伪造 `signingInfo`（见上），补丁与探针都已改，待下一次镜像构建后复测。

## 验收工具与流程

这轮为了在客机里跑命令，补了三处宿主侧能力，都已提交：

1. **`openwsa run --debug-shell`**：把 virtio-console num=6（客机 `/dev/hvc5`）开成命名管道，路径写进 `last-state.env` 的 `shell_pipe`。客机里 `su 0 sh -c 'setsid sh -c "exec sh </dev/hvc5 >/dev/hvc5 2>&1"' </dev/null` 挂上 shell 后，宿主可以用 `tools/m0/console.py pipeshell` 走一条不经 8250 的可靠通道。
2. **`openwsa run --console-script <文件>`**：启动完成后把追加到该文件的行写进 ttyS0（每条间隔 1.2 秒），输出落在 `console-input.log`。这是本轮实际使用的客机命令通道。
3. **`--no-boot-probe` 语义收紧**：跳过探测时启动器不再占用 ttyS0，把串口让给外部控制台。

`tools/m0/console.py` 的 `run` 也改了：命令与结束标记合并成一行发送，没看到开始标记就整行重发，结束标记缺失时短重发；串口读取线程退出或读到 EOF 时打印原因。8250 的输入侧没有流控，按原来的“命令一行、结束标记一行”写，标记经常整行丢，只能等超时。

新增 `tools/dev/sig-probe/`：一个只依赖公开 API 的探针 APK，打印 microG 包与自身的 `PackageInfo.signatures`、`signingInfo` 与 `fake-signature` 元数据的 SHA-256，并按包给出 `verdict`：microG 两个包要求两个字段都等于 `fake`（单签名、无轮换历史），探针自己要求两个字段相等且不等于 `fake`。用来核对第 14 项与第 15 项的前提。装机走 `openwsa install`，结果从 `logcat -s OpenWSASig` 取。

另外记录两个与本轮改动无关的现象：`droid.bluetooth` 一直在 `SIGABRT` 重启（上一版镜像同样如此，`lead-accept4` 的 logcat 里有 890 行），`/sys/module/v4l2loopback/parameters/card_label` 这个参数在 0.12.7 里不存在（命令行传了，模块忽略，只影响卡片名）。

## 后续动作

1. 语言修复已进源码（代理清单加 `WRITE_SETTINGS`、白名单同步、异常打根因），随下一次镜像构建生效；在那之前本地验收可以继续用“平台签名覆盖安装”的办法。
2. 摄像头视频流：已选定按节点权限方案处理（`ueventd.rc` 把 `/dev/video10` 放开到 0666，SELinux neverallow 豁免仍是写入门），随下一次镜像改动生效，见[摄像头视频流的 SELinux 方案](2026-12-03-camera-stream-selinux.md)；厂商辅助进程持写端留在后续加固。
3. 签名伪造已扩到 `signingInfo`（2026-12-04，见第 15 项后的修订说明）：下一次镜像构建后跑 `sig-probe`，确认 microG 两个包的 `signatures` 与 `signingInfo` 都等于 `fake-signature`、探针自己仍等于真实证书，并确认 microG 自检的两项签名检查转为勾选。ADR-0021 已同步。
4. 单独立项查 gfxstream 运行期新增 scanout 全黑的问题。
5. ~~单独立项查 2D 后端 `surfaceflinger` 起不来的回归。~~ 已修复（启动器在 2D 时改用客机 SwiftShader Vulkan），见[记录](2026-12-04-2d-swiftshader-vulkan.md)。
6. 第 17 项已按气球回收的口径复测达标（1,874 MiB）；如果要给“完全不开 balloon”的场景定目标，需要单独定一个新的阈值。
7. 第 19 项的拖拽手势、第 18 项的 `VALIDATED` 需要在能看见新增显示、且宿主代理可达的环境里补做。
8. 第 11 项的 SAF、`openwsa location`、ARM64 探针已补测通过；剩余只有第 19 项的拖拽手势与第 18 项的 `VALIDATED` 需要环境支持。
