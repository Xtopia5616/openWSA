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
| 7 | 区域设置 | **部分通过**。`persist.sys.timezone=Asia/Shanghai`；语言没有生效：`logcat` 里 `W OpenWSA: region apply failed: java.lang.reflect.InvocationTargetException` 出现三次后放弃，`settings get system system_locales` 为 `null`，`persist.sys.locale` 为空 |
| 8 | 锁屏与休眠 | **通过**。`logcat` 里 `ShellDesktopMode … keyguardLocked=false`，`dumpsys window` 抓到 `mKeyguardOccluded=false`；`stay_on_while_plugged_in=1`、`screen_off_timeout=1800000`；截图里没有锁屏 |
| 9 | 语言包 | **部分通过**。`ro.product.locale=en-US`；宿主为中文时界面仍是英文，原因同第 7 项 |
| 10 | 摄像头视频流（客机侧） | **失败**。`am broadcast … CAMERA_STREAM … source test` 返回 `v4l2_open:v4l2 open /dev/video10 640x480 failed errno=13`（EACCES） |
| 11 | 现有回归 | **部分通过**。冷启动 20.68 s（compact 432×960@192，与 dist7 的 19.2 s 同量级）；`openwsa status` 为 `ime_ready=true`、`accessibility=true`、`notification=true`、`native_bridge=libberberis_arm64.so`、`display_count=3`；SAF 与 Digitalis ARM64 探针这轮没有重跑 |
| 12 | 补丁与构建 | **通过**（构建期）：`applied-patches.txt` 记录 `9b92f649…`，`source-manifest.xml` 无 `-dirty` |
| 13 | microG 安装 | **通过**。`codePath=/system_ext/priv-app/GmsCore`、`versionName=0.3.18.252432`、`primaryCpuAbi=x86_64`、`privateFlags` 含 `PRIVILEGED`/`SYSTEM_EXT`；`INSTALL_LOCATION_PROVIDER` 与 `FAKE_PACKAGE_SIGNATURE` 均 `granted=true`；FakeStore 在 `/system_ext/priv-app/FakeStore` |
| 14 | 签名伪造只对 microG 生效 | **通过**。`tools/dev/sig-probe` 实测：`com.google.android.gms` 与 `com.android.vending` 的 `signatures` 都是 `f0fd6c5b…`（=包内 `fake-signature`），`signingInfo` 仍是 microG 证书 `9bd06727…`；探针自己声明了同样的元数据与权限，但 `sig == signer`（真实调试证书），没有被伪造 |
| 15 | microG 自检 | **未完成**。宿主侧抓窗口失败（见下），没有读到自检页 |
| 16 | 定位提供程序 | **部分通过**。`dumpsys location` 里 network 与 fused 提供程序都绑定到 `com.google.android.gms`（`org.microg.gms.location.provider.*`）；`openwsa location` 下发后代理没有在 20 秒内回报，未确认客机侧读到坐标 |
| 17 | 空闲 CPU 与工作集 | **未达标**。见下 |
| 18 | 联网验证 | **部分通过**。`captive_portal_http_url=http://connect.rom.miui.com/generate_204`、`https_url=https://connect.rom.miui.com/generate_204`、`fallback_url=http://connectivitycheck.platform.hicloud.com/generate_204`。本次启动器没有 `--net`，没有真实网络，`VALIDATED` 无法核对；`connectivity probes set` 只在首启写一次，这次是第三次启动，日志里没有这行属于预期 |
| 19 | 强制可调整大小 | **部分通过**。`force_resizable_activities=1`；拖拽缩放没有做（见下） |
| 20 | 不熄屏修正 | **通过**。`stay_on_while_plugged_in=1` |

## 失败项与根因

### 1. 区域语言（第 7、9 项）

时区生效、语言没生效。代理的三次尝试都在 `LocaleManager.setSystemLocales(LocaleList)` 的反射调用里抛
`InvocationTargetException`，日志只打了异常类型，没有打 `getCause()`，所以框架侧的真实原因还没定住。已排除的：

- `CHANGE_CONFIGURATION`、`SET_TIME_ZONE` 两项特权权限在 `dumpsys package org.openwsa.agent` 里都是 `granted=true`，白名单没有问题；
- 白名单里也有这两项，`system_server` 没有报未列入白名单的权限。

下一步：在 `Provisioner.applyRegionOnce` 的 `catch` 里打出 `e.getCause()`（或改成 `Log.w(TAG, "…", e)`），再用同样方法重跑一次就能定位是 `IllegalArgumentException`（语言不在系统支持列表）还是 `SecurityException`。改动只涉及代理 APK，可以本地重编、平台密钥签名后 `pm install -r` 覆盖验证，不必重编镜像。

### 2. 摄像头视频流（第 10 项）

`CameraTestReceiver` 起来了，失败在 JNI 打开节点：

```text
v4l2_open:v4l2 open /dev/video10 640x480 failed errno=13
```

`errno=13` 是 EACCES，节点本身在（第 4 项通过）。代理进程的 `Groups: 1079 3003 9997 20039 50039` 里没有 `camera`（1006）：Android 9 之后 `CAMERA` 权限不再给进程加 `camera` 组，`/dev/video10` 的 `system:camera 0660` 因此打不开。这正是第四批记录里“写节点要改由厂商辅助进程完成”的退路，SELinux 那条 `allow … video_device` 也已经被 `neverallow` 拿掉。`logcat` 里 `avc: denied` 为 0，所以这次是 DAC 而不是 SEAndroid。

