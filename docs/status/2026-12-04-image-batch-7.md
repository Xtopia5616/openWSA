# 镜像第七批改动：蓝牙剔除、宿主代理默认不同步，首发范围收口

本记录列出 2026-12-04 的镜像与启动器改动、支撑它们的根因证据，以及没有做的项。前六批见[第六批](2026-12-03-image-batch-6.md)与[第五批验收](2026-12-03-image-batch-5-acceptance.md)。

## 根因复查

第五批验收留了几个“未定”的现象。这一轮把不需要构建就能定的定了：蓝牙、网络、音频与 2D 四条，前三条的证据在下面，2D 由同一时段的另一条改动收口（见第 4 小节）。空闲归因仍要采样。

### 1. 蓝牙每 25 秒崩溃：HAL 等不到传输层

`droid.bluetooth` 不是随机崩溃，是固定超时：

```text
12.0s  init: starting service 'bt_hci'...            # HAL 起来了，注册 IBluetoothHci/default
18.9s  bluetooth-cf: IBluetoothHci::initialize       # 栈调用 HAL 初始化
18.9s  bluetooth: waitForInitialization: Running in degraded performance mode due to slow hardware
42.2s  bluetooth: hci_hal_impl_android.cc:103 waitForInitialization: Can't start HAL
42.2s  libc: Fatal signal 6 (SIGABRT) ... droid.bluetooth
```

HAL 收到 `initialize` 之后没有任何进展，20 秒后被判定“起不来”，ART 直接中止；此后每 25 秒重复一次，每轮都留一个 tombstone。传输侧对端不存在：Cuttlefish 的蓝牙栈要靠宿主侧的 HCI 通道（`rootcanal` 一类），而启动器把 1–20 号 `virtio-console` 全接成 `type=sink`（[mod.rs](../../crates/launcher/src/vm/mod.rs) 的串口循环），只接收、不应答。

结论：桌面镜像不接蓝牙，也不该让这个循环继续跑。

### 2. 网络其实是通的，坏在宿主代理

第五批第 18 项记的“没有可用网络”不准确。同一份日志里：

```text
16.0s  EthernetTracker: onInterfaceAdded: EthernetPort(eth0, ifindex=5, MAC=8e:…)
17.9s  DhcpClient: ACK: your new IP /10.0.2.4, netmask /255.255.255.0, gateways [/10.0.2.2] DNS /10.0.2.3
18.5s  NetworkMonitor/100: PROBE_DNS connect.rom.miui.com … OK
25.1s  NetworkMonitor/100: PROBE_HTTP … Failed to connect to /10.0.2.2:7897
```

`eth0` 由 crosvm 的 slirp 后端提供（Windows 的 `run-mp` broker 在编译了 `net` 与 `slirp` 时无条件拉起），DHCP、默认路由、DNS 都正常。失败的是启动器把 Windows 的全局代理无条件写进客机 `Settings.Global.HTTP_PROXY`：客机只能经 `10.0.2.2` 到宿主，那个端口从客机不可达，于是三个联机探测全部改走死路，网络停在“未验证”。

### 3. 音频：声卡本来就由 broker 默认创建

`--sound` 在这版 crosvm 里是 vhost-user VioS 的 socket 参数，不是 Windows 播放设备；Windows 的声卡由 `platform_create_snd` 在 broker 里按卡号创建（无 GPU 时 1 张，GPU 按面时每显示 1 张），`0027` 的麦克风开关只决定 Card 0 是否带输入设备和流（[补丁](../../vmm/crosvm/0027-windows-snd-capture.patch)）。所以音频输出与麦克风不是“缺设备”，是缺验收记录。

### 4. 2D 的 `SIGABRT` 已由另一条改动解决（不改镜像）

根因是 `assemble_cvd --gpu_mode=gfxstream_guest_angle` 把客机 Vulkan 固定成 `ranchu`，而 `--gpu 2d` 走 `Rutabaga2D`、没有 gfxstream 上下文，ANGLE 的 Vulkan 初始化失败、SurfaceFlinger 拿不到 EGLConfig 后中止。启动器在 2D 路径改写 initrd 末尾 bootconfig 的 `androidboot.hardware.vulkan=pastel`（镜像的 Vulkan APEX 自带 SwiftShader），实测 20.6 s 到 `BOOT_COMPLETED`，不需要重编镜像。详见[2D 根因与修复](2026-12-04-2d-swiftshader-vulkan.md)。

## 改了什么

