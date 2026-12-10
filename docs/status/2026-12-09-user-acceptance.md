# 2026-12-09 user 镜像验收（云构建机第一轮）

本记录对应同一封版轮在自建云构建机（DL360）上构建的 **`user` 变体**，构建 ID `CP2A.260605.016`，产物来自 `out/dist-user`。启动验收用 Windows 侧的 crosvm WHP + gfxstream，流程由 `tools/m2/accept.ps1` 固化，这次是它第一次实跑。同日 `userdebug` 的验收见 [2026-12-09-userdebug-acceptance.md](2026-12-09-userdebug-acceptance.md)。

结论：**11 项判据全部 PASS**。与 userdebug 的差异集中在构建变体本身（`user`、`ro.debuggable=0`、指纹段、产物 SHA256）；API 级别、内核、dm-verity、SELinux 与 GPU 栈一致。

## 构建与产物

| 项 | 值 |
|---|---|
| 构建命令 | `tools/cloud/build-image.sh --variant user`（DL360，`/data/builder/logs/build-user.log`） |
| 耗时 | 2 h 39 min（12:13:14 → 14:51:57），主 ninja 2 h 8 min / 170,154 步 |
| 内核 | `Kernel release 6.12.74-android16-6-g17d50baab172`，131 个模块（system_dlkm 90 / vendor_dlkm 33 / vendor_ramdisk 11） |
| 打包校验 | `Cuttlefish build verified`；zip、host 包、`source-manifest.xml`、`applied-patches.txt` 均 `OK` |
| 镜像 | `openwsa_x86_64-img-builder.zip`，1,140,915,730 B，`ff63f5331b7d0d69a624a0d9faea83e63b8f10a93884fa5c623652367d96e3bc` |
| 宿主包 | `cvd-host_package.tar.gz`，898,798,780 B，`47e1e7329b4adebdc263165dfea62deb4ae645daac77364041edb7d8d5d42311` |
| 火种包 | `seed-bundle-user.tar.gz`，2,075,132 B，`e648c2189d194ba5f074ecac61600304caa0b011d0a5e06ad4ad3b6b88c11e2e`；包内 `SHA256SUMS` 全部通过，`misc_info.txt` 的 AVB 指纹是 `:user/test-keys` |

产物落在本机 `.artifacts/image-user/`。两个大文件的 SHA256 与构建机 `out/dist-user` 侧 `sha256sum` 逐字节一致；火种包从 `/data/builder/seed-bundle.tar.gz` 取回后按包内清单复核。

## 启动验收（crosvm WHP，gfxstream）

启动参数：`-GpuMode gfxstream-guest-angle -DisplayPreset Legacy -Cpus 2 -MemoryMiB 4096`，挂载 `os.cdisk` 与 `persistent.cdisk`（2 vCPU / 4 GiB）。验收命令：

```powershell
cd D:\Workspace\openWSA
pwsh -File tools\m2\accept.ps1 `
  -Image .artifacts\image-user\openwsa_x86_64-img-builder.zip `
  -HostPackage .artifacts\image-user\cvd-host_package.tar.gz `
  -KernelDist .artifacts\kernel-dist `
  -GfxstreamLibDir .m1\gfxstream-clang21 `
  -Variant user
