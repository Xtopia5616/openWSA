# 客机分辨率跟随宿主窗口：验收记录（0.2.4）

本记录对应「拖动 crosvm 窗口 → 客机分辨率跟着变、界面元素保持物理大小、看到更多内容」这项功能。诊断结论见[诊断记录](2026-12-11-display-follow-diagnosis.md)。

结论：**镜像侧修复未验收。** 修复补丁已经写好并通过 `git apply --check`，但双变体镜像没有重建（构建机不可用，原因见末节），所以 900×1000 / 1400×900 的正式验收、连拖十次与最大化/还原都没有在修好的镜像上跑过。下面把「已经测到的」与「还没测的」分开写，不把未测项写成通过。

## 一、已经测到的

测试对象：本机已安装实例（`%LOCALAPPDATA%\OpenWSA`），镜像 `1.1.0`（`android-17.0.0_r2`，`userdebug`），启动器为 0.2.4 的构建（`--display-follow` 只发热插拔通路），crosvm 带 `0031`–`0033`。

启动命令：

```powershell
.\openwsa.exe run --no-boot-probe --logcat --log-dir <dir>
# 另起后台：
python tools\m0\console.py '\\.\pipe\openwsa-console-<id>' <script> --watch <watch>
```

| 步骤 | 结果 |
|---|---|
| 窗口 720×1600（启动尺寸） | `cat /sys/class/drm/card0-Virtual-1/modes` 首项 `720x1600`；HWC/SF 的 `activeMode` 为 `720x1600` |
| 窗口改成 900×1000 客户区 + `gpu resize-display --width 900 --height 1000` | 命令返回 `displays updated`；connector `status=connected`，`modes` 首项变为 `896x1000` |
| 同一时刻的 SurfaceFlinger | `activeMode` 仍是 `720x1600`，`mBaseDisplayInfo` 仍是 `real 720 x 1600`；`dumpsys display` 里 `supportedModes` 只有 720×1600 一项 |
| HWC 日志 | 只对显示 1–15 打印 `checkAndHandleHotplug: display:N was disconnected.`，**没有 display:0 的 hotplug 行**；随后 `Commit:51: atomic commit failed: Invalid argument` 持续出现 |
| 重启 HWC 与 SurfaceFlinger 之后 | `activeMode` 变成 `896x1000`，`mBaseDisplayInfo` 的 `real`、`app`、`largest app` 都是 896×1000，`density 320` |

这组数据把退回层钉在客机 HWC 的运行期热插拔路径上（详见诊断记录第二、三节）。

## 二、还没测的（阻塞项）

| 项 | 状态 |
|---|---|
| 双变体镜像重建（`OPENWSA_VARIANTS=user,userdebug tools/cloud/final-build.sh`） | **未执行。** 账户余额不足：`RunInstances` 与 `DryRun` 都返回 `InvalidAccountStatus.NotEnoughBalance`；东京区 `Zone.NotOnSale` 无在售机型；控制台仅有一台 2 vCPU / 4 GiB 的旧实例，编不动 AOSP |
| 0.2.4 发行包 | 已生成（`dist/v0.2.4`，四个包 + `SHA256SUMS.txt`，逐项复核 0 处不匹配）。`vmm-crosvm` 包用的是带 `0033` 的 `.m1/crosvm-025` 构建（`gpu resize-display` 可用）；`media` 包是当前安装实例里的镜像，**不含** HWC 补丁 |
| 900×1000 / 1400×900 两种窗口的 `mBaseDisplayInfo` 跟随 | 未测（需要修好的镜像） |
| 应用重排（同样的 dp、更多内容） | 未测 |
| 连续拖十次不崩 | 未测 |
| 最大化 / 还原 | 未测（旧镜像上试过 `add-displays`/`remove-displays` 的等价路径，主显被移除时 SurfaceFlinger 直接 `SIGABRT`，见下） |
| 复测 `0032` 的等比铺满与 320 dpi | 320 dpi 已在本次会话确认（`density 320` 未变）；等比铺满沿用 0.2.4 CHANGELOG 的实测，未重测 |
| 代理 v4 进镜像 | 未做。`guest/agent/build-agent.ps1` 的预编译包（`.artifacts/openwsa-agent-prebuilts`，versionCode 4）已生成，`stage --agent` 会在镜像重建时带上；当前安装实例里客机仍报 `agent_version 4`（用户 userdata 已升级），镜像内仍是 v3 |

