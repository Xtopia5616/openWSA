# 分辨率跟随：当前进度与阻塞（2026-12-11）

目标：让客机分辨率稳定跟随宿主窗口（只走 virtio-gpu 热插拔，密度 320），出 0.2.4。本文件只写「现在做到哪、卡在哪、下一步照什么做」。

## 已完成并提交

提交 `1259a8e`（`guest: report ranchu HWC3 mode changes as reconnects`，带 DCO）：

1. **诊断**：退回层是客机 HWC（`hwcomposer.ranchu` / HWC3），不是内核、不是 SurfaceFlinger、也不是 gfxstream composer。证据在 [诊断记录](2026-12-11-display-follow-diagnosis.md)：内核 connector 首选模式已变成 `896x1000`、HPD 已到用户态，但 `DrmDisplay::checkAndHandleHotplug()` 重设 CRTC 后返回 `kNoChange`，SurfaceFlinger 收不到事件、继续按 720×1600 提交，`atomic commit failed: Invalid argument` 持续刷；重启 HWC + SurfaceFlinger 后新模式立即生效。
2. **补丁**：`image/patches/device/generic/goldfish/0001-openwsa-hwc3-report-mode-changes.patch`（模式按值比较 → `kModeChanged` → `DrmClient` 上报为连接事件 → SurfaceFlinger 走 `HotplugStatus::Reconnected`）。`git apply --check` 通过，`image/tests/test_image_scripts.py` 加了断言，71 项通过。
3. **宿主侧收敛**：`--display-follow` 只发 `gpu resize-display`，`DISPLAY_SIZE`（forced size）通路从 `display_sync.rs` 删掉；`cargo test -p openwsa-launcher` 168 项通过。
4. **文档**：`docs/README.md` 索引、`docs/design/guest-agent.md`、`vmm/crosvm/README.md`、CHANGELOG 0.2.4「已知问题」按实测重写（旧归因「gfxstream composer 退回启动尺寸」不成立），链接检查 0 个坏链。
5. **验收记录骨架**：[验收记录](2026-12-11-display-follow-acceptance.md)，已测项与未测项分开写。
6. **0.2.4 发行包**：`dist/v0.2.4` 四个包 + `SHA256SUMS.txt`，逐项复核无偏差；发布说明草稿在 `.work/notes-0.2.4.txt`（不进版本库）。注意 `pack-release.ps1` 的 `$CrosvmExe` 默认挑 `.m1/crosvm/release/crosvm.exe`（12-09 的旧构建，**没有** `0033`），这一版必须显式传 `.m1/crosvm-025/release/crosvm.exe`，已用 `gpu resize-display --help` 确认打包进去的二进制带该子命令。

## 阻塞（需要用户处理）

**没有可用的构建机，镜像重建与发版都做不了。**

- 阿里云账户余额不足：`RunInstances`（含 `DryRun`）返回 `InvalidAccountStatus.NotEnoughBalance`。
- 东京区 `Zone.NotOnSale`：`ap-northeast-1c` 无在售 16C/64G 机型（`DescribeAvailableResource` 在该区还反复 `IncompleteRead`）。
- 北京区能查到在售 `ecs.c7.4xlarge`（16C/32G）与 `ecs.g7.4xlarge`，但同样被余额拦住；`ecs.c6.4xlarge` 按量约 3.13 CNY/小时。
- 控制台上唯一在跑的实例 `[redacted]`（cn-beijing，`ecs.e-c1m1.large`，2 vCPU / 4 GiB）编不动 AOSP，**没有**离线截图或本地镜像。
- 本机 WSL2 只有 23 GiB 内存、1 TB 空闲盘，AOSP 17 全量构建按 AGENTS.md 需要 16 核 / 64 GB，未尝试。

因此未完成：双变体镜像重建、900×1000 / 1400×900 验收、连拖十次与最大化/还原、代理 v4 进镜像。**发版本身已经做了**（见上节第 6 条），发出去的是不含 HWC 补丁的镜像，这一点在 CHANGELOG 与发布说明里都写明了。

## 恢复后按这个顺序做

验收判据（新镜像）：`dumpsys display` 的 `mBaseDisplayInfo` 的 `real` 跟着窗口变（宽度按 crosvm 的 64 像素取整，900 → 896）；`logcat` 出现 `RanchuHwc: … mode changed: 720x1600 -> 896x1000` 且**没有** `atomic commit failed`；密度保持 320、应用重排；900×1000 与 1400×900 各一次，连续拖十次，最大化/还原各一次，虚拟机不退出。