```

| 项 | 结果 |
|---|---|
| 启动耗时 | **59.87 s** 到 `sys.boot_completed=1`（内核时间 57.09 s，首次冷启动；userdebug 三次为 28.4 / 50.8 / 62.6 s，同为首次最慢） |
| `sys.boot_completed` | `1` |
| API 级别 | `37`（Android 17） |
| 指纹 | `OpenWSA/openwsa_x86_64/openwsa_x86_64:17/CP2A.260605.016/eng.builde:user/test-keys` |
| dm-verity | `ro.boot.veritymode = enforcing`（来自镜像 vbmeta，digest `fc547aaf…37b04c`）；启动时建了 8 张 verity 表，无 verity 校验错误（vbmeta 的 2 条 `OK_NOT_SIGNED` 回退与 userdebug 相同） |
| SELinux | `enforcing`（4.85 s 内核审计 `enforcing=1 old_enforcing=0 … lsm=selinux`） |
| 内核 | `6.12.74-android16-6-g17d50baab172`，与 `kernel-dist` 一致 |
| Vulkan | **PASS** — logcat：`Vulkan 1.4.313 (Virtio-GPU GFXStream (Intel(R) Arc(TM) B390 GPU) (0x0000B080))` |
| GLES | **PASS** — logcat：`ANGLE (Intel, Vulkan 1.4.313 (Virtio-GPU GFXStream (Intel(R) Arc(TM) B390 GPU) (0x0000B080)), Intel-26.0.99)`，`OpenGL ES 3.2 (ANGLE 2.1 …)` |
| 宿主 gfxstream | `Gfxstream initialized successfully!`；`Selecting Vulkan device: Intel(R) Arc(TM) B390 GPU, Version: 1.4.348` |
| 退出码 | vmm / console / stop 全 `0`，`valid: true`，无强制清理 |

运行日志：`.artifacts/accept/run-20261209-171056/20261209-171056-85b06f9271ca46c5bdbae602ec7cd9e8/`；结果文件：`.artifacts/accept/accept-result.json`（`passed=11, failed=0`）。

## 判据调整：user 构建没有 console shell，也没有 su

原 `accept.ps1` 的可行前提是 userdebug 的 ttyS0 console shell。`user` 变体不成立：

- 镜像 `vendor_boot` 的 `prop.default`：`ro.build.type=user`、`ro.debuggable=0`；
- `installed-files.txt` 里没有 `/system/bin/su`（`toybox`、`sh`、`getprop` 都在，列表完整）；
- `init.rc` 的 console 服务只在 `on init && property:ro.debuggable=1` 时启动。

实跑印证：`console.out.log` 里 `console:/` 提示出现 **0 次**，但 `[ 57.085337] init: processing action (sys.boot_completed=1)` 正常到达。也就是说串口能看启动过程，不能执行命令。

因此本次验收把判据换成不依赖客机 shell 的来源（脚本里已固化）：

- **属性**：`tools/m2/image-props.py` 从 prepare-whp 产出的 `initrd.img` 里读 `prop.default` 与 bootconfig（veritymode 由镜像 vbmeta 生成）。这些就是客机启动时加载的属性文件。
- **VULKAN / GLES**：取 `logcat` 里 SurfaceFlinger / ANGLE 的 Vulkan、GLES 设备行，并用宿主 `main_stdout.log` 的 gfxstream 日志交叉核对。探测由 SurfaceFlinger 发起，不是探针二进制的独立 `VkInstance`，但走的是同一套 gfxstream/ANGLE 栈，设备名、驱动版本与 userdebug 的 OWPROBE 行一致。
- **SELinux**：bootconfig 未设 `androidboot.selinux=permissive`，logcat 无 `permissive=1`，内核审计给出 `enforcing=1`。
- **dm-verity**：bootconfig `androidboot.veritymode=enforcing`，启动时 8 张 verity 表建好且无校验错误。

## 与 userdebug 的差异

### 应当不同

| 项 | user | userdebug |
|---|---|---|
| `ro.build.type` / `ro.debuggable` | `user` / `0` | `userdebug` / `1` |
| 指纹尾段 | `…:user/test-keys` | `…:userdebug/test-keys` |
| 镜像 zip | 1,140,915,730 B，`ff63f533…d96e3bc` | 1,152,651,562 B，`a1e0491c…6ad7664a` |
| 宿主包 | 898,798,780 B，`47e1e732…5d42311` | 898,822,358 B，`dc94f045…a5c47705` |
| 火种包 | `seed-bundle-user.tar.gz`，2,075,132 B（`misc_info` 为 `:user`） | 同名格式的 userdebug 火种包，差异只在 `misc_info.txt` 的 AVB 指纹串与重算的 `SHA256SUMS` |
| vbmeta digest | `fc547aaf68999aff6959e030dfc4f26aa25ed482ef9ff209e3c8bc75f737b04c` | `3f797e5b09593eb03212653c999544f1c82b6d69f7db9b0a96a40591302e40f0` |
| 客机命令通道 | 无 console shell、无 `su` | console shell 可用，`su 0` 可用 |

### 必须相同（本次实测一致）

| 项 | 两变体共同值 |
|---|---|
| API 级别 / 版本 | `37` / Android 17 |
| 内核 | `6.12.74-android16-6-g17d50baab172` |
| dm-verity | `enforcing` |
| SELinux | `enforcing` |
| GPU 设备与驱动 | `Virtio-GPU GFXStream (Intel(R) Arc(TM) B390 GPU)`；ANGLE 2.1 / Vulkan 1.4.313；宿主 Intel 驱动 `1.4.348` |
| 退出码 | vmm / console / stop 全 `0`，`valid: true` |
| 启动路径 | console 只等 `sys.boot_completed=1`，logcat 走 hvc2，gfxstream 直上屏 |

## 验收过程中修掉的工具问题

`accept.ps1` 第一次实跑前修了 6 处；除第 3 条要工作目录落在 `.m2` 下才触发外，其余都会必现失败或必现判 FAIL：

1. **`assemble_cvd` 的 CheckNoTTY**：从终端启动时 stdin 是 tty，直接 abort（`stdin was a tty, expected to be passed the output of a previous stage`）。命令里加 `< /dev/null`。
2. **`prepare-whp.py` 输出目录**：脚本自己创建输出目录，预先 `mkdir -p` 会让它 `FileExistsError`。去掉预建。
3. **工作目录的完整性标签**：`.m2` 带 Low 完整性标签与沙箱 ACE，crosvm 由宿主进程启动时 broker 打不开该目录下的 `broker_syslog.log`（`os error 5`），VMM 直接退出。默认工作目录改到 `.artifacts/accept`。
4. **WSL 缺 python `lz4`**：`prepare-whp.py --kernel-dist` 压内核模块 overlay 需要它，Debian 里没有。补到用户 site-packages（`python3-lz4` 的 deb 解包，无需 root）。
5. **漏挂 logcat 管道**：原脚本没传 `-LogcatPipe`，serial 3 是 sink，`logcat.log` 根本不会生成，VULKAN/GLES 无从解析。现在必须挂。
6. **探针盘未挂载**：原脚本没把 `.m1/guest-gpu-probe.img` 作为第二个 `-ExtraBlock` 传入，OWPROBE 遍历 `vd*` 找不到 ELF 探针盘。改用 logcat 判据后不再需要探针盘，已移除。

## 异常与说明

- 启动 59.87 s 落在 28–60 s 区间上沿。这是 userdata 全新建盘后的第一次冷启动；userdebug 首次冷启动也记录到 62.6 s，属同一量级。
- 全程 1 条 `avc: denied`：`init` 写 tracefs 的 `error_report_end`。userdebug 同样 1 条、内容相同，属已知的启动期良性拒绝。
- 启动早期有 2 条 `[libfs_avb] : Error verifying vbmeta image: OK_NOT_SIGNED` 与 `Failed to load vbmeta`（`dm-1`/`dm-4`），随后回退到按 hashtree 建 verity 表并继续启动。userdebug 是同样 2 条，test-keys 的 vbmeta 不带签名，属预期。
- gfxstream 在停机阶段打了 100 条 `failed to detach resource … context not found`（userdebug 152 条），是 teardown 噪声，不影响启动与渲染。
- `RanchuHwc: failed to read key-value store from /dev/block/pmem1` 在 userdebug 同样出现 1 次，属 Cuttlefish 未配置 pmem 持久键值的正常回退。
- 无 `Failed to start service`、无 `FATAL EXCEPTION`、无 watchdog。

## 未验项

- **OWPROBE 探针本身未执行**：user 无 console shell 与 `su`，容器内无法运行探针二进制；GPU 判据改为 SurfaceFlinger/ANGLE 的 logcat 设备行加宿主 gfxstream 日志（见上）。
- 触摸：本轮未加 `-WindowTouch`，窗口只显示画面。
- 客机代理 vsock：直连启动路径没有宿主 agent 桥，`OpenWsaAgent` 连 `cid=2 port=5000` 仍会报错，属预期；代理功能由 `openwsa` 启动器提供。
- 摄像头、视频硬解、多窗口等不在本次验收范围。
