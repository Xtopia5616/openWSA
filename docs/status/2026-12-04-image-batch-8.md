# 镜像第八批：摄像头 DAC 落到 /odm、蓝牙剔除与冻结基线

本记录是 2026-12-04 这一轮的构建结果与三次失败的处理经过。前七批见[第七批](2026-12-04-image-batch-7.md)与[剩余构建排期](2026-12-04-remaining-build-plan.md)。

## 产物

| 文件 | 大小 | SHA-256 |
|---|---|---|
| `openwsa_x86_64-img-builder.zip` | 1,156,367,169 B | `1aa2848ea3667e62ae4e84538efea141ecea26823051d81b254685b620869a90` |
| `cvd-host_package.tar.gz` | 898,834,436 B | `3e648383e2af5ce2e1791ff80ba44b76c7f63dae1eafdd764c046525c987c53d` |

本机副本在 `.artifacts/image-batch8/`，`SHA256SUMS` 四项全部通过。host 包与之前六次构建逐字节相同，说明产品级改动不影响宿主工具。应用的补丁记录在 `applied-patches.txt`：`system/sepolicy` 与 `frameworks/base` 各一条。

构建用 `--variant userdebug`，实例 03:17 完成、产物回传校验后按节能停机（`Stopped` + `StopCharging`）。

## 这一轮装了什么

- 摄像头 DAC 规则改挂 `/odm/etc/ueventd.rc`：`/vendor/etc/ueventd.rc` 已被 Cuttlefish 的 vendor 镜像占用，同一个目标两条规则会让 Soong 图直接失败。**这条改动没有生效**：开机后 `/odm/etc/ueventd.rc` 不存在，`/dev/video10` 仍是 `0660 system camera`。[验收](2026-12-04-image-batch-8-acceptance.md)按 liblp 解出 odm 分区确认文件没进镜像；下一轮改为产品自己拥有 vendor 那个文件，并在构建结束时断言。
- `PRODUCT_PACKAGES` 过滤 `Bluetooth`（`com.android.bt` APEX 保留，`framework-bluetooth.jar` 在 `BOOTCLASSPATH` 上）。**这条对开关机现象无效**：应用由 APEX 里的 `app/Bluetooth.apk` 提供，过滤掉同名模块不会让它消失，`droid.bluetooth` 的 25 秒崩溃循环仍在，见[验收](2026-12-04-image-batch-8-acceptance.md)。
- 代理预编译包重打，清单含 `WRITE_SETTINGS`，`signature|privileged` 权限与白名单在预检里对照。
- microG `signingInfo` 补丁。

## 三次失败，三次前移

| 失败 | 发现位置 | 根因 | 现在由谁挡 |
|---|---|---|---|
| `multiple rules generates .../vendor/etc/ueventd.rc` | 预检 `m nothing`（2 分钟） | 产品复制与 Cuttlefish 预编译模块撞同一路径 | 预检；测试同时禁止回到 vendor |
| `Overlay target missing: packages/SettingsProvider/...` | 预检静态检查（1 分钟） | 新加的覆盖资源检查少写了 `frameworks/base/` 前缀，路径本身不存在 | 预检；`image/tests` 断言每条 `OVERLAYS` 都能在 overlay 树里找到对应文件 |
| `se_freeze_test`：public attributes were added | 构建 98%（21 分钟） | `openwsa_camera_writer_domain` 是新的 public 属性，冻结测试拿它与 `prebuilts/api/202604/public` 对比 | 预检现在也编 `m se_freeze_test` |

第三条是这一轮最贵的失败，也是最值得记的：`m system_ext_sepolicy.cil` 能过，但冻结测试是另一个模块，只有 `droid` 到 98% 才编到它。

### 冻结基线的处理

代理策略在 vendor 侧，`openwsa_camera_writer_domain` 必须是 public 属性才能被引用。上游的做法是用 `starting_at_board_api(<下一个>)` 把它排除出 release，再抬 `BOARD_API_LEVEL`；那需要配套的 prebuilt 映射，而这个产品自带 vendor 实现，没有可抬的映射。

因此这一轮把同一个属性也写进 `prebuilts/api/202604/public/attributes`（`image/patches/system/sepolicy/0001-*.patch`），并在 patch 里写明了理由。这样 userdebug 与 user 都能用摄像头，treble release 测试看到的是同一份基线。更干净的长期方案是把 `openwsa_agent` 做成 `device_as_webcam` 那样的平台私有域，完全不新增 public 属性；那属于摄像头加固，排在会话 3。

## 构建期工具改动

这些改动不改变镜像内容，只压缩批次之间的固定开销：

- 预检与构建共用 ccache 环境，不再每次因 `CC_WRAPPER` 翻转重规划整棵树（约 2 分钟）。
- 构建开始前只保留最新一个带 `SHA256SUMS` 的 `m2-dist.*`，其余（含失败半成品）删除。这一轮清掉了 22 个旧目录、62 GB；四轮批次曾把 90% 的数据盘占满。
- `.openwsa-building` 标记：只有上一轮真的中断过才扫 232 GB 的 `out/` 修残渣，正常续跑跳过（约 3 分钟）。
- `build-image.sh` 加 `flock`，两个入口同时跑会互相删空文件。
- `fetch-dist.py`：盯日志、找最新 dist、逐项校验、可选节能停机；`cvd-host_package.tar.gz` 哈希一致时直接复用，省 858 MB 回传。
- `--variant user`：lunch 目标不再写死 userdebug（已实测 `lunch openwsa_x86_64-aosp_current-user` 得到 `TARGET_BUILD_VARIANT=user`）。
- `ecs-bandwidth.py start --wait-ssh`：起机后等到 22 端口可连再打印 ssh 目标。

## 未完成

- **WHP 验收**：已完成，见[第八批验收](2026-12-04-image-batch-8-acceptance.md)。通过：启动、默认语区中文、`http_proxy=:0`、`eth0 … VALIDATED`、音频输出设备、microG 的 `signingInfo` 假装（`legacy=signing=fake`）。未通过：摄像头 DAC（odm 规则没进镜像）与蓝牙（应用在 `com.android.bt` APEX 里，`PRODUCT_PACKAGES` 过滤不掉，崩溃循环仍在）。冷启动 31.0 s，空闲 CPU 2.19%（宿主侧本实例进程树）。两项未通过已并入[会话 2](2026-12-04-remaining-build-plan.md)，摄像头那条的代码改动已提交，等下一轮构建证实。
- **`user` 变体的磁盘**：`out/soong/.intermediates` 111 GB，其中 `android_x86_64*` 变体目录约 49 GB；切 `user` 预计再加 45–55 GB，当前空闲 99 GB，编前应先删旧 dist 并把 ccache 上限压到 12 GB 左右，或者扩盘。
- **`--no-microg` 对照**：第 17 项空闲归因需要，未在本轮实例里编；并入会话 2。
