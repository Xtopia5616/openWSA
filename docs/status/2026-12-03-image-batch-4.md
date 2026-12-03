# 镜像第四批改动：扩展屏托管、摄像头设备与视频流、默认权限、锁屏与休眠、语言包、首启区域设置

本记录列出 2026-12-03 合并进下一次 `openwsa_x86_64` 云端构建的镜像级改动、没有做的项和原因，以及构建后的验收清单。这些改动没有在 AOSP 17 树里编译过。本地只做了静态核对：`image/tests` 12 项通过，`cargo check`、`clippy -D warnings` 与 `fmt --check` 在 `x86_64-pc-windows-msvc` 目标上通过；客机代理的新增 Java 对着 Android 类的存根用 `javac` 通过，JNI 在存根头文件下 `gcc -Wall -Werror -fsyntax-only` 通过；覆盖资源、init 之外的策略文件和 Makefile 未编译。

## 改了什么

| 事项 | 位置 | 说明 |
|---|---|---|
| 扩展屏任务托管 | `image/device/openwsa_x86_64/overlay/`（此前已写好）、`Provisioner.resetMirrorBuiltInDisplay` | 两个桌面模式布尔值随本次构建首次进入镜像。代理对旧 userdata 把 `mirror_built_in_display` 重置为 0，只做一次 |
| 默认运行时权限 | `guest/agent/integration/default-permissions-openwsa-agent.xml`、`Android.bp.in`、`openwsa-agent-prebuilts.mk` | 预授 `CAMERA`、`ACCESS_FINE_LOCATION`、`ACCESS_COARSE_LOCATION`。放在 `system_ext/etc/default-permissions`，不触发 `generic_system.mk` 的 system 路径限制，所以不需要新增白名单项 |
| 摄像头设备 | `BoardConfig.mk`、`prepare-whp.py`、`aosp17.sh preflight` | 内核命令行加 `v4l2loopback.exclusive_caps=1 v4l2loopback.video_nr=10 v4l2loopback.card_label=OpenWSA_Camera` |
| 摄像头特性与权限 | `openwsa_x86_64.mk`、`openwsa_agent.te` | 声明 `android.hardware.camera.external`；SELinux 允许代理读写 `video_device` |
| 首启语言与时区 | `Provisioner.applyRegionOnce`、`bridge.rs` 的 `LOCALE_INFO`、清单与白名单各加 `SET_TIME_ZONE`、`CHANGE_CONFIGURATION` | 镜像保持英文与 UTC。宿主从注册表读界面语言和 Windows 时区键名，经内置映射表转成 IANA 标识后下发。表里没有的时区不下发，客机保持 UTC |
| 默认不显示锁屏 | `overlay/.../core/res/res/values/config.xml` 的 `config_disableLockscreenByDefault` | 日志里有 `ShellDesktopMode: FullscreenReconnectHandler ... Keyguard is locked; aborting`，此前 `am start` 起的 Activity 也落在锁屏后面。用户自己设了锁屏密码后照常锁定 |
| 默认不熄屏 | `overlay/.../SettingsProvider/res/values/defaults.xml`：`def_stay_on_while_plugged_in`（bool，`true`，写入值 1，即交流电在线时保持唤醒）、`def_screen_off_timeout=1800000` | Display 0 熄屏会暂停其上的应用。只写入新建的 userdata，不改已有数据 |
| 中文语言包 | `openwsa_x86_64.mk` 的 `PRODUCT_LOCALES := en_US zh_CN zh_TW zh_HK`，`aosp17.sh preflight` 核对合并后的列表仍以 `en_US` 开头并含这三项 | 首启语言只有在框架带有该语言资源时才会生效。我没能核实继承来的列表是否已含中文，所以显式加上；只增不减 |
| 摄像头连续视频（客机侧） | `agentbridge.c` 的 `V4l2Sink.nativeOpen/nativeWrite`、`V4l2Sink.java`、`CameraStream.java`、`CameraTestReceiver.java`、`CommandRouter` 的 `CAMERA_STREAM_START/STOP` | JNI 对 `/dev/video10` 做 `VIDIOC_S_FMT`（输出端，YUYV 或 MJPG）再整帧 `write`。帧来源有两种：`host` 经数据通道 `CAMERA_PULL` 拉取（宿主侧尚未实现），`test` 为客机自带的滚动色条。协议见 [guest-agent.md](../design/guest-agent.md) |

## 核对镜像得到的事实

用 dist7 的 `super.img` 逐分区检查，结论如下：

- `vendor` 已带 Google 的相机 provider，内部与外部两路服务都在，另有 `com.google.emulated.camera.provider.hal.v4l2` APEX 和 `/vendor/etc/external_camera_config.xml`。
- `ueventd` 已有 `/dev/video* 0660 system camera`。
- `vendor_dlkm` 的 `modules.load` 含 `v4l2loopback.ko`，并有 `char-major-10-255 v4l2loopback` 别名；`vivid.ko` 在黑名单里。
- `vendor` 的 `fstab` 已有 `zram0 ... zramsize=75%`。
- 已安装的 `permissions` 里没有 `android.hardware.camera.external.xml`，其余相机特性是 front、full、raw、flash-autofocus、concurrent。

## 没有做的项

