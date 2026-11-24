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
shell 没有跟过去（没有提示符，命令也没有回显）。crosvm 的命令通道仍未打通，`console.py`
是下一步的工具，不是已经可用的路径。

### 为什么有 `console.py`

`--serial hardware=virtio-console,type=namedpipe` 由 crosvm 建服务端管道，脚本作客户端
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

gameDroid 侧可以直接跑：`gamedroid-run <prepared> --apk Geekbench.apk --script ...`，
脚本的 `install` 步骤把 APK 从第二块盘拷出来并 `pm install`，`start` 用
`am start -n` 打开 `com.primatelabs.geekbench5/com.primatelabs.geekbench.HomeActivity`，
之后 `tap` 接受 EULA、点 RUN CPU BENCHMARK，再分阶段 `screenshot`。

注意：gameDroid 的 `install` 只在当次运行里有效。VM 由 runner 结束时直接停掉，
下一次启动后 `pm path com.primatelabs.geekbench5` 为空，所以安装、启动、跑分要放在
同一次运行的脚本里。

## 当前结果

见 [`docs/status/2026-11-25-m0-baseline.md`](../../docs/status/2026-11-25-m0-baseline.md)：
两个 VMM 都完成启动（crosvm 28.5 s、gameDroid 25.5 s），稳定空闲 CPU 7.16% 与 7.58%
单核（crosvm 需要 `vmm/crosvm/0003-input-error-loop.patch`）。Geekbench 因客机无网络、
VM exit 次数因 crosvm 统计打印卡住、冷启动到可操作因缺窗口输入，仍未完成。