1. **建机构建**（用户补足余额或在控制台开一台满足 AGENTS.md 要求的实例：Ubuntu 24.04、16 核 / 64 GB、≥600 GB 独立 ext4 挂 `/data`、`PayByTraffic`；带宽档位保持当前值不动）：
   ```bash
   # 仓库按文件 rsync 到 /data/builder/openwsa（排除 target/ .artifacts/ .work/），
   # 再传 kernel-dist/、agent-prebuilts/、microg-cache/ 到 /data/builder/
   sudo bash /data/builder/openwsa/tools/cloud/prep-build-host.sh --apply
   su - builder -c 'OPENWSA_DIGITALIS_SOURCE=1 OPENWSA_REPO_JOBS=4 bash /data/builder/openwsa/image/aosp17.sh sync /data/builder/openwsa-aosp17'
   ```
   `OPENWSA_DIGITALIS_SOURCE=1` 的同步在 30 Mbps 下要 9–10 小时（约 119 GiB），先算窗口再开机。
2. **确认补丁会进镜像**：`image/aosp17.sh preflight` 会对 `device/generic/goldfish` 跑 `git apply --check`；这是唯一会提前暴露 C++ 语法问题的地方（本机没有 AOSP 树，没能编译）。
3. **双变体封版**：
   ```bash
   su - builder -c 'OPENWSA_VARIANTS=user,userdebug setsid nohup /data/builder/openwsa/tools/cloud/final-build.sh >/dev/null 2>&1 &'
   python tools/cloud/fetch-dist.py --log /data/builder/logs/build-final.log --dest .artifacts/image-final --seed-bundle .artifacts/image-final/seed-bundle.tar.gz --stop
   ```
   每个变体约 2.5 小时；完了确认 `Status=Stopped` + `StoppedMode=StopCharging`。
4. **验收**（新 media 导出后换进安装目录）：`openwsa run --no-boot-probe --logcat --display-follow --dpi 320`，配合 `tools/m0/console.py` 的 `netshell`；窗口用 `.work/evidence1/resize-window.ps1`（EnumWindows 找 crosvm 客户区、SetWindowPos 到目标客户区，用 `pwsh` 跑才带 DPI 感知）。
5. **发版**（本轮已完成，只是 media 不含补丁）：镜像重建后重跑 `tools/installer/pack-release.ps1 -SkipBuild -CrosvmExe .m1/crosvm-025/release/crosvm.exe -GfxstreamDll .m1/gfxstream-clang21/gfxstream_backend.dll -MediaDir <.artifacts/whp-prepared>`，并把发布说明里「补丁未随本版发布」那段换成实测数据。
6. **验收记录**：把 [验收记录](2026-12-11-display-follow-acceptance.md) 的「二、还没测的」整表填上实测值，并把本文件的阻塞段替换成构建参数与耗时。

## 坑（这次踩到的，别再踩）

- 本地安装目录就是用户正在用的实例。crosvm 必须放在安装目录里运行；用 `--crosvm D:\...\.m1\crosvm-025\release\crosvm.exe` 会以 `os error 5` 打不开镜像磁盘。
- 同一份 media 只能有一个实例，并行起会 `os error 32`。收尾按进程名前缀杀干净（改名过的副本进程名也是 `crosvm-xxx`）。
- 显示窗口属于 `run-mp` 的子进程，不是启动器 spawn 的 VMM pid，要按进程树找。
- `--debug-shell` 的 `/dev/hvc5` 这次没打通：客机侧 `exec sh </dev/hvc5` 起来后，宿主连 `\\.\pipe\openwsa-shell-<id>` 一直拿不到 `id` 的输出。改用 AGENTS.md 记的串口通路有效：`openwsa run --no-boot-probe`（把 ttyS0 让给外部）→ `python tools\m0\console.py '<console_pipe>' <script> --watch <watch> --log <log>` → 脚本第一行 `netshell` 拉起 TCP 反连 shell，之后 `run <cmd>` 走它。**console.py 必须一次连接活到 VM 结束。**
- `gpu remove-displays --display-id 0` 会让客机 SurfaceFlinger `SIGABRT` 并进入 system_server 重启循环；主显不能在运行期摘掉。
- 客机 logcat 的中文是乱码（`mBaseDisplayInfo=DisplayInfo{"������Ļ"`），看 `dumpsys` 时按 ASCII 字段（`real`、`app`、`density`）判定，别依赖显示名。
- `--dpi 320` 与 `--display-follow` 同时给才符合验收口径；`--dpi auto` 已经是预设密度，不必再乘宿主缩放。
