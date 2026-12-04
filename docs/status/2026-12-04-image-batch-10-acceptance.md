# 第十批镜像验收：摄像头 Enforcing、NFC 清理与多窗口最小闭环

镜像来自 `549a0b4` 之后的构建：dist `openwsa_x86_64-img-builder.zip` 1,152,365,409 字节，
sha256 `1afb7c2e…1a0d`；`cvd-host_package.tar.gz` 与第九批相同（`3e6483…`），复用未重传。
本地 WHP 起动，单窗口两次分别 16.6 s / 27.45 s，多窗口 16.62 s。

## 摄像头（Enforcing）

控制台 shell 是 `shell` uid，`setenforce` 被拒（`Permission denied`），但 `getenforce`
本来就是 `Enforcing`——判据正好在 Enforcing 下取得，比先切 permissive 再切回来更硬。

| 检查 | 结果 |
|---|---|
| `getenforce` | `Enforcing` |
| `am broadcast … CAMERA_STREAM … --es op start --es source test` | `Broadcast completed: result=0, data="ok"` |
| `logcat -s OpenWSA` | `camera stream start: ok` |
| `ls -l /dev/video10` | `crw-rw-rw- 1 system camera`（0666） |
| `grep video10 /vendor/etc/ueventd.rc` | `0666 system camera` 规则在 |
| `ls -l /dev/hvc2` | `crw-rw---- system logd`（Cuttlefish 规则未被顶掉） |
| `logcat -d | grep -c "avc: denied.*org.openwsa.agent"` | `0` |
| 代理数据目录 `ls -ldZ /data/data/org.openwsa.agent` | `drwx------ u0_a38 u0_a38 u:object_r:app_data_file:s0` |

`levelFrom=none` 生效：数据目录是 `s0`（不带 app 类别），进程与 `/dev/video10` 同级，
`chr_file` 写的 `eq l1 l2` 成立——第九批的 `errno=13` 不再出现。`dmesg` 需要 root
（`shell` 没有 `syslog_read`），所以 AVC 的判据取自 `logcat` 计数与代理自己的日志。

## NFC

| 检查 | 结果 |
|---|---|
| `pm list packages | grep -i nfc` | 空 |
| `ls /system/apex /system_ext/apex /product/apex | grep -i nfc` | 空 |
| `cmd overlay list | grep -i nfc` | 空 |
| 镜像内容（`dump.erofs`，构建机侧） | 只有 `framework-nfc.jar` 与 `nfc_extras` 的 jar/permissions；无 APEX、无应用、无 RRO |

第一次构建把 `framework-nfc` 也删了，镜像开机在 zygote 预载 `SystemServiceRegistry`
时 `NoClassDefFoundError` 每 5 秒重启；现在保留 boot jar、只删应用/APEX/RRO，开机 16.6 s。

## 其他行为项

| 项 | 结果 |
|---|---|
| 语区 `settings get system system_locales` | `zh-CN` |
| 代理 `settings get global http_proxy` | `:0`（未启用宿主代理） |
| 网络 `dumpsys connectivity` | `Transports: ETHERNET` |
| 音频 `dumpsys audio` | `Devices: speaker(2)` |
| 代理状态 | `logcat -s OpenWSA`：`control channel connected` |
| 蓝牙 | `GceEventReporter: VIRTUAL_DEVICE_BOOT_FAILED: Bluetooth`——按排期接受，只影响 Cuttlefish 托管语义 |

microG 的 `signatureInfo` 探针这一轮没有复测：探针要往串口写十几条数 KB 的 base64，
8250 输入在客机忙时整行丢，风险与收益不成比例；第九批已验，且本轮镜像的 microG
framework 补丁与预编译包都随构建打进（预检通过 `m services`）。

## 多窗口最小闭环

`--window-mode multi` 起动后 `openwsa launch com.android.settings --window`：

```text
create window 1 package=com.android.settings
window 1 attached display=2 package=com.android.settings
launch com.android.settings on display 2 (window 1, command 2)
window 1 resize 480x800
window 1 resize 684x941
close window 1 package=com.android.settings
```

| 项 | 结果 |
|---|---|
| 可信虚拟显示 | `attached display=2`；`ADD_TRUSTED_DISPLAY` 与隐藏 API 可用 |
| 帧 | 宿主窗口显示 Settings 首屏（`.artifacts/accept-mw/app-window.png`），持续刷新，无 30 s 回退 |
| 输入 | 点击“网络和互联网”进入下一级（`app-window3.png`）；`EVENT_POLL` → `INJECT_EVENTS` 生效 |
| 缩放 | 拖到 700×1000 后去抖，日志出现 `resize 684x941`，画面按新尺寸重绘 |
| 关闭 | `close window 1`，宿主窗口销毁；应用回 `Display 0`，主窗口未见残留 |
| 单窗口回归 | 默认模式下主窗口、摄像头、网络、音频与前几批一致 |

回退路径（建显被拒 / 首帧超时）没有在镜像里注入，只有单测覆盖；`windows.log` 在本轮
没有出现 `no attach result` / `no first frame` / `input injection unavailable` 记录。

## 收尾

- 构建实例在产物回传并 `sha256sum -c` 通过后 `ecs-bandwidth.py stop`，确认
  `Status=Stopped`、`StoppedMode=StopCharging`。
- 本地磁盘在装配媒体前只剩 0 GB（WSL 报 I/O error），清掉旧 `whp-batch8/10`、
  `super-stock.raw` 与过期 dist 后恢复；这一步要在下轮装配前先看 `Get-Volume D:`。
