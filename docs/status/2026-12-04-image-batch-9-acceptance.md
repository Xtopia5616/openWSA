# 2026-12-04 第九批镜像 WHP 验收

本记录是[会话 2](2026-12-04-remaining-build-plan.md)构建出的第九批镜像在参考机 WHP 上的启动验收：摄像头 DAC 返工、蓝牙默认关闭两项行为判据，以及修好 DAC 之后才露出来的摄像头 SELinux 问题。第八批的验收见[第八批验收](2026-12-04-image-batch-8-acceptance.md)。

## 环境与产物

| 事项 | 值 |
|---|---|
| 镜像 | `.artifacts/image-batch9/openwsa_x86_64-img-builder.zip`（`5da4bbfe…`，1,156,366,736 B） |
| host 包 | 同批 `cvd-host_package.tar.gz`（`3e648383…`，898,834,436 B） |
| 校验 | `sha256sum -c` 四项全过：zip、host 包、`source-manifest.xml`、`applied-patches.txt` |
| 组装 | WSL Debian 里 `assemble_cvd --cpus=2 --memory_mb=3072 --gpu_mode=gfxstream_guest_angle --noresume`，再由 `image/prepare-whp.py` 导出到 `.artifacts/whp-batch9*`（每个 16.2 GB） |
| 启动 | 首轮 `openwsa run --media .artifacts\whp-batch9 --keep-running --logcat --display compact` 量启动；之后用 `--no-boot-probe` 把 ttyS0 交给 `tools/m0/console.py`，走 `netshell` 的 TCP 通道 |
| 证据 | `.artifacts/accept-b9/`（`probe-all.out`、`enforcing5.out`、`shot-home.png`、`desktop-idle.png`、`shot-camera-enforcing.png`、各轮 `logs*/`） |

导出盘每次都是全新 `userdata`，蓝牙判据取 `whp-batch9c` 首启那一轮。`cmdline.txt` 仍带 `v4l2loopback.exclusive_caps=1 v4l2loopback.video_nr=10`，没有 `card_label`。

## 结论

| 检查 | 结果 | 证据 |
|---|---|---|
| 启动 | **通过**。`sys.boot_completed=1`；首测 47.67 s 是宿主负载偏高的离群值，安静后同一镜像三轮全新 userdata 复测为 **28.87 / 29.30 / 26.81 s** | `boot-metrics.txt` |
| 默认语区 | **通过**。`system_locales=zh-CN`，首启桌面为中文（“图库”“microG …”） | `shot-home.png`；`ro.product.locale` 仍是镜像默认 `en-US` |
| 宿主代理默认不同步 | **通过**。`settings get global http_proxy` = `:0` | `probe-all.out` |
| 联网 | **部分通过**。`eth0` 为 `ETHERNET`、`NOT_METERED&INTERNET&NOT_RESTRICTED&TRUSTED…`，DNS 与 HTTP 出网可用；Google 的 204 探测在当前 DNS 下解析到被污染地址而失败，能力里没有 `VALIDATED` | `dumpsys connectivity`、`NetworkMonitor/100` |
| 音频输出设备 | **通过**（设备存在）。`Devices: speaker(2)` | 播放与录音未实测 |
| microG 签名伪造 | **通过**。`com.google.android.gms`、`com.android.vending` 的 `legacy`/`signing`/`fake` 同为 `f0fd6c5b…`；探针自身 `723666…` 未被伪造 | `probe-sig.script` 经 TCP 通道安装、`logcat -s OpenWSASig` |
| 摄像头 DAC | **通过**。`/dev/video10` 为 `crw-rw-rw- system camera`，`/vendor/etc/ueventd.rc` 带 `/dev/video10 0666 system camera`，`/dev/hvc2` 仍是 `0660 system logd` | `probe-all.out` |
| 摄像头写入 | **未通过**。permissive 下 `camera stream start: ok`；`setenforce 1` 后 `v4l2 open /dev/video10 640x480 failed errno=13` | 见下 |
| 蓝牙不再崩溃 | **通过**。新建 userdata 首启 `bluetooth_on=0`，`State: OFF`、`Bluetooth never enabled!`、`Bluetooth crashed 0 times`；711 s 内无 `droid.bluetooth` 标签、无 `am_crash`、无 `Can't start HAL`、无 `SIGABRT`（通道里 `grep -c droid.bluetooth` 的 2 条是 `com.android.bluetooth` 包名行，不是 tag） | `probe-all.out`、`logs3/logcat.log` |
| NFC 清理 | **不在本轮范围**。`com.android.nfcservices.apex`、`com.android.nfc`、`com.android.nfc.cuttlefish.overlay` 仍在 | `probe-all.out` |
| 空闲 CPU | **2.25%**（宿主侧本实例进程树 60 s 采样：2.7 CPU 秒；折合单核 4.5%） | 第八批 2.19%，口径相同 |

## 未通过：摄像头写入被 MLS 的 chr_file 写约束挡住

DAC 这一层已经修好：节点是 `0666`，Cuttlefish 的 `/dev/hvc2` 也没被连累。但镜像默认是 **Enforcing**（开机 `enforcing=1 old_enforcing=0`），在这个状态下写不进去：

```text
console:/ # getenforce
Enforcing
console:/ # am broadcast -a org.openwsa.agent.CAMERA_STREAM \
    -n org.openwsa.agent/.CameraTestReceiver --es op start \
    --ei width 640 --ei height 480 --es source test
Broadcast completed: result=0, data="v4l2_open:v4l2 open /dev/video10 640x480 failed errno=13"
```

同一时刻的 AVC：

```text
avc: denied { write } for comm="g.openwsa.agent" name="video10" dev="tmpfs" ino=1226
  scontext=u:r:openwsa_agent:s0:c39,c256,c512,c768 tcontext=u:object_r:video_device:s0
  tclass=chr_file permissive=0 app=org.openwsa.agent
```

