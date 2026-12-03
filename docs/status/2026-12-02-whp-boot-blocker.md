# OpenWSA WHP 启动阻塞：交接说明（已解决）

写于 2026-12-02，交给后续处理者。本文只陈述可复现的事实与已排除项，不替代完整调查。

## 已定位根因与修复（2026-12-02 更新）

**已查明并修复，不是镜像问题，也不是环境退化：**

1. **直接崩溃栈**（见 `.artifacts/whp-digitalis-logcat/20261202-200519-e204c1fb6a6e4b189f7b9622448a2b7a/logcat.log`）：
   - `12-02 12:05:36.661 771 815 E PersistentDataBlockService: java.io.FileNotFoundException: /dev/block/by-name/frp: open failed: ENOENT (No such file or directory)`
   - `12-02 12:05:47.310`（10000 ms 后）：`system_server` 在 `OnBootPhase_500_com.android.server.pdb.PersistentDataBlockService` 抛出 `java.lang.IllegalStateException: Service PersistentDataBlockService init timeout` 并 `SIGKILL` 自杀，`zygote` 随即被杀并循环重启。
2. **根因**：`image/prepare-whp.py` 将 `bootconfig` 的 `androidboot.boot_devices` 固定为 `pci0000:00/0000:00:01.0,pci0000:00/0000:00:14.0`。通过的 `whp-final`（`crosvm-args.txt`）传入了 `--block path=...\persistent.cdisk,pci-address=00:14.0`；而 `.artifacts/boot-media.ps1`、`.artifacts/run-digitalis.ps1` 与 `.artifacts/run-digitalis-adb.ps1` 漏传了 `,pci-address=00:14.0`，导致 crosvm 把 `persistent.cdisk` 挂在 `00:02.0`，`ueventd` 不为其创建 `/dev/block/by-name/frp` 符号链接。
3. **修复与复验**：
   - 在 `vmm/crosvm/run-direct.ps1` 中对未显式指定 `pci-address=` 的 `persistent.cdisk` / `persistent_composite.img` 自动追加 `,pci-address=00:14.0`；并同步修复 `.artifacts/boot-media.ps1`、`.artifacts/run-digitalis.ps1`、`.artifacts/run-digitalis-adb.ps1`。
   - 复验结果：`whp-baseline-fixed`（`whp-m2-final`）`sys.boot_completed=1` 耗时 **23.50 秒**，`valid=true`；`whp-digitalis-check-fixed`（`whp-digitalis`）`sys.boot_completed=1` 耗时 **21.18 秒**，`valid=true`；`whp-digitalis-translate3` 成功安装并运行 ARM64-only 探针 APK（`memfd_exec=4`）。

---

## 一句话

`openwsa_x86_64` 镜像在 Windows crosvm/WHP 下启动不进 `sys.boot_completed=1`：zygote 在启动约 8 秒后被反复 SIGKILL，system_server 每轮起停一次 `idmap2d` 后随即退出。**这与 Digitalis 无关**——不含 Digitalis 的旧镜像表现相同。

## 复现环境

| 项 | 值 |
|---|---|
| 宿主 | Windows，WSL Debian（`Xtopia` 用户，已加入 `cvdnetwork` 组） |
| VMM | `.artifacts/crosvm-gfx/release/crosvm.exe`，2026-12-02 14:12:37 构建，带 `all-msvc64,whpx,stats,composite-disk,gfxstream,gfxstream_display` |
| gfxstream | `.artifacts/gfxstream-build/gfxstream_backend.dll`，需加入 `PATH`（crosvm 依赖它，缺失时退出码 `0xC0000135`） |
| 启动脚本 | `vmm/crosvm/run-direct.ps1` |
| 启动参数 | `-GpuMode gfxstream-guest-angle -DisplayPreset Legacy -Cpus 2 -MemoryMiB 3072` |
| 客机 | x86_64，Android 17（API 37），内核 `6.12.74-android16-6-g5d97738d6b33` |

复现命令（媒体目录换成任意一个已导出的 WHP 媒体）：

```powershell
pwsh -File .artifacts/boot-media.ps1 -Media '.artifacts\whp-m2-final' `
     -RunName whp-baseline -Script '.artifacts\baseline-check.script' -Seconds 900 -WaitForBoot
