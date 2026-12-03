# M3 空闲功耗、气球回收与 8 路并发 scanout 实测记录

- 日期：2026-12-02
- 测试镜像：`.artifacts/whp-digitalis`（Android 17 x86_64，无 `no_timer_check`，3072 MiB 客机内存，2 vCPU）
- 启动器：`target/release/openwsa.exe run --quiet-serial --no-sensors --balloon-page-reporting --exit-stats --keep-running`
- VMM：`crosvm.exe`（含 WHP 合成时钟 + doorbell + `WHvUnmapGpaRange` / `OfferVirtualMemory` / `DiscardVirtualMemory` 气球回收）

## 1. 空闲宿主 CPU（已达标 ≤ 1%）

在 `BOOT_COMPLETED`（`13.79s`）后静置 5 秒，连续采样 30 秒（16 逻辑核心，7 个 crosvm 进程，`--no-sensors`）：

| 进程角色 | 30s 累计 CPU (s) | 占单核比例 | 工作集 WS (MiB) | 私有提交 (MiB) |
|---|---:|---:|---:|---:|
| `main`（vCPU + VirtIO） | `3.406` | `11.34%` | `2508.8` | `486.7` |
| `dev:block` | `0.141` | `0.47%` | `690.4` | `10.0` |
| `dev:net` | `0.016` | `0.05%` | `13.4` | `9.2` |
| `main`（helper） | `0.031` | `0.10%` | `15.5` | `5.7` |
| `broker` / `dev:block` / `metrics` | `0` | `0%` | `12.4` / `15.9` / `11.5` | `3.2` / `9.4` / `3.0` |
| **合计（16 核整机）** | **`3.594s`** | **整机 `0.748%`**（单核 `11.97%`） | sum=`3267.86` | sum=`527.2` |

结论：开启 WHP 合成时钟与 doorbell 并使用原生 `openwsa` 串口管理（关闭多余 host sensors 桩）后，空闲宿主 CPU 从 `1.51%` -> `1.26%` 进一步降至 **`0.748%`**，满足 `<= 1%` 指标。

## 2. `DiscardVirtualMemory` + `virtio-balloon` 内存回收对比

在 `hypervisor/src/whpx/vm.rs` 的 `handle_inflate` 中新增 `DiscardVirtualMemory(host_address, size)` 并将 `handle_inflate` / `handle_deflate` 的逐页 `info!` 降级为 `debug!`：

| 阶段 | `balloon_actual` | `main` WS (MiB) | 7 进程 WS 累加 (MiB) | 私有提交合计 (MiB) | 客机 `free` / `avail` (MiB) | `main_syslog.log` |
|---|---:|---:|---:|---:|---:|---:|
| 基线（`balloon=0`） | `0` | `2508.8` | `3267.86` | `527.20` | `1093.7` / `1841.6` | 干净 |
| 充气 `1536 MiB`（`12.86s`） | `1405.0 MiB` (`1473249280`) | `2027.56` | `2793.72` | `527.61` | `51.5` / `481.0` | 无刷屏 |
| 充气 `1920 MiB`（`13.95s`） | `1709.0 MiB` (`1792016384`) | **`1717.6`** | `2498.45` | `527.67` | `47.2` / `246.7` | 共 `74,819 B` |
| 放气 `0 MiB` | `0` | `1803.77`（`max_proc_ws`） | `2639.64` | `618.53`（8 屏后） | — | — |

说明：
- 多进程架构下，`GuestMemory`（`3072 MiB` 共享文件映射）在 `main`（`2508.8 MiB`）与 `dev:block`（`690.4 MiB`）之间共享物理页，`sum_ws` 会对同一共享物理页重复计数。
- `handle_inflate` 补充 `DiscardVirtualMemory` 后，主力 `main` 进程工作集从 `2508.8 MiB` 直接压低至 **`1717.6 MiB`**（`-791.2 MiB`），私有提交仅 `527.67 MiB`，且放气 `balloon 0` 时未因零页缺页回弹至基线 `3.7+ GiB`。
- 逐页日志改 `debug!` 后，`main_syslog.log` 总体积控制在 `74.8 KiB`（此前充气 `1.5 GiB` 会打印超过 `115,310` 行 `info!`）。

## 3. 8 路并发 scanout（ADR-0015）压测

在 `balloon_actual = 1792016384` 状态下拉起 7 路附加窗口（`480x800@240`，总计 Display `0..7` 共 8 路窗口，创建总耗时 `363.2 ms`）：

- 7 进程 `PrivateMemorySize64` 合计：`527.67 MiB` -> **`617.54 MiB`**（`+89.87 MiB`，平均每路附加 scanout 约 **`12.8 MiB`** 私有提交）
- `max_proc_ws`：`1723.55 MiB` -> `1804.92 MiB`（`+81.37 MiB`）
- 收尾 `openwsa stop` 正常释放 Surface `7..12` 并以退出码 `0` 结束全部进程。