不是规则没编进镜像。把 `super.img` 的 `system_ext_a` 解出来挂上，`system_ext_sepolicy.cil` 里两条都在：

```text
(typeattributeset openwsa_camera_writer_domain (openwsa_agent))
(allow openwsa_agent video_device (chr_file (ioctl read write getattr lock append map open watch watch_reads)))
```

挡住它的是 MLS 的 chr_file 写约束（`system_a` 的 `system/etc/selinux/plat_sepolicy.cil`）：

```text
(mlsconstrain (chr_file (write setattr append unlink link rename))
  (or (or (or (or (eq t2 app_data_file_type) (eq t2 appdomain_tmpfs)) (eq l1 l2))
    (eq t1 mlstrustedsubject)) (eq t2 mlstrustedobject)))
```

代理是平台应用，zygote 给它的级别是 `s0:c39,c256,c512,c768`，`/dev/video10` 是 `s0`，`eq l1 l2` 不成立；allow 再多也过不了这一关。第八批只走到 `errno=13` 的 DAC 那一层就停了，本轮修好 DAC 后才露出这一层。

AOSP 给同一个 neverallow 开的口子就在 `device_as_webcam.te` 里，它把域声明成 `mlstrustedsubject`，正好命中约束里的 `(eq t1 mlstrustedsubject)`：

```text
type device_as_webcam, domain, coredomain, mlstrustedsubject;
allow device_as_webcam video_device:chr_file rw_file_perms;
```

改法有两条：

1. 照 AOSP 的做法，在 `guest/agent/integration/sepolicy/openwsa_agent.te` 的类型声明上加 `mlstrustedsubject`。改动小，和 neverallow 豁免是同一个先例；代价是这个域整体绕过 MLS 级别约束，实际能碰什么仍由 allow 规则限定。注意这个属性同时会把域从 `app.te` 里 appdomain 的 `app_data_file` 通用规则中减掉，代理自己的数据目录要补回来（`device_as_webcam` 也是这么做的）。
2. 把写节点挪进独立服务域：init 拉起的小服务负责写帧，代理通过 binder/socket 送帧。安全面最小，但要多一个组件和一层 IPC。

建议先走 1，把 2 留给摄像头方案 2 那一轮评估。

2026-12-04 已按方案 1 改完：`openwsa_agent.te` 的类型声明加上 `mlstrustedsubject`，并把被减掉的 `app_data_file` 目录/文件创建权限补回；`image/aosp17.sh preflight` 增加“暂存策略缺 `mlstrustedsubject` 或缺写 allow 就失败”的断言，`image/tests` 增加对应用例。待下一轮构建验证。

## 顺带发现

- **GCE 把蓝牙当开机依赖**。`def_bluetooth_on=false` 让适配器保持关闭，GCE 的检查从开机约 67 s 起记 `VIRTUAL_DEVICE_BOOT_PENDING: Bluetooth`，第 10 次后记 `VIRTUAL_DEVICE_BOOT_FAILED: Dependencies not ready after 10 checks: Bluetooth`，`GceBluetoothChecker` 仍每约 5 s 记一次 `Bluetooth disabled with name: OpenWSA x86_64`（711 s 内 145 条）。对直接 crosvm 启动只影响 GCE 自己的上报；将来若改用 Cuttlefish 的 `cvd` 托管，它的 boot status 会一直是 failed，届时要么让 GCE 跳过蓝牙检查，要么给它一个“已关闭”的答复。
- **permissive 会掩盖 SELinux 判据**。`netshell` 引导命令里先 `setenforce 0`，所以通道里的 `camera stream start: ok` 只证明 DAC 与 IPC 通了；AVC 在 permissive 下仍以 `permissive=1` 记下来，正好是这次定位问题的入口。凡是与 SELinux 相关的验收项，都要在通道里 `setenforce 1` 再测一次。
- **ttyS0 管道只服务一个客户端，且要早连**。`--no-boot-probe` 之后如果隔太久（本轮有一次隔了 35 分钟）才让 `console.py` 连，串口输出已把管道写满，`con.send` 直接阻塞；重启实例、启动后 20 s 内连上就正常。
- **`ime_ready` 一直是 false**。13 分钟时 `openwsa status` 仍报 `ime_ready:false`（`accessibility`、`notification` 都是 true），但 `openwsa ime` 返回成功。代码里这个位只在 `ImeService.onCreate()` 置 true（`guest/agent/src/org/openwsa/agent/ImeService.java:22`），false 只说明输入法服务还没被创建；本轮没有让任何文本框取得焦点，不能按回归处理。`openwsa ime` 的成功只代表宿主侧把文本投递进了队列，不等于上屏。下一轮补一次“聚焦输入框 → `ime_ready` 变 true → 文本真的出现在光标处”的实测。
- **冷启动 47.67 s 是离群值**。首测之后在安静宿主上用同一镜像、全新 userdata 连测三轮，`boot_seconds` 为 28.87 / 29.30 / 26.81 s，与第八批的 31.0 s 同量级。首测那轮同时在做 WSL 导出与磁盘写入，慢的 16 s 来自宿主负载，不是镜像回归。

## 下一步

- 摄像头写入的 `mlstrustedsubject` 改动随下一轮构建生效；判据是 `setenforce 1` 下 `CAMERA_STREAM … --es source test` 返回 `ok`，且 `dmesg` 无 `avc: denied … video10`。
- NFC 清理仍按[排期](2026-12-04-remaining-build-plan.md)留在会话 2/3。
- 补一次 IME 聚焦实测：文本框取得焦点后 `ime_ready` 应变 true，`openwsa ime` 的文本要真的上屏。
