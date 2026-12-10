# 客机分辨率跟随宿主窗口：诊断结论（2026-12-11）

拖动 crosvm 窗口之后客机分辨率不跟随，退回发生在哪一层、证据是什么、改在哪里，都记在这份文件里。取证用已安装实例（`%LOCALAPPDATA%\OpenWSA`，镜像 `1.1.0` / `android-17.0.0_r2`，`userdebug`）和 0.2.4 的启动器，只走了 virtio-gpu 热插拔这一条通路。

## 一、结论

**退回发生在客机的 HWC（hwcomposer.ranchu，HWC3），不在内核、不在 SurfaceFlinger、也不在 gfxstream composer。**

| 层 | 结果 |
|---|---|
| 宿主 crosvm / virtio-gpu | `gpu resize-display` 更新扫描输出模式并置 `scanouts_updated`，返回 `displays updated` |
| 内核 virtio-gpu DRM | 新首选模式到达 connector，`card0-Virtual-1/modes` 首项从 `720x1600` 变成 `896x1000` |
| 内核 → 用户态（HPD） | uevent `HOTPLUG=1` 到达，`DrmEventListener` 唤醒 `DrmClient::handleHotplug()` |
| 客机 HWC | `DrmDisplay::checkAndHandleHotplug()` 把新模式重设到 CRTC，却返回 `kNoChange`，`DrmClient` 因此**不上报 hotplug 事件** |
| SurfaceFlinger | 收不到连接事件 → 不重读 display configs → 继续用 720×1600 提交，原子提交返回 `EINVAL` |
| gfxstream composer | 本镜像**没有**使用它（`getprop` 与二进制路径都指向 ranchu），0.2.4 的「gfxstream composer 退回启动尺寸」归因不成立 |

SurfaceFlinger 本身支持「保持连接、模式变了」这条路径：`HWComposer::onHotplugConnect()` 对已知 HAL 显示返回 `HotplugStatus::Reconnected`，`SurfaceFlinger::processHotplugConnect()` 在该状态下保留同一个 `PhysicalDisplayId`、重建 `displayModes` 并把 `activeMode` 换成新的（`frameworks/native` 的 `android-17.0.0_r2`）。缺的只是 HWC 把这个事件发出去。

## 二、证据

### 1. 内核拿到了新模式，HPD 也到了

窗口 720×1600 时客机侧：

```
$ cat /sys/class/drm/card0-Virtual-1/status
connected
$ cat /sys/class/drm/card0-Virtual-1/modes
720x1600
720x1600
1920x1200
...
```

把窗口改成 900×1000 客户区，再发 `crosvm gpu resize-display <ctl> --display-id 0 --width 900 --height 1000`（返回 `displays updated`）之后：

```
$ cat /sys/class/drm/card0-Virtual-1/modes
896x1000
896x1000
1920x1200
```

首项已经是新尺寸（896 是宿主模式记录里的宽度，见第五节）。同一时刻的 dmesg 没有 virtio-gpu 报错，说明 `GET_DISPLAY_INFO` 已经换成新模式。

### 2. HWC 把它当成「无变化」，于是 SurfaceFlinger 什么都没收到

`logcat` 里 `RanchuHwc` 在收到 HPD 后只做了一件事——把显示 1–15 判定成断开：

```
12-10 23:44:16.929  567  714 I RanchuHwc: checkAndHandleHotplug: display:1 was disconnected.
...
12-10 23:44:16.930  567  714 I RanchuHwc: Hotplug disconnecting display:1
12-10 23:44:16.930  567  714 E RanchuHwc: destroyDisplayLocked: display:1 no such display?
...
12-10 23:44:16.930  637  637 E SurfaceFlinger: onHotplugDisconnect failed for HWC display 1: Invalid HWC display
```

**没有任何 `display:0` 的 hotplug 行**：主显既没被判定为连接、也没被判定为断开，SurfaceFlinger 因此完全没有回调。紧接着是持续失败：

```
12-10 23:44:16.948  567 1337 E RanchuHwc: Commit:51: atomic commit failed: Invalid argument
12-10 23:44:16.948  567 1337 E RanchuHwc: flush: failed to flush to display.
12-10 23:45:00.075  567 1337 E RanchuHwc: Commit:51: atomic commit failed: Invalid argument
```

`EINVAL` 的含义与代码一致：CRTC 已经被 `onConnect()` 换成新的 mode blob，而 SurfaceFlinger 仍在按旧的 720×1600 framebuffer / config 提交。

SurfaceFlinger 侧确认仍在旧模式：

```
$ dumpsys SurfaceFlinger | grep activeMode
    activeMode={id=0, hwcId=0, resolution=720x1600, vsyncRate=60.00 Hz, dpi=320.00x320.00, ...}
$ dumpsys display | sed -n '/mBaseDisplayInfo/,+1p'
    mBaseDisplayInfo=DisplayInfo{... real 720 x 1600 ... supportedModes [{id=1, width=720, height=1600, ...}]}
```

### 3. 重启 HWC 与 SurfaceFlinger 后新模式立刻生效

同一个 VM、同一份 media，只把两个服务重启一次：

```
$ stop vendor.hwcomposer-3; start vendor.hwcomposer-3
$ setprop ctl.restart surfaceflinger
$ dumpsys SurfaceFlinger | grep activeMode
    activeMode={id=0, hwcId=0, resolution=896x1000, vsyncRate=60.00 Hz, dpi=320.54x321.52, ...}
$ dumpsys display | sed -n '/mBaseDisplayInfo/,+1p'
    mBaseDisplayInfo=DisplayInfo{... real 896 x 1000 ... supportedModes [{id=1, width=896, height=1000, ...}]}
```

