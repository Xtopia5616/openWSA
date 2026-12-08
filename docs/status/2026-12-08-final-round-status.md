# 最终封版轮进度与交接（2026-12-08）

> 规划与验收清单见 [2026-12-06-final-image-plan.md](2026-12-06-final-image-plan.md)；镜像对外契约见 [image-interface.md](../design/image-interface.md)。本文件只记“已经做到哪、下一步做什么”，不重复计划里的理由。

## 一、代码与脚本已落地

| 项 | 落点 | 状态 |
|---|---|---|
| 镜像身份 1.1.0 | `image/device/openwsa_x86_64/openwsa_x86_64.mk`、`image/aosp17.sh`（preflight 与构建末断言）、`image/tests` | 完成 |
| 摄像头 `.v4l2` APEX + 外接配置 | `image/prepare-whp.py`、`BoardConfig.mk`、`image/device/openwsa_x86_64/external_camera_config.xml` | 完成 |
| 摄像头 mmap / 重启触发器 / 默认 mjpg | `guest/agent/jni/agentbridge.c`、`V4l2Sink.java`、`CameraStream.java`、`image/device/openwsa_x86_64/openwsa.rc`、`property.te`/`property_contexts` | 完成 |
| 共享目录 FUSE 直挂 | `guest/sharefs/`（`openwsa_sharefs.cpp`、`.rc`、`Android.bp`、sepolicy），`aosp17.sh` stage/preflight/产物断言 | 完成 |
| NativeBridge 三态解耦 | `aosp17.sh` 删除静态属性；`openwsa.rc` early-init 按 `ro.boot.openwsa.native_bridge` 写；`prepare-whp.py --native-bridge`；`openwsa run --native-bridge` | 完成 |
| 多窗口 IME / 焦点 / 横向滚轮 | `WindowSession.java`、`ImeService.java`、`WindowHost.java`、`window.rs`、crosvm `0030` 补丁 | 完成，待实机 |
| 代理热更新 | `AgentService.agent_version`、`bridge.rs` 状态解析、宿主升级提示、`APK_INSTALL` | 完成 |
| 封版驱动与火种包 | `tools/cloud/final-build.sh`、`final-build-local.sh`、`prep-build-host.sh`、`pack-seed-bundle.sh`、`windows-build-host.ps1`/`.sh` | 完成 |
| 本地分区重打包 / libndk 注入 | `image/repack-partition.sh`、`tools/compat/install-libndk.sh` | 完成，未实跑 |

## 二、2026-12-08 本地验证

- `cargo test --offline --all-targets`：155 通过；`cargo clippy --offline --all-targets -- -D warnings`、`cargo fmt --check` 干净。
- `python image/tests/test_image_scripts.py`：67 通过；`python -m unittest discover -s tools/cloud/tests`：32 通过（Windows 与 WSL Linux 下各跑一遍）。
- `bash -n` 覆盖 `image/aosp17.sh` 与 `tools/cloud/*.sh`。
- `guest/sharefs/openwsa_sharefs.cpp` 用临时 stub `android/log.h` 做 `-fsyntax-only -Wall -Wextra -Werror`，通过（Android 头文件与 NDK 差异仍以云端 `m openwsa_sharefs` 为准）。
- 代理预编译 `SHA256SUMS` 与 `guest/agent/build/openwsa-agent.apk` 一致。
- WSL `~/openwsa-kernel/out/kernel-openwsa.Gtevbi` 经 `image/kernel.sh verify`：`6.12.74-android16-6-g5d97738d6b33`，132 模块。

## 三、WSL 本机构建输入（已就位）

- 仓库：直接用 `/mnt/d/Workspace/openWSA` 的检出。
- 内核产物：`~/openwsa-kernel-dist` → `~/openwsa-kernel/out/kernel-openwsa.Gtevbi`（符号链接）。
- 代理预编译：`~/openwsa-agent-prebuilts`，`sha256sum -c` 通过。
- microG：`~/.cache/openwsa/microg`，由 `image/microg/fetch.py` 下载并校验。

## 四、尚未执行（按顺序）

1. **提交工作区**：82 个修改 + 23 个新文件，按启动器、客机代理、镜像、云构建、文档分组提交；云端只能按文件 rsync，`git clone` 会丢新文件。
2. **同步 AOSP 源码**：`OPENWSA_DIGITALIS_SOURCE=1 OPENWSA_REPO_JOBS=4 bash image/aosp17.sh sync ~/openwsa-aosp17`，约 119 GiB。
3. **构建输入复核**：`bash image/kernel.sh verify ~/openwsa-kernel-dist`、`sha256sum -c ~/openwsa-agent-prebuilts/SHA256SUMS`、`ls ~/.cache/openwsa/microg`。
4. **双变体构建**：本机 `bash tools/cloud/final-build-local.sh`（顺序 user/userdebug），或云端 `final-build.sh`；首次会跑 stage、preflight 与全量编译。
5. **13 项验收**：按计划第六节逐项跑 `user` 与 `userdebug`。
6. **发行包**：本机构建 `crosvm.exe` 与 `gfxstream_backend.dll`，再用 `pack-release.ps1` 打 `win64-media.zip` / `win64-bundle.zip`。

## 五、需要实机或云端才能确认

- `openwsa_sharefs` 的 `fuse:filesystem`、`mediaprovider_app fuse:*` 是否撞 AOSP neverallow：只能靠 `m system_ext_sepolicy.cil`。
- 多窗口 IME 的焦点同步依赖 `WindowHost.focusGuestDisplay` 反射 `focusTopTask`；若该 API 名与镜像不符会被静默跳过，验收时要专门看“点击应用窗口后输入法是否跟随”。
- `focusTopTask(int)` 与 `IActivityTaskManager` 的兼容性、`setDisplayImePolicy(displayId, 0)` 在 `user` 变体上的权限完整性。
- Windows 构建机默认 Ubuntu 22.04（AOSP 17 基线为 22.04+），与云端 24.04 流程并行存在；同一轮不要混用。