结论：客机侧视频流在当前设计下不可用，要恢复必须引入一个属于 `camera` 组的厂商辅助进程（或改节点权限），两者都改镜像。

### 3. 新增显示窗口全黑（第 6 项）

`display add` 之后客机侧一切正常（新增显示 desktop-first、`Settings` 在 display 3 上 `Displayed`、没有再触发 `canHostTasks=false` 回退），但该显示对应的 crosvm 窗口整幅全黑，连续两次截图一致；同一时刻 display 0 的窗口正常显示桌面且状态栏出现两条（两个显示的内容叠在一起）。看起来是 gfxstream 在运行期新增 scanout 的呈现没有接上，需要单独在 GPU 路径上查，与第四批的窗口管理改动无关。

### 4. 空闲 CPU 与工作集（第 17 项）

同一实例上测得（16 逻辑核，2 vCPU / 3072 MiB 客机，compact 显示，gfxstream）：

| 场景 | 整机 CPU | crosvm 工作集合计 |
|---|---|---|
| 三显示（含新增的 480×800）空闲 60 s | 5.99% | 3.48 GiB |
| 移除新增显示后空闲 45 s | 5.73% | 3.31 GiB |
| 再 `force-stop com.google.android.gms` 后 30 s | 5.64% | — |

主 crosvm 进程工作集 2,568 MiB。第 17 项的目标是空闲 ≤ 1% 与 ≤ 2 GB，两项都超；但这组数字与 M0 的 0.45% 不可直接比较：M0 是 2D 呈现、单显示，这次是 gfxstream、desktop 模式、双显示，且 `stay_on_while_plugged_in=1` 让屏幕常亮。去掉额外显示和停掉 GmsCore 都没有明显下降，说明大头更像 gfxstream 的持续呈现，而不是 microG。要按第五批清单的口径给出结论，需要 `--no-microg` 构建同源代码做对照，并用同一显示配置复测；这轮没有做。

## 未完成项

- **第 15 项 microG 自检页**：验收用的窗口抓取在 23:34 之后开始超时，`openwsa launch com.google.android.gms --display 0` 也被 `java.lang.RuntimeException: Failure from system` 拒绝，没有拿到自检页截图。microG 侧的客观证据（签名伪造、定位提供程序绑定、权限授予）已经单独取到，见第 13、14、16 项。
- **第 19 项的拖拽缩放**：只核对了 `force_resizable_activities=1`，没有做窗口拖拽。
- **第 11 项的 SAF、`openwsa location` 生效、Digitalis ARM64 探针**：这轮没有重跑；`location` 下发后代理 20 秒内没有回报，需要重试。
- **第 18 项的 `VALIDATED`**：启动器没有 `--net`，没有可用网络。

## 验收工具与流程

这轮为了在客机里跑命令，补了三处宿主侧能力，都已提交：

1. **`openwsa run --debug-shell`**：把 virtio-console num=6（客机 `/dev/hvc5`）开成命名管道，路径写进 `last-state.env` 的 `shell_pipe`。客机里 `su 0 sh -c 'setsid sh -c "exec sh </dev/hvc5 >/dev/hvc5 2>&1"' </dev/null` 挂上 shell 后，宿主可以用 `tools/m0/console.py pipeshell` 走一条不经 8250 的可靠通道。
2. **`openwsa run --console-script <文件>`**：启动完成后把追加到该文件的行写进 ttyS0（每条间隔 1.2 秒），输出落在 `console-input.log`。这是本轮实际使用的客机命令通道。
3. **`--no-boot-probe` 语义收紧**：跳过探测时启动器不再占用 ttyS0，把串口让给外部控制台。

`tools/m0/console.py` 的 `run` 也改了：命令与结束标记合并成一行发送，没看到开始标记就整行重发，结束标记缺失时短重发；串口读取线程退出或读到 EOF 时打印原因。8250 的输入侧没有流控，按原来的“命令一行、结束标记一行”写，标记经常整行丢，只能等超时。

新增 `tools/dev/sig-probe/`：一个只依赖公开 API 的探针 APK，打印 microG 包与自身的 `PackageInfo.signatures`、`signingInfo` 与 `fake-signature` 元数据的 SHA-256，用来核对第 14 项。装机走 `openwsa install`，结果从 `logcat -s OpenWSASig` 取。

另外记录两个与本轮改动无关的现象：`droid.bluetooth` 一直在 `SIGABRT` 重启（上一版镜像同样如此，`lead-accept4` 的 logcat 里有 890 行），`/sys/module/v4l2loopback/parameters/card_label` 这个参数在 0.12.7 里不存在（命令行传了，模块忽略，只影响卡片名）。

## 后续动作

1. 代理 `Provisioner.applyRegionOnce` 打出 `getCause()`，本地重编代理、平台密钥重签后覆盖安装，定位并修掉语言设置失败。
2. 摄像头视频流：已选定按节点权限方案处理（`ueventd.rc` 把 `/dev/video10` 放开到 0666，SELinux neverallow 豁免仍是写入门），随下一次镜像改动生效，见[摄像头视频流的 SELinux 方案](2026-12-03-camera-stream-selinux.md)；厂商辅助进程持写端留在后续加固。
3. 单独立项查 gfxstream 运行期新增 scanout 全黑的问题。
4. 用 `--no-microg` 构建同源代码，在相同显示配置下复测空闲 CPU 与工作集，给第 17 项一个可比结论。
5. 宿主窗口抓取在长时间运行后会超时（与客机无关的宿主侧问题），做 UI 验收时改用更稳的方式，或把抓图放到一次性进程里重试。
