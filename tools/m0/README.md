# tools/m0/

M0 的取镜像、构建 crosvm 与采集脚本。所有产物写到仓库外（`.m0/` 或
`tools/m0/cache/`），不进入提交。

## 脚本

| 脚本 | 作用 |
|---|---|
| `fetch-cuttlefish.ps1` | 按 `cuttlefish.lock.json` 取 Google 预编译镜像与 host 包；构建号可覆盖，`-Latest` 才查询 CI 最新构建 |
| `build-crosvm.ps1` | 克隆固定提交、应用 `vmm/crosvm/*.patch`、构建 `all-msvc64,whpx,stats,composite-disk` |
| `initrd-bootconfig.py` | 改写 initrd 尾部 bootconfig 里的 androidboot 键（重算 size 与 checksum）；改 console 设备时用 |
| `sensors-host.py` | Cuttlefish sensors HAL 的宿主通道（`/dev/hvc18` control、`/dev/hvc19` data），crosvm on Windows 启动镜像时必需 |
| `console.py` | 在命名管道串口上驱动客机的 console shell（逐条命令、取回输出、记录时间点） |
| `measure.ps1` | 观察 VMM 日志中的启动标记，采样进程 CPU 与峰值工作集，输出 Markdown 和 JSON |
| `logcat-host.py` | 把 crosvm 的 logcat 命名管道（virtio-console num=3）落盘，每行带宿主侧相对时间；配合 `run-direct.ps1 -LogcatPipe` 使用 |
| `logcat-timeline.py` | 从 logcat 落盘文件里挑出冷启动关键点：开屏、FallbackHome 首次显示、`sys.boot_completed=1`、home resumed |
| `net204.py` | 对任何路径返回 204 的 HTTP 服务；把 `captive_portal_http_url` 指过去，让 Android 的连通性验证通过（gameDroid 的 NAT 上默认探测只到 `PARTIAL_CONNECTIVITY`） |
| `scripts/gamedroid-geekbench.script` | gameDroid 上跑 Geekbench 5 的完整脚本：解锁屏幕、改回 `eth2`、用 204 服务过验证、装 APK、点 RUN CPU BENCHMARK、截图 |
| `cuttlefish.lock.json` | 镜像构建号、大小与 SHA-256；M0 数据只对同一构建可比 |

### 为什么有 `sensors-host.py`

Cuttlefish 16968706 的 sensors HAL 是 vconsole transport，客机打开 `/dev/hvc18` 发
`list-sensors`，宿主回一个 sensors mask，再经 `/dev/hvc19` 每秒推读数。Linux 上这两条
通道由 `run_cvd` 拉起 `sensors_simulator` 提供；Windows 上没有 `run_cvd`，缺这两条通道时
sensors HAL 在 `sensorsHalGetSubHal_2_1` 里直接 SIGABRT，system_server 会一直重试
`android.hardware.sensors.ISensors/default`，镜像到不了 `sys.boot_completed=1`。

### 为什么有 `initrd-bootconfig.py`

Cuttlefish 把 `androidboot.*` 写在 initrd 末尾的 bootconfig 段里，其中有
`androidboot.console=ttyS0`。kernel 先应用 bootconfig、再应用命令行，同名参数以
bootconfig 为准，所以命令行里写 `androidboot.console=hvc0` 不生效。

crosvm 在 Windows 上的 8250 串口（`hardware=serial,type=namedpipe`）只实现输出：
`create_system_type_serial_device` 忽略 input，`Serial::read` 从不读 `in_stream`，
宿主写进去的命令到不了客机。virtio-console（`/dev/hvcN`）有完整的命名管道输入线程，
所以试过把 console shell 换到 hvc0：

```powershell
python .\initrd-bootconfig.py --in .m0\prepared\initrd.img `
    --out .m0\prepared\initrd-hvc.img `
    --set androidboot.console=hvc0 --set androidboot.serialno=OPENWSA0001
```

bootconfig 段格式是 `[数据][size: uint32 LE][checksum: uint32 LE]["#BOOTCONFIG\n"]`，
checksum 是文本的逐字节求和。脚本会校验原 checksum、只改指定键、再重算新值。

注意：这一步只把内核控制台换到了 hvc0（启动日志确实走这条命名管道），init 的 console
shell 没有跟过去（没有提示符，命令也没有回显）。crosvm 的命令通道后来改走 ttyS0（`0004`），`console.py`
是下一步的工具，不是已经可用的路径。

### 为什么有 `console.py`

`--serial hardware=virtio-console,type=namedpipe`（virtio-console）与
`--serial hardware=serial,type=namedpipe`（ttyS0 的 8250，需要
`vmm/crosvm/0004-windows-serial-input.patch`）都由 crosvm 建服务端管道，脚本作客户端
连上去，按行执行指令：

```text
wait 30
run id
run getprop sys.boot_completed
run su 0 id
quit
```