### 顺带排除掉的两条宿主侧做法

为了减少对镜像的依赖，先试了两条纯宿主通路，都不成立，记在这里避免重复尝试：

1. **`gpu remove-displays` + `gpu add-displays` 让 HWC 走连接路径。** `remove-displays --display-id 0` 返回 `displays updated`，但客机 `SurfaceFlinger` 随即 `SIGABRT`（`dmesg`：`init: Service 'surfaceflinger' (pid 2210) received SIGABRT`，`VIRTUAL_DEVICE_DISPLAY_POWER_MODE_CHANGED display=0 mode=OFF`，紧接着 `drm:virtio_gpu_dequeue_ctrl_func *ERROR* response 0x1202 (command 0x103)`），整机进入 system_server 重启循环。主显不能在运行期被摘掉。
2. **靠 HWC 重启让新模式生效。** `stop/start vendor.hwcomposer-3` 后再 `setprop ctl.restart surfaceflinger` 确实能切到 896×1000（上表最后一行），但代价是 zygote 与所有应用重启，不能作为拖动窗口的常规路径。

## 三、补丁

| 位置 | 内容 |
|---|---|
| `image/patches/device/generic/goldfish/0001-openwsa-hwc3-report-mode-changes.patch` | HWC3 把「连接状态未变、模式变了」上报为连接事件（`kModeChanged`），SurfaceFlinger 走 `HotplugStatus::Reconnected` 重读 configs；重连时先销毁再重建 HWC 内部的 `Display`，否则重读到的还是启动时的旧 config，且 `mDisplays.emplace` 会在重复键上 `std::terminate` |
| `crates/launcher/src/vm/display_sync.rs` | `--display-follow` 只发 `gpu resize-display`，删掉 `DISPLAY_SIZE`（forced size）通路与对应的命令管道参数 |
| `vmm/crosvm/0033-windows-gpu-display-guest-resize.patch` | 无改动，继续提供 `gpu resize-display` 与宿主投影框同步 |
| `image/tests/test_image_scripts.py` | 新增断言：补丁覆盖三个文件、上报条件为 `change != kDisconnected`、比较项含模式 blob |

本地校验：

- `python -m unittest image.tests.test_image_scripts` → 71 项通过（含新增的一项）。
- `cargo test --release -p openwsa-launcher` → 168 项通过。
- `git apply --check` 在 `device/generic/goldfish`（`android-17.0.0_r2`）上通过；C++ 没有在本机编译过。

## 四、构建恢复后要补做

1. 起构建机（Ubuntu 24.04、16 核 / 64 GB、≥600 GB 数据盘、按流量计费、当前带宽档位），按 [构建机准备](../../tools/cloud/README.md) 跑 `prep-build-host.sh --apply`。
2. `stage --agent` 带 `.artifacts/openwsa-agent-prebuilts`（代理 v4）、`image/kernel` 的 `kernel-dist` 与 `microg-cache`。
3. `OPENWSA_VARIANTS=user,userdebug tools/cloud/final-build.sh`，两个变体各约 2.5 小时；完后 `tools/cloud/ecs-bandwidth.py stop`，并用 `show` 确认 `Status=Stopped`、`StoppedMode=StopCharging`。
4. 用新 media 重跑本文件的「二、还没测的」整张表，把实测值补进来；连续拖十次与最大化/还原要留日志（`display-sync.log` 与客机的 `RanchuHwc: … mode changed` 行）。
