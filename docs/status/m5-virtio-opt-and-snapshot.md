# M5 实测与评估记录：虚拟化优化与快照恢复

## 1. 虚拟化优化实测（WHP + gfxstream-guest-angle，720×1600@320）

| 指标 | M0 基线（`2026-11-25`） | M5 当前基线（`0021`+`0022`+`0028`） | M5 优化（`--trim-devices` + `--fixed-memory`） |
|---|---|---|---|
| 启动耗时 (`boot_seconds`) | 34–76 s（早期 Legacy 2D） | 22.14–31.26 s（`baseline`） | 22.29–25.25 s（`m5-optimized`） |
| 窗口与交换链 | 2D / GDI | `gfxstream` `720×1600` 正常上屏 | `gfxstream` `720×1600` 正常上屏 |
| VM Exit (`Io`) | 737,813 次（8.74 s） | **39,141 次（0.18 s，降 94.7%）** | 同右 |
| VM Exit (`Mmio`) | 91,135 次（2.65 s） | **6,670 次（0.28 s，降 92.7%）** | 同右 |
| VM Exit (`Cpuid`) | 1,531 次（4.62 ms） | **702 次（2.09 ms，降 54.1%）** | 同右 |

### 设备裁剪与内存锁定实测教训

- **Cuttlefish `hvc` 串口与 `virtio-rng` 不可裁剪**：实测若跳过 `--serial hardware=virtio-console,num=1..18,type=sink` 或禁用 `virtio-rng`，`bt_hci`、`vendor.oemlock_default`、`vendor.confirmationui_default` 会连续崩溃并阻塞 `sys.boot_completed`。因此 `--trim-devices` 收敛为只传 `--no-i8042`（移除传统 PS/2 控制器），安全保留 `hvc` 通道与熵源。
- **Windows 端不支持 `--lock-guest-memory`**：`crosvm run-mp` 在 Windows 仅提供 `--no-balloon` 与 `--hugepages`，启动器使用 `--fixed-memory` 对齐 `--no-balloon` 以禁用气球页回收。

## 2. `crosvm snapshot` / `--restore` 实测（目标 `< 3 s` 恢复）

在 `.artifacts\whp-digitalis`（2 vCPU / 3072 MiB / gfxstream-guest-angle）上直接实测：

- **保存快照（`openwsa snapshot take <dir>`，目录须不存在）**：
  - 成功写出完整状态（`mem` 3,221,225,472 字节、`vcpu0`/`vcpu1`、`irqchip`、`userspace-IOAPIC-0`、`pvclock`、`pcivu-gpu-0`、`pcivu-block-0/1`、`pcivu-net-0`、`pcivu-sound-0..15`、`pcivirtio-*`）。
  - 保存总耗时 **5,382 ms**（CLI 往返 5,476 ms）。
  - 注意：`snapshot take` 写盘结束后 `DeviceSleepGuard` 唤醒阶段会因 `device_virtio_snd`（`Failed to start queue 2: queue restart is not supported`）与 `vhost_user_backend` GPU 无法热重启前端而退出运行态进程，因此当前在 Windows 上等价于“保存并休眠退出”。
- **冷启动恢复（`openwsa run --restore <dir>`）**：
  - 3072 MiB 内存恢复耗时 **2,021 ms**，整机恢复完成耗时 **2,214 ms（2.214 s < 3 s 目标）**，随后正常进入运行并通过 `openwsa stop` 优雅退出（退出码 0）。
