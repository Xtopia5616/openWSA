# tools/m0/

M0 的取镜像、构建 crosvm 与采集脚本。所有产物写到仓库外（`.m0/` 或
`tools/m0/cache/`），不进入提交。

## 脚本

| 脚本 | 作用 |
|---|---|
| `fetch-cuttlefish.ps1` | 按 `cuttlefish.lock.json` 取 Google 预编译镜像与 host 包；构建号可覆盖，`-Latest` 才查询 CI 最新构建 |
| `build-crosvm.ps1` | 克隆固定提交、应用 `vmm/crosvm/*.patch`、构建 `all-msvc64,whpx,stats,composite-disk` |
| `measure.ps1` | 观察 VMM 日志中的启动标记，采样进程 CPU 与峰值工作集，输出 Markdown 和 JSON |
| `sensors-host.py` | Cuttlefish sensors HAL 的宿主通道（`/dev/hvc18` control、`/dev/hvc19` data），crosvm on Windows 启动镜像时必需 |
| `cuttlefish.lock.json` | 镜像构建号、大小与 SHA-256；M0 数据只对同一构建可比 |

`sensors-host.py` 存在的原因：Cuttlefish 16968706 的 sensors HAL 是 vconsole
transport，客机打开 `/dev/hvc18` 发 `list-sensors`，宿主回一个 sensors mask，
再经 `/dev/hvc19` 每秒钟推送读数。Linux 上这两条通道由 `run_cvd` 拉起
`sensors_simulator` 提供；Windows 上没有 `run_cvd`，缺这两条通道时 sensors HAL
在 `sensorsHalGetSubHal_2_1` 里直接 SIGABRT，system_server 会一直重试
`android.hardware.sensors.ISensors/default`，镜像到不了 `sys.boot_completed=1`。

`fetch-cuttlefish.ps1` 之所以不直接用 CI 的下载地址：普通地址返回查看器页面，
真实文件在页面签发的 GCS 地址上，约一天过期。脚本取页面、解出签名地址、下载
到 `.part`、校验 SHA-256 后再改名；中断不会留下被误认为完整的文件。

## 快速开始

```powershell
.\fetch-cuttlefish.ps1
.\build-crosvm.ps1
```

构建默认把 crosvm 放在仓库根的 `.m0/crosvm`，需要 Rust 1.88（由 crosvm 的
`rust-toolchain.toml` 自动安装）与 MSVC C++ 工具链。protoc 21.12 由脚本下载并
校验。

采集一次 gameDroid 启动（与 `gd-run` 的启动命令配合使用）：

```powershell
$env:GAMEDROID_DATA = 'D:\...\gd-data'
Start-Process .\gamedroid-run.exe -ArgumentList '--setup','--script','...'
.\measure.ps1 -Label gamedroid -ProcessName gamedroid-run -LogPath .\android.log
```

`measure.ps1` 的启动标记时间以脚本开始观察为原点，因此应在启动 VMM 后立即运行；
空闲 CPU 从标记 `sys.boot_completed=1` 出现后开始采样，默认窗口 20 秒。

## 当前结果

见 [`docs/status/2026-11-25-m0-baseline.md`](../../docs/status/2026-11-25-m0-baseline.md)：
gameDroid 完成启动，crosvm 到 system_server 但未到 `boot_completed`；Geekbench、
VM exit 次数与稳定空闲 CPU 仍未采集。