`run` 先发一条独占的标记行（`echo B1Z`）并等它作为输出出现，再发命令、再发结束标记，
取两次标记之间的文本，去掉内核日志行与提示符。按次数匹配标记会被启动日志里的同名字样
骗到，所以标记必须整行匹配。每条 `run` 打印的时间戳（`t=NN.Ns`）可用于给启动测量打点。

ttyS0 路径实测只稳到第一段输入（第一行命令会执行，后面的有时收不到），所以
`console.py` 现在只用来确认 shell 在 ttyS0 上；VM exit 之类的测量走控制套接字，不依赖
这条通道。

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
空闲 CPU 从标记 `sys.boot_completed=1` 出现后开始采样。M0 的稳定空闲值用
`-IdleDelaySeconds 180 -SampleSeconds 60`（启动后的收尾负载过去以后再采）。

## Geekbench

M0 用 Geekbench 5.4.1（`com.primatelabs.geekbench5`，163,211,318 字节，SHA-256
`415987E77E1D3B23A8F26D8583002B141AB28AFBDC776318B9A28CBF804606DE`）。Geekbench 6
的官网下载被 Cloudflare 拦着、APK 体积 200 MiB 以上，这里用 archive.org 上的通用包，
它带 x86_64 原生库。

gameDroid 侧已经跑通（2 vCPU / 4 GiB，Geekbench 5.4.1：单核 502 / 多核 772）。
完整流程见 `scripts/gamedroid-geekbench.script`，三件事缺一不可：

1. **解锁屏幕**：镜像启动后停在锁屏，不 swipe 解锁的话应用能到 `ResumedActivity`，
   但截图永远是锁屏；
2. **把 `buried_eth2` 改回 `eth2` 并拉起**，让 Android 的 EthernetTracker 接管并跑
   DHCP；
3. **用 `net204.py` 让连通性验证通过**，`Capabilities` 里出现 `VALIDATED` 之后
   Geekbench 才会开始跑分。验证地址用 `settings put global captive_portal_http_url`
   指到宿主上的 204 服务，再把 `eth2` 重新拉起触发一次验证。

脚本的 `install` 步骤把 APK 从第二块盘拷出来并 `pm install`，`am start -n` 打开
`com.primatelabs.geekbench5/com.primatelabs.geekbench.HomeActivity`，之后 `tap`
接受 EULA、点 RUN CPU BENCHMARK，约 4 分钟后结果页出现。

注意：gameDroid 的 `install` 只在当次运行里有效。VM 由 runner 结束时直接停掉，
下一次启动后 `pm path com.primatelabs.geekbench5` 为空，所以安装、启动、跑分要放在
同一次运行的脚本里。

## 当前结果

见 [`docs/status/2026-11-25-m0-baseline.md`](../../docs/status/2026-11-25-m0-baseline.md)：

- 两个 VMM 都完成启动（crosvm 28.5 s、gameDroid 25.5 s；本轮重测 crosvm 34–76 s），
  稳定空闲 CPU 7.16% 与 7.58% 单核（crosvm 需要 `vmm/crosvm/0003-input-error-loop.patch`）。
- crosvm 的 VM exit 已采到：修掉统计打印的死锁（`0005`）后，用
  `run-direct.ps1 -ControlSocket ... -ExitStats -StopAfterIdleSeconds 60` 启动，再让
  `crosvm stop` 干净退出，`main_stdout.log` 里有 Port IO / MMIO / Vm Exits 三张表。
  141.6 s 窗口（启动 + 60 s 空闲）Io 737,813 / MMIO 91,135 / CPUID 1,531。
- crosvm 的 ttyS0 命令通道：`0004` 改成自己发 `ReadFile`/`GetOverlappedResult`（每次读
  一个新 auto-reset 事件、固定缓冲、短读按实际长度处理）之后，连发多条命令都能执行，
  可以直接驱动客机里的测量脚本。
- gameDroid 的 Geekbench 5 已采到：单核 502 / 多核 772（2 vCPU / 4 GiB）。跑通需要
  先上滑解锁屏幕、把 `buried_eth2` 改回 `eth2` 拿到 DHCP，再用宿主上的 204 服务
  （`net204.py` + `captive_portal_http_url`）让连通性验证通过。
- crosvm 的客机网络已修通：`0006` 修掉 Windows vhost-user net 队列启动的单行 bug 后，
  slirp 的 DHCP 给出 `10.0.2.4/24`；需要 `no_timer_check`，并把 `buried_eth0` 改回
  `eth0` 才能被 EthernetTracker 接管。
- crosvm 的 Geekbench 仍未采到：网络与 ttyS0 命令通道都已修通（一次连发 5 条命令全部
  执行），剩下的客机内 UI 自动化（解锁、点 RUN、截图取回）还没固定下来。
- 冷启动到可操作已采：crosvm 用 logcat（virtio-console num=3，`logcat-host.py`）打点，
  home resumed 约 38 s（框架层判定）；gameDroid 为 boot 46.6 s + Settings
  `am start -W` 3.1 s。crosvm 的 GPU 窗口在宿主上仍是隐藏的 1×1，"可操作"还不是窗口
  层面的事实。









