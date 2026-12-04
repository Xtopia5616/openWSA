# 2026-12-04 第八批镜像 WHP 验收

本记录是[第八批镜像](2026-12-04-image-batch-8.md)在参考机 WHP 上的启动验收：检查项、通过的部分、两处未通过及其证据，以及随本次验收一起改掉的构建期检查。前几批的验收见[第四、五批](2026-12-03-image-batch-5-acceptance.md)。

## 环境与产物

| 事项 | 值 |
|---|---|
| 镜像 | `.artifacts/image-batch8/openwsa_x86_64-img-builder.zip`（`1aa2848e…`，1,156,367,169 B） |
| host 包 | 同批 `cvd-host_package.tar.gz`（`3e648383…`，与云端产物逐字节一致） |
| 组装 | WSL Debian 里 `assemble_cvd --cpus=2 --memory_mb=3072 --gpu_mode=gfxstream_guest_angle --noresume`，`image/prepare-whp.py` 导出到 `.artifacts/whp-batch8/`（16.2 GB） |
| 启动 | `openwsa run --media .artifacts\whp-batch8 --keep-running --logcat --display compact`（2 vCPU / 3072 MiB，432×960@192，gfxstream）；第二轮用 `--no-boot-probe` 把 ttyS0 交给 `tools/m0/console.py`，走 `netshell` 的 TCP 通道下命令 |
| 证据 | `.artifacts/accept-b8/`（`probe*.log`、`shot-home.png`、`selfcheck.png`、`desktop-idle.png`） |

`cmdline.txt` 带 `v4l2loopback.exclusive_caps=1 v4l2loopback.video_nr=10`，没有 `card_label`，与第六批一致。

## 结论

| 检查 | 结果 | 证据 |
|---|---|---|
| 启动 | **通过**。`sys.boot_completed=1`，冷启动 **31.0 s**（`boot-metrics.txt`；第五批同预设为 19.2 s） | 代理状态 `ime_ready/accessibility/notification=true`、`native_bridge=libberberis_arm64.so` |
| 默认语区 | **通过**。首启界面为中文，“图库”“micro…”等标签 | `shot-home.png` |
| 宿主代理默认不同步 | **通过**。`settings get global http_proxy` = `:0` | `probe.log` |
| 联网验证 | **通过**。`eth0` 为 `ETHERNET`，能力 `NOT_METERED&INTERNET&NOT_RESTRICTED&TRUSTED&VPN&VALIDATED` | `dumpsys connectivity` |
| 音频输出设备 | **通过**（设备存在）。`dumpsys audio` 的 `Devices: speaker(2)` | 播放与录音未实测 |
| microG 签名伪造 | **通过**。`com.google.android.gms` 与 `com.android.vending` 的 `legacy`、`signingInfo`、`fake-signature` 三者同为 `f0fd6c5b…`；探针自身（非系统特权）`legacy=signing=723666…`、`fake=4f377c…`，未被伪造 | `sig-probe` 经 TCP 通道推入、`pm install`、`logcat -s OpenWSASig` |
| 摄像头 DAC | **未通过**。`/dev/video10` 仍是 `crw-rw---- system camera`（0660）；`CAMERA_STREAM source test` 仍 `errno=13` | 见下 |
| 蓝牙不再崩溃 | **未通过**。`com.android.bluetooth` 仍在，`droid.bluetooth` 每约 25 s `sig=6` 一次 | 见下 |
| 空闲 CPU | **2.19%**（宿主侧本实例进程树 60 s 采样；第五批 5.99% 的采样口径未记录，不宜直接对比） | `Get-Process` 累计 CPU |

## 未通过一：摄像头 DAC 规则没有进镜像

第八批把规则从 `/vendor/etc/ueventd.rc` 改挂 `/odm/etc/ueventd.rc`，结论是这条路径**没有生效**，而修改前的原因是真实的：Cuttlefish 的 vendor 镜像自带 `/vendor/etc/ueventd.rc`，同一个目标两条规则会让 Soong 图直接失败。

证据链：

```text
console:/ $ ls -l /dev/video10
crw-rw---- 1 system camera 81,   0 2026-12-04 03:34 /dev/video10
console:/ $ ls -l /odm/etc/ueventd.rc
ls: /odm/etc/ueventd.rc: No such file or directory
console:/ $ grep -c ueventd /odm/etc/fs_config_files
0
```

`/odm` 本身是挂上的（`ls /odm` 有 `etc`、`lib`、`build.prop`），所以不是挂载问题。把镜像里的 `super.img` 按 liblp 元数据解出 `odm_a`（520,192 B 的 erofs）后，直接在字节里搜不到 `video10`，说明构建根本没有把这个文件装进 odm 分区镜像。

结论：`PRODUCT_COPY_FILES` 里以 `$(TARGET_COPY_OUT_ODM)` 为目的地时，这条规则没有落到分区镜像里，而且不报错。构建期看不到，只能等开机。