| 事项 | 位置 | 说明 |
|---|---|---|
| 剔除蓝牙应用 | [openwsa_x86_64.mk](../../image/device/openwsa_x86_64/openwsa_x86_64.mk)、[aosp17.sh](../../image/aosp17.sh)、[test_image_scripts.py](../../image/tests/test_image_scripts.py) | `PRODUCT_PACKAGES` 过滤 `Bluetooth`，`preflight` 把它加入禁止列表，`image/tests` 各一条断言。`com.android.bt` APEX 保留：`framework-bluetooth.jar` 在 `BOOTCLASSPATH` 上，去掉会破坏启动类路径。HAL `bt_hci` 留在 vendor，没人调用 `initialize` 就不会再触发超时 |
| 宿主代理默认不同步 | [cli.rs](../../crates/launcher/src/cli.rs)、[mod.rs](../../crates/launcher/src/vm/mod.rs)、[bridge.rs](../../crates/launcher/src/vm/bridge.rs) | 新增 `--host-proxy`（默认关闭）。`PROXY_INFO` 关闭时回 `enabled:false`，客机把 `http_proxy` 清成 `:0`，联机探测走直连；`transport` 字段从占位的 `wifi_unmetered` 改成 `ethernet`，与实际上报一致 |
| ADR-0022 收口 | [0022](../../docs/adr/0022-per-app-window-frame-transport.md)、[README](../../docs/adr/README.md)、[roadmap](../roadmap.md) | 状态改为已接受；首发只启用单窗口，`WindowHost`/`WINDOW_*`/`FRAME_POLL` 与宿主 `--window-mode` 排在首发后 |
| 口径更正 | [第五批验收](2026-12-03-image-batch-5-acceptance.md)、[ADR-0018](../../docs/adr/0018-device-tree-desktop-and-hal.md) | 第 18 项改成“网络通、代理不可达”；ADR-0018 补蓝牙剔除与 Wi-Fi 上报推迟到首发后 |

## 没有做的项

- **未计费 Wi-Fi 上报**：代码里没有 `TRANSPORT_WIFI`/`NOT_METERED` 的任何实现，镜像只设了 `DEVICE_VIRTWIFI_PORT` 与 `ro.vendor.virtwifi.port`（Cuttlefish 的端口命名）。按决定排到首发后。
- **音频验收**：声卡与麦克风链路已具备，但播放与录音都没有实测记录，列入下次开机验收。
- **第 17 项的空闲归因**：蓝牙循环已随本次改动消失，下次采样能直接看出它占了多少；`--no-microg` 对照仍未跑。

## 构建与验收

本轮镜像改动只有产品包过滤、代理开关与文档，但构建内容有两处容易漏：

1. **代理预编译包要重打。** `.artifacts/openwsa-agent-prebuilts` 里的 APK 是 12-03 15:32 的，代理源码在 23:51 之后才加 `WRITE_SETTINGS` 与白名单。不重打就编，镜像里的代理仍是旧版，第 7、9 项会照旧失败。本轮已执行：

   ```powershell
   pwsh guest/agent/build-agent.ps1
   pwsh guest/agent/make-agent-prebuilts.ps1
   ```

   新包 `SHA256SUMS` 为 `3e5442d3…`，`aapt2 dump badging` 已确认清单含 `WRITE_SETTINGS`。

2. **`image/patches` 要进 `OPENWSA_AOSP_PATCH_DIR`。** 摄像头的 neverallow 豁免在 `image/patches/system/sepolicy/`，`aosp17.sh` 只在设置了该变量时才应用；以前靠调用方手工导出，漏掉时策略编译会因为代理 `.te` 引用未知类型而失败。`tools/cloud/build-image.sh` 现在默认导出仓库里的 `image/patches`（可用同名环境变量覆盖），构建日志会打印 `patches: …`。

构建命令（云上）：

```bash
# 删掉旧 stamp，确保 stage/preflight 重跑并带上新代理包
rm -f /data/builder/logs/.staged-ok
tools/cloud/build-image.sh --force-stage \
    --source /data/builder/openwsa-aosp17 \
    --kernel-dist /data/builder/kernel-dist \
    --agent <openwsa-agent-prebuilts 的 tar.gz 解包目录> \
    --log /data/builder/logs/build-b7.log
```

`preflight --soong` 会先挡下：microG 补丁对不上 Android 17、摄像头 neverallow、`m services`、`PRODUCT_PACKAGES` 里仍有 `Bluetooth`、`card_label` 回潮。本轮还给预检补了两项启动期检查：覆盖资源名与类型对照 `frameworks/base`/`SettingsProvider` 源码，代理的 `signature|privileged` 权限对照框架 `protectionLevel` 与白名单（预编译包现在随带 `AndroidManifest.xml`）。排期与这些检查的对应关系见[剩余构建排期](2026-12-04-remaining-build-plan.md)。同一实例里再编一份 `--no-microg` 作第 17 项的对照。

验收：

1. 开机后 `pm list packages | grep bluetooth` 应为空；`logcat` 不再出现 `droid.bluetooth` 与 `Can't start HAL`。
2. 默认参数起一次实例：`dumpsys connectivity` 里 `eth0` 为 `ETHERNET&NOT_METERED&VALIDATED`，`settings get global http_proxy` 为 `:0` 或空。若宿主要用代理，加 `--host-proxy`，并确认代理在客机可达地址上监听。
3. 音频：`dumpsys audio` 有输出设备；播放一段音频有声；`--mic` 默认开启时录音能拿到数据。
4. 冷启动与空闲各采一次，与第五批的 19.2 s / 5.99% 对照，观察蓝牙循环消失后的变化。