```

## 两组对照的结果

两份媒体、同一套 crosvm 参数：

| 镜像 | 来源 | zygote SIGKILL 次数 | `boot_completed` |
|---|---|---|---|
| `whp-m2-final` | 2026-12-02 17:24 导出，**不含 Digitalis**，此前已通过验收 | 37 | 未出现 |
| `whp-digitalis` | 2026-12-02 19:38 导出，含 Digitalis | 49 | 未出现 |

两者的 zygote 启动时刻（8.4 秒）、首次被杀时刻（约 29 秒）、`Could not find 'aidl/activity'` 报错序列完全一致。差异只在总轮数，因为跑的时间长短不同。

**结论：这是镜像/运行环境的问题，不是本次 Digitalis 集成引入的。**

## 关键日志证据

### 与成功运行的逐项对照

同一个 `whp-m2-final` 媒体，17:24 那次成功、20:13 这次失败，参数完全相同：

| 项 | 成功（`whp-final` 17:24） | 失败（`whp-baseline` 20:13） |
|---|---|---|
| `boot_seconds` | **28.48** | 未达成 |
| `valid` | `true` | `false` |
| `console_exit_code` | 0 | 1 |
| `stop_exit_code` | 0 | 未执行到 |
| `console.out.log` | 397 KB（干净内核日志） | 5.1 MB（audit 刷屏） |
| `main_stderr.log` | 14.5 KB | **0 字节** |
| `main_syslog.log` | 17 KB | **1.5 MB** |
| 图形栈 VkInstance 数 | **9**（`system_server`、`surfaceflinger`、`bootanimation`、`systemui`、`launcher3`、`settings`、`provision`、两个探针） | **0** |

最后一行的统计口径是 `main_stdout.log` 里 `Created VkInstance` 的出现次数。成功那次 9 个进程全部拿到 Vulkan 实例并正常销毁（`Destroyed VkInstance` 也是 9）；失败这次一个都没有，日志停在 `Created CompositorVk`。

这说明客机连 `bootanimation` 都没启动——不是图形栈后段出问题，而是根本没走到 ActivityManager / SurfaceFlinger。

`main_stderr.log` 从 14.5 KB 掉到 0、`main_syslog.log` 从 17 KB 涨到 1.5 MB，方向也反了——像是 crosvm 的 stdout/stderr 路由变了，值得第一种查。

### 客机侧时间线（失败运行，两份媒体一致）

```
[   8.389] init: starting service 'zygote'...
[  11.666] init: Control message: Could not find 'aidl/activity' for ctl.interface_start from pid: 356 (/system/bin/servicemanager)
[  12.514] (同一行每秒重复一次，直到…)
[  27.061] init: Sending SIGKILL to service 'idmap2d' (pid 680) ...
[  27.067] init: Control message: Processed ctl.stop for 'idmap2d' from pid: 769 (system_server)
[  28.956] init: Service 'zygote' (pid 543) received SIGKILL
[  30.921] init: starting service 'idmap2d'...      ← 下一轮
```

此后每约 13 秒重复：`idmap2d` 起 → `system_server` 停它 → zygote 被杀 → zygote 重启。

值得注意的缺失：串口日志里 `ActivityManager`、`SystemServer`、`boot_progress`、`BootReceiver` **出现 0 次**。system_server 的 Java 层没有输出任何内容，说明它在启动很早期就退出了，还没走到 ActivityManager。

`apexd` 在 zygote 连续第 4 次死亡后报 `Native process 'zygote' is crashing. Attempting a revert`，这是对上述循环的**反应**，不是原因。

## 已排除的方向

| 假设 | 证据 | 结论 |
|---|---|---|
| Digitalis 的 ART/NativeBridge 版本不匹配 | 不含 Digitalis 的基线镜像同样循环 | 排除 |
| Digitalis 加载失败 | `berberis.rc` 在 2.6 秒解析，`ro.enable.native.bridge.exec=1` 与 `ro.dalvik.vm.isa.arm64=x86_64` 两个 action 正常触发；`libberberis_arm64.so` 3193808 字节就位；21 个 proxy 库齐全 | 排除 |
| `flags_health_check` 的 5377 条 AVC 拒绝 | 全部 `permissive=1`，不阻断执行；且从 300 秒才开始刷，zygote 从 8 秒就在崩 | 排除（是果不是因） |
| `cgroup.kill` 写失败 | `Failed to write 1 to /sys/fs/cgroup/system/uid_*/cgroup.kill: No such file or directory` 出现在 kill **之后**，属清理时连带 | 排除（是果不是因） |
| 内存不足 | `-MemoryMiB 3072`，crosvm 工作集约 2.9 GB，未触发 OOM | 未见证据 |
| 审计积压拖慢 | `audit: backlog limit exceeded` 确实出现，但发生在 8 秒，zygote 在那之前已正常启动 | 待定，可能性低 |

## 尚可深挖的线索

1. **crosvm 的 stdout/stderr 路由与成功时不同。** 成功运行 `main_stderr.log` 有 14.5 KB、`main_syslog.log` 17 KB；现在分别是 0 和 1.5 MB。同一个 `crosvm.exe`（14:12 构建）跑同一个媒体，这个差异只能来自启动方式或宿主状态。先查这条链：`run-direct.ps1` 的 `Start-M0Process`、`main_stderr` 的重定向、以及 `logcat-host.py` 是否在同时抓取导致分流。
2. **system_server 的 Java 侧异常在 logcat，不在内核串口。** 已尝试 `-LogcatPipe '\\.\pipe\cf-logcat'`，`logcat.log` 落盘 0 字节——原因很可能是 crosvm 参数里 `virtio-console,num=3,type=sink` 是 sink 而非 namedpipe，logcat 通道根本没接上。**这是最直接的下一步。**
3. **运行环境是否退化。** `whp-m2-final` 在 17:24 通过验收，20:13 用同一媒体、同一 crosvm 却失败，中间隔约 3 小时。期间人为改动只有 WSL 的 `usermod -aG cvdnetwork Xtopia`；此外宿主可能有其他变化（驱动更新、休眠唤醒后 GPU 状态、其他占用 WHP 的进程）。建议先重启宿主再复现一次，排除瞬时状态。
4. **`-DisplayPreset Legacy` + `gfxstream-guest-angle`** 在 Intel Arc B390 上的兼容性。失败运行停在 `Created CompositorVk`，换 `-GpuMode 2d` 做一次对照能快速排除图形栈。
5. **首次运行的残留。** 失败运行的 `crosvm-args.txt` 里 `--serial hardware=serial` 走 namedpipe、`virtio-console num=1..19` 全是 sink。若上一次运行的管道未被清理，新实例可能抢不到控制台。每次运行前确认 `Get-Process crosvm` 为空。

## 本次改动的状态（与上述阻塞无关，已独立验证）

镜像构建本身成功且可复现：

- 构建：`out/m2-dist.V3IEqh`，4897 步 / 9 分 25 秒，零错误
- 产物：`openwsa_x86_64-img-builder.zip` SHA-256 `8566df0f20823cacd3f89e6019adc455d9e0267880f8b461934d509526c7a946`，`sha256sum -c` 通过
- 内核：131 个模块（`system_dlkm` 90、`vendor_dlkm` 33、`vendor_ramdisk` 11），vermagic 与 `kernel-release.txt` 一致
- Digitalis：`ro.dalvik.vm.native.bridge=libberberis_arm64.so`、`ro.dalvik.vm.isa.arm64=x86_64`、`ro.enable.native.bridge.exec=1`；`libberberis_arm64.so` 与 21 个 `libberberis_proxy_*.so` 在 `/system/lib64/`；ARM64 guest 世界（`/system/bin/arm64/linker64`、`/system/lib64/arm64/libc.so`）与 `/system/etc/ld.config.arm64.txt` 就位
- `TARGET_CPU_ABI_LIST=x86_64,arm64-v8a`

尚未完成：在客机内安装 ARM64-only APK 并读取 `/proc/<pid>/maps` 的 `memfd:exec` 计数——这是确认翻译真正执行的正向证据，需要先解决启动问题。探针 APK 已备好，见 `tools/dev/arm64-probe/`（`build/arm64probe.apk`，仅含 `lib/arm64-v8a/`，已签名，并已打成 512 字节对齐的 `arm64probe.img` 供只读挂载到 `00:15.0`）。

## 相关文件

| 路径 | 说明 |
|---|---|
| `.artifacts/boot-media.ps1` | 按媒体目录启动 crosvm 并跑控制台脚本（本次新增，可复用） |
| `.artifacts/baseline-check.script` | 基线镜像的启动检查脚本 |
| `tools/dev/arm64-probe/` | ARM64-only 探针 APK 源码与构建脚本 |
| `docs/status/2026-12-02-digitalis-integration.md` | Digitalis 接入的完整记录 |
| `AGENTS.md` | 构建机与成本控制约定 |