改法（已提交）：产品改为**自己拥有** `/vendor/etc/ueventd.rc`。`aosp17.sh stage` 把 AOSP 的 `device/google/cuttlefish/shared/config/ueventd.rc` 与本仓库的规则片段拼成一个文件，Cuttlefish 那个会装同一路径的模块由 `image/patches/device/google/cuttlefish/0001-*` 从 AOSP 的包列表里去掉（产品 mk 里的 `filter-out` 不生效：继承列表在 `product_config.mk` 里后合并；写到 `BoardConfig.mk` 又会撞 `PRODUCT_PACKAGES` 只读），于是同一个路径只有一条规则；Cuttlefish 的 `/dev/hvc*`、`/dev/dri` 规则随 AOSP 文件原样保留，不存在手抄漂移。预检新增断言（模块已从包列表消失、复制目的地是 vendor、暂存文件带规则），构建结束后再断言 `vendor/etc/ueventd.rc` 真的带 `/dev/video10 0666`——上一次正是“规则在、文件不在”且无人报错。

这条改动随[会话 2](2026-12-04-remaining-build-plan.md)的构建生效；开机判据是 `/dev/video10` 为 `crw-rw-rw- system camera`、`CAMERA_STREAM … --es source test` 返回 `ok`，且 `/dev/hvc2` 等 Cuttlefish 节点的权限没有变化。

## 未通过二：蓝牙应用在 APEX 里，`PRODUCT_PACKAGES` 过滤不掉

```text
console:/ $ pm path com.android.bluetooth
package:/apex/com.android.bt/app/Bluetooth@CP2A.260605.016/Bluetooth.apk
console:/ $ ls /system/priv-app | grep -i blue
（无输出）
```

蓝牙应用不是作为 `system/priv-app` 的独立模块安装的，而是随 `com.android.bt` APEX 一起交付，由框架在开机时从 APEX 里的 `app/` 安装。因此第八批的 `PRODUCT_PACKAGES := $(filter-out … Bluetooth …)` 对这一项无效：过滤掉的是同名模块，镜像里的 APK 来自 APEX。`droid.bluetooth` 仍在每次启动后等 HAL 初始化、20 s 判定失败并以 `SIGABRT` 结束，约每 25 s 一轮，和第七批前的现象一致。

后续在同一镜像上查到的触发链（留给会话 2）：

```text
settings list global | grep blue   →  bluetooth_on=1
am_proc_start: [0,1110,1002,com.android.bluetooth,bound-service,{…btservice.AdapterService}]
GceBluetoothChecker: Bluetooth disabled with name: OpenWSA x86_64     # com.android.google.gce.gceservice，每约 5 s
am_crash: [771,0,com.android.bluetooth,…,Native crash,Aborted,…] → am_schedule_service_restart
```

也就是说：开机默认 `bluetooth_on=1`，Cuttlefish 的 GCE 客机服务又反复去读适配器，`AdapterService` 因此被 bind，HAL 初始化超时后整个进程 abort，system_server 再把它拉起来。开机 90 s 后再 `pm disable com.android.google.gce.gceservice` 并置 `bluetooth_on=0` 没有收敛，且随后控制通道也断了，所以“关掉 gce 的蓝牙查询 + 默认关闭”这条方案还需要在首次开机时验证。

代码侧已经落了一步：把 `def_bluetooth_on` 覆盖成 `false`（`SettingsProvider` 的 overlay），新建 userdata 时 `Settings.Global.BLUETOOTH_ON` 就是 0，适配器不会被使能，APEX 与 `BOOTCLASSPATH` 都不动。剩下的问题是 GCE 的 `GceBluetoothChecker` 在适配器关闭时是否仍会 bind 服务——这要等下一轮全新 userdata 的开机日志才能回答，属于会话 2 的判据。

可选方向（都留给下一轮，不在本地改）：

1. **开机不启动蓝牙**：找到 `BluetoothManagerService` 在无用户交互时使能适配器的触发点（`config_bluetooth_default_on` 一类资源或 `Settings.Global.BLUETOOTH_ON` 的首次默认），用 overlay 关掉。代价小，保留 APEX。
2. **给 HAL 一条传输**：crosvm 的 1–20 号 virtio-console 全接成 sink，没有 HCI 对端；接一个 rootcanal 等价物属于新组件，排在首发后。
3. **去掉 APEX**：`framework-bluetooth.jar` 在 `BOOTCLASSPATH` 上，去掉会破坏启动类路径，不走这条。

这一项按[会话 2](2026-12-04-remaining-build-plan.md)排期：先在现有镜像上把使能触发点定位出来（不占构建机），再决定用 overlay 关掉还是接受该循环；判据是开机 5 分钟内 `logcat` 无 `droid.bluetooth`、无 `Can't start HAL`、无对应 `SIGABRT`。

## 顺带发现

- `ime_ready` 在启动后一段时间才变 `true`（首轮状态里是 `false`，几秒后 `true`），`openwsa status` 不要以启动瞬间的值为准。
- 8250 串口在连续十几条调试命令后整体静默，与 `AGENTS.md` 记的一致；本轮改用 `console.py netshell` 的 TCP 通道后不再受限，二进制（截图、APK）也能双向传。
- `openwsa install` 在本轮实例上返回 `apk_info:unreachable`，改用 TCP 通道传 APK 后 `pm install` 成功。