这组对照把责任层钉死在 HWC 的**运行期**热插拔路径上：初始化路径（`findDisplays` → `Display::init`）读得到新模式，热插拔路径不上报。

### 4. 镜像里跑的是 ranchu HWC，不是 gfxstream composer

```
$ getprop | grep -i hwcomposer
[init.svc.vendor.hwcomposer-3]: [running]
[ro.boot.hardware.hwcomposer]: [ranchu]
[ro.boot.hardware.hwcomposer.display_finder_mode]: [drm]
[ro.vendor.hwcomposer.display_framebuffer_format]: [rgba]
$ ls /apex/com.android.hardware.graphics.composer@1/bin/hw/
android.hardware.graphics.composer3-service.ranchu
```

服务二进制里的源文件字符串是 `device/generic/goldfish/hals/hwc3/Main.cpp`，日志标签 `RanchuHwc`。`ro.vendor.hwcomposer.mode` 与 `ro.boot.qemu.display.0.configs` 都是空，因此主显走 DRM finder（`findGoldfishPrimaryDisplay` 的 `ro.boot.qemu.display.0.configs` 分支未启用）。

### 5. 旧归因为什么不成立

- 0.2.4 的 CHANGELOG 写「gfxstream composer 收到新 virtio-gpu 模式后退回 720×1600、并按 720×1600 重建交换链」。交换链确实会按 720×1600 重建（宿主侧 gfxstream 跟随客机 scanout），但原因是客机 HWC/ SurfaceFlinger 根本没换模式——不是 gfxstream composer 把模式顶回去。
- 另一条「把 `wm size` 与热插拔叠加后虚拟机退出」：`wm size` 走 `setForcedDisplaySize`，与 DRM 模式是两套东西，叠加时 SurfaceFlinger 会先按 forced size 改 config、再被 HWC 的旧 config 拉回，冲突本身就来自同一个 HWC 缺陷。本次只走热插拔，不再引入 forced size。

### 6. 宿主侧模式的宽度来自 crosvm 的取整

`--width 900` 之后内核 connector 的首选模式是 `896x1000`，不是 `900x1000`：crosvm 的 `DisplayMode::Windowed` 在 `virtio_gpu` 里按 64 像素对齐宽度（`round_down(900, 64) = 896`）。所以客机分辨率是 896×1000，宿主投影框是 900×1000——两者差 4 像素，由投影框的等比适配吸收，不影响「按新尺寸重排」。验收记录里按实际值写。

## 三、改在哪里

补丁落在客机 HWC：`image/patches/device/generic/goldfish/0001-openwsa-hwc3-report-mode-changes.patch`（做法同现有的 camera、avc 补丁，`aosp17.sh stage` 打到 `device/generic/goldfish`）。

1. `DrmDisplay::checkAndHandleHotplug()` 在「原本连接、现在仍连接」时比较**模式**（blob id、宽、高），不只是连接状态；模式变了就重设 CRTC 并返回新枚举值 `kModeChanged`。比较在 `mConnector->update()` 之后重新取 `getDefaultMode()` 做，避免用已重建的旧指针。
2. `DrmClient::handleHotplug()` 把 `kModeChanged` 与 `kConnected` 一样上报为连接事件（`connected = change != kDisconnected`）。SurfaceFlinger 收到后走 `HotplugStatus::Reconnected`：保留 display id、重读 configs、按新模式重排。
3. `ComposerClient::handleHotplug()` 在连接分支先 `destroyDisplayLocked(displayId)` 再 `createDisplayLocked()`，并把 `createDisplayLocked()` 的 `mDisplays.emplace(...)` 改成 `mDisplays[displayId] = ...`。第二条是必须的：重连事件到达时 display 0 **已经存在**，原来的 `emplace` 撞上同一个键会走 `std::terminate`；即使不掉，SurfaceFlinger 随后通过 `getDisplayConfigurations()` 读到的也还是 HWC 里那份启动时的旧 config。`destroyDisplayLocked()` 对不存在的 id 只打印一行 `no such display?` 并返回 `BadDisplay`，首次连接与热插拔断开路径因此不受影响。

内核与宿主都不需要改：HPD 与新首选模式在内核侧已经正确。

## 四、宿主侧只保留一条通路

`--display-follow` 现在只发 `gpu resize-display`：`crates/launcher/src/vm/display_sync.rs` 里删掉了发 `DISPLAY_SIZE`（`setForcedDisplaySize`，等价 `wm size`）的那段，`DisplaySyncConfig` 也不再带命令管道。客机分辨率只由 virtio-gpu 热插拔驱动，密度固定为预设值（Phone 为 320），窗口变大即看到更多内容。

## 五、待办与已知限制

- 本结论文档写作时，构建机没有可用实例：账户余额不足（`RunInstances` 返回 `InvalidAccountStatus.NotEnoughBalance`），东京区无在售机型，只有一台 2 vCPU 的旧实例。双变体镜像重建与 900×1000 / 1400×900 的正式验收因此未完成，见 [验收记录](2026-12-11-display-follow-acceptance.md)。
- HWC 补丁只在本仓库的 `android-17.0.0_r2` 对应源码上做过 `git apply --check`，C++ 侧没有在本机编译过；第一次镜像构建会暴露编译问题。
- `wm size` 仍可用，但与热插拔同时使用会把客机拉回 forced size；`--display-follow` 不再触发它。
