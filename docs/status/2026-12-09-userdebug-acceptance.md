# 2026-12-09 userdebug 镜像验收（云构建机第一轮）

本记录对应 **android-17.0.0_r1（`5bc9a7ce`）** 在自建云构建机（DL360，2×E5-2696 v4 / 88 线程 / 125 GiB / NVMe 916 GB，Ubuntu 22.04.5）上的一次完整 `userdebug` 构建与启动验收。此前的构建都在阿里云 ECS 上完成，这是换到自建机器后的第一轮。

## 构建与产物

| 项 | 值 |
|---|---|
| 构建命令 | `tools/cloud/build-image.sh --variant userdebug`（`OPENWSA_BUILD_JOBS=24`） |
| 内核 | `image/kernel.sh` 产物，`Kernel release 6.12.74-android16-6-g17d50baab172`，132 个模块 |
| 耗时 | 2 h 14 min，173,134 步 |
| 布局校验 | `Cuttlefish archive layout verified.`（六个镜像 + host 包四项） |
| 镜像 | `openwsa_x86_64-img-builder.zip`，1,152,651,562 B，`a1e0491c5d65ea6259cdc8270ad6127d2afef4049626a7be22638d776ad7664a` |
| 宿主包 | `cvd-host_package.tar.gz`，898,822,358 B，`dc94f0452b851d4a844ee910bb8aa7a4cd6d2b5f0916d71eecdd5aeca5c47705` |

产物落在本机 `.artifacts/image-userdebug/`，两个文件的 SHA256 与构建机侧逐字节一致。

## 启动验收（crosvm WHP，gfxstream）

启动参数：`-GpuMode gfxstream-guest-angle -DisplayPreset Legacy -Cpus 2 -MemoryMiB 4096`，挂载 `os.cdisk`、`persistent.cdisk` 与只读探针盘。

| 项 | 结果 |
|---|---|
| 启动耗时 | **28.42 s** 到 `sys.boot_completed=1`（最近三次 28.4 / 50.8 / 62.6 s，首次冷启动最慢） |
| `sys.boot_completed` | `1` |
| API 级别 | `37`（Android 17） |
| 指纹 | `OpenWSA/openwsa_x86_64/openwsa_x86_64:17/CP2A.260605.016/eng.builde:userdebug/test-keys` |
| dm-verity | `ro.boot.veritymode = enforcing` |
| SELinux | `enforcing` |
| 内核 | `6.12.74-android16-6-g17d50baab172`，与 kernel-dist 一致 |
| Vulkan | **PASS** — `Virtio-GPU GFXStream (Intel(R) Arc(TM) B390 GPU)` |
| GLES | **PASS** — `ANGLE (Intel, Vulkan 1.4.313 (Virtio-GPU GFXStream…))` |
| 退出码 | vmm / console / stop 全 `0`，`valid: true`，无强制清理 |

宿主侧 gfxstream 日志同时给出 `Gfxstream initialized successfully!` 与 `VK_DRIVER_ID_INTEL_PROPRIETARY_WINDOWS`（驱动 `101.8860`），与客机探针一致。

## 验收过程中修掉的三个工具问题

1. **探针文件权限**：`dd if=/dev/block/vdb` 以 root 执行，产出的文件属主是 root，随后用 shell 身份跑 `chmod 755` 会失败（`Operation not permitted`），执行时报 `Permission denied`。修法是 `su 0 chmod`。
2. **探针盘符与文档不符**：`docs/status/2026-12-02-m2-cloud-build.md` 记的是 `vdc`，本次实测为 `vda`=系统盘（17,533,829,120 B）、**`vdb`=探针盘（141,312 B）**、`vdc`=persistent（1,310,720 B）。脚本已改为遍历 `/dev/block/vd?` 并按 ELF 魔数识别，不再硬编码盘符。
3. **探针输出不能只靠串口**：8250 输入侧没有流控，探针回显会被内核日志冲散（`getprop` 的返回值经常整行丢失），脚本里跑了一轮 `su 0 dmesg -n 1` 想让内核安静，结果控制台本身也静默了、`console.py` 等到超时。最终改为**结果走 logcat**（`log -t OWPROBE`），串口只用来下发命令。这一条对以后所有探针脚本都适用。

## 火种包（本地重打包）的一处前置条件

`tools/cloud/pack-seed-bundle.sh` 从 `out/target/product/openwsa_x86_64/` 取 `metadata/misc_info.txt`，
而现代构建把它放在 `out/dist-<variant>/misc_info.txt`，`PRODUCT_OUT` 顶层没有这份文件，
脚本会以 `# REQUIRED items not found: metadata/misc_info.txt` 拒绝生成。修法：
先 `cp out/dist-<variant>/misc_info.txt out/target/product/openwsa_x86_64/` 再打包。

两个变体的火种包差异只有 `misc_info.txt` 里约 10 行 AVB 指纹串（`user` / `userdebug`）
和随之重算的 `SHA256SUMS`；`keys/`、`sysroot/`、`super_empty.img`、各分区
`file_contexts` 完全一致。
3. **探针输出走串口会被冲散**：8250 输入侧没有流控，内核消息又会穿插在回显里，`getprop` 的返回值经常被切断。改为 `log -t OWPROBE` 写 logcat，结果完整可读。另外 `dmesg -n 1` 会让控制台彻底静默、脚本挂住，不要用。

## 未验项

- 触摸：本轮未加 `-WindowTouch`，窗口只显示画面。要触摸需补该参数（左键走 virtio-touch，右键/滚轮走 `OPENWSA_MOUSE_PIPE`）。
- 客机代理 vsock：直连启动路径没有宿主 agent 桥，`OpenWsaAgent` 反复报 `vsock connect cid=2 port=5000 失败: errno=104`，属预期；代理功能要由 `openwsa` 启动器提供。
- `user` 变体的验收见 [2026-12-09-user-acceptance.md](2026-12-09-user-acceptance.md)。