- **zram 与 lmkd**：zram 已经由 Cuttlefish 的 fstab 启用（75%），再改没有依据。lmkd 水线和 AOT 没有任何实测数据指向缺口，保持 AOSP 默认。
- **机型外观**：用户决定不做。`ro.product.*` 在 init 读完各分区 `build.prop` 时已经固定，启动参数无法覆盖。核对镜像得到：`odm` 是 super 里的 EROFS 逻辑分区（约 508 KiB），其 `build.prop` 带 `ro.product.odm.*`，由主 `vbmeta` 的哈希描述符保护，`vendor` 的 fstab 以 `first_stage_mount,avb` 挂载它。所以按机型换 odm 小盘需要重签 `vbmeta` 并改 super，启动器在运行时做不到，构建期做又无法靠静态检查保证能开机。另一条路是在 `frameworks/base` 的 `Build.getString()` 里读 `ro.product.openwsa.*` 覆盖，代价是每次构建重编框架，且我无法核对 Android 17 的 `Build.java`，因此也没做。以后要做，应当用这条路，不要换 odm。
- **设置向导**：没找到证据说明现在有问题，也没有核实属性名，不加。锁屏有证据，见上表。
- **摄像头宿主侧视频流**：宿主 Media Foundation 采集并响应 `CAMERA_PULL`。它不改镜像，可以在这批镜像验收后单独迭代，客机侧已经备好，并可用 `test` 源独立验证。
- **内核**：不动。

## 构建

沿用 `tools/cloud/build-image.sh`。代理要重新打包，因为清单、白名单、`Android.bp` 和策略文件都变了：

```powershell
pwsh guest/agent/build-agent.ps1
pwsh guest/agent/make-agent-prebuilts.ps1
```

源码目录里的 stamp `.openwsa-staged` 存在时，`build-image.sh` 会跳过 `stage` 与 `preflight`，新的 `--agent` 包不会被拷进源码树。这次要加 `--force-stage`，并带上新的 `--agent` 包目录（`build-image.sh` 的 `--agent DIR` 参数转给 `stage`）。云构建机上 `run-aosp-build.sh` 用的是 `/data/builder/logs/.staged-ok`，同样要先删掉。

## 验收清单

按出问题的概率从高到低：

1. **系统能否启动。** 白名单里新增了 `SET_TIME_ZONE` 与 `CHANGE_CONFIGURATION`，清单里也声明了。如果 `system_server` 在 `systemReady` 抛 `Signature|privileged permissions not in privileged permission allowlist`，说明还有未列入白名单的权限，对照日志补上。
2. **SELinux 能否编译。** `video_device` 的 `allow` 若被 neverallow 拦下，构建在策略编译阶段失败，去掉那两行即可；代价是代理写不了 `/dev/video10`，需要换成厂商辅助进程。
3. **默认权限是否生效。** 开机后 `dumpsys package org.openwsa.agent` 里 `CAMERA` 与两个定位权限应为 `granted=true`；进程所属组应含 `camera`。
4. **loopback 节点。** `ls -l /dev/video10` 应存在，属主 `system:camera`；`dmesg` 或 `lsmod` 里 `v4l2loopback` 已加载；`/sys/module/v4l2loopback/parameters/exclusive_caps` 为 `1`。若参数没生效，说明 `dlkm_loader` 没读命令行，改用 `modules.options` 或 init 里 `modprobe` 加参数。
5. **`dumpsys media.camera`** 在没有生产者时不应出现 video10；有生产者打开后才出现外部摄像头。
6. **扩展屏。** `openwsa display add` 后在附加显示启动应用，不再被 `canHostTasks=false` 拒绝；`settings get secure mirror_built_in_display` 为 0。
7. **区域设置。** 宿主为中文、东八区时，首次启动后 `getprop persist.sys.timezone` 为 `Asia/Shanghai`，设置里的系统语言为简体中文；`logcat -s OpenWSA` 里有 `region applied`。旧宿主不认 `LOCALE_INFO` 时，代理重试三次后放弃并保留默认值。
8. **锁屏与休眠。** 全新 userdata 开机后 `dumpsys window | grep -i keyguard` 不应是锁定态，`openwsa launch` 起的应用直接可见；`settings get global stay_on_while_plugged_in` 为 1，`settings get system screen_off_timeout` 为 1800000。资源名与类型已对照 Android 16 的源码核对（`config_disableLockscreenByDefault`、`def_screen_off_timeout` 为原有名字，`def_stay_on_while_plugged_in` 是 bool）；Android 17 的源码读不到，若没生效，先查这几个名字与类型在 17 里是否变过（对未知名字或类型不符的覆盖不会报错，只是不起作用）。旧 userdata 不会被改，验收要用新盘。
9. **语言包。** 构建前 `aosp17.sh preflight` 会先核对 `PRODUCT_LOCALES`。开机后 `getprop ro.product.locale` 仍为 `en-US`，宿主为中文时系统界面变中文。
10. **摄像头视频流（客机侧，无需宿主）。** 在客机 shell 执行：

    ```sh
    am broadcast -a org.openwsa.agent.CAMERA_STREAM -n org.openwsa.agent/.CameraTestReceiver \
        --es op start --ei width 640 --ei height 480 --es source test
    ```

    返回的结果数据应为 `ok`；`logcat -s OpenWSA` 有 `camera stream started`。再用 Camera 应用的后置或外接镜头应看到滚动色条；`dumpsys media.camera` 此时应列出外部摄像头。`--es op stop` 停止。失败时 `logcat -s OpenWsaAgent` 里 `VIDIOC_S_FMT` 的 errno 能区分是节点不存在（2）、没有权限（13）还是格式被拒（22）。该广播要求 `android.permission.DUMP`，只有 shell 和 root 能发。
11. 现有回归：冷启动耗时、`ime_ready`、SAF 读写、`openwsa location`、Digitalis 的 ARM64 探针。
