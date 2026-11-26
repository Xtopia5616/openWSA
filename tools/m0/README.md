# tools/m0/

M0 的取镜像、构建 crosvm 与采集脚本。所有产物写到仓库外（`.m0/` 或
`tools/m0/cache/`），不进入提交。

## 脚本

| 脚本 | 作用 |
|---|---|
| `fetch-cuttlefish.ps1` | 按 `cuttlefish.lock.json` 取 Google 预编译镜像与 host 包；构建号可覆盖，`-Latest` 才查询 CI 最新构建 |
| `build-crosvm.ps1` | 克隆固定提交、应用 `vmm/crosvm/*.patch`、构建 `all-msvc64,whpx,stats,composite-disk` |
| `initrd-bootconfig.py` | 改写 initrd 尾部 bootconfig 里的 androidboot 键（重算 size 与 checksum）；改 console 设备时用 |
| `initrd-list.py` | 列出 initrd 的段结构与 cpio 条目；要往 initrd 里加文件时先看它 |
| `sensors-host.py` | Cuttlefish sensors HAL 的宿主通道（`/dev/hvc18` control、`/dev/hvc19` data），crosvm on Windows 启动镜像时必需 |
| `console.py` | 驱动 crosvm 的客机 console shell，并在客机里拉起可靠通道（TCP 反连 shell 或 `/dev/hvc5` 上的 shell）：逐条命令、取回输出、取回二进制（截图）、记录时间点 |
| `measure.ps1` | 启动前台 VMM，采集本轮启动时间、进程树空闲 CPU 与工作集，保存 JSON |
| `benchmark.ps1` | 重置两套 VMM 的可写磁盘，交替跑 Geekbench 5，保存输入哈希和客机验证结果；跑分前关闭客机自动授时，记录本轮墙钟跳变 |
| `clock-test.ps1` | 把 `clock-probe.c` 编出的静态探针推进客机，逐 vCPU 采 (TSC, `CLOCK_MONOTONIC`) 并拟合斜率与偏移，输出 `clock.json`；验证 vCPU 之间的计时一致性 |
| `window-input.ps1` | 往 crosvm 的宿主窗口投递鼠标手势（`PostMessage` 或 `-SendInput`），打印窗口/客户区/工作区尺寸，前后各抓一张 `PrintWindow`；前提是 `run-direct.ps1 -WindowTouch` 且桌面会话可交互 |
| `clock-probe.c` | 跨 vCPU 时钟探针的源码；`clock-test.ps1 -Build` 用 WSL 的 gcc 静态编译后推进客机 |
| `host-clock.ps1` | 采样宿主时钟与网络时间的偏差、`W32Time` 的服务状态与启动类型，输出 JSON；`benchmark.ps1` 在每批开头调用一次，结果写进 `inputs.json` 的 `host_clock` |
| `check-geekbench-result.ps1` | 用 Windows OCR 从结果截图读出单核、多核与 `Invalid` 提示，输出 JSON；PNG 与 gameDroid 的 PPM 都支持 |
| `measurement.ps1` | `measure.ps1` 与 `benchmark.ps1` 共用的进程启动、日志跟踪、CPU 采样和退出统计函数，由脚本 dot-source，不单独运行 |
| `logcat-host.py` | 把 crosvm 的 logcat 命名管道（virtio-console num=3）落盘，每行带宿主侧相对时间；配合 `run-direct.ps1 -LogcatPipe` 使用 |
| `logcat-timeline.py` | 从 logcat 落盘文件里挑出冷启动关键点：开屏、FallbackHome 首次显示、`sys.boot_completed=1`、home resumed |
| `net204.py` | 对任何路径返回 204 的 HTTP 服务；把 `captive_portal_http_url` 指过去，让 Android 的连通性验证通过（gameDroid 的 NAT 上默认探测只到 `PARTIAL_CONNECTIVITY`） |
| `check-gamedroid-network.ps1` | 启动实验客机，检查 eth2 DHCP、Android 连通性验证和公网 TCP |
| `scripts/gamedroid-geekbench.script` | gameDroid 的 Geekbench 5 客机步骤，包含解锁、关闭自动授时、运行 CPU 测试和结果页确认 |
| `scripts/crosvm-boot.script` | crosvm 上开可靠命令通道：等开机、探到 ttyS0 输入可用、一行引导拉起 TCP 反连 shell |
| `scripts/crosvm-geekbench.script` | crosvm 的 Geekbench 5 客机步骤，包含解锁、关闭自动授时、运行 CPU 测试和结果页确认 |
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

8250 串口在 Windows 上原本没有可用的宿主输入路径（`create_system_type_serial_device`
忽略 input），所以试过把 console shell 换到 virtio-console（`/dev/hvcN`，有完整的
命名管道输入线程）：

```powershell
python .\initrd-bootconfig.py --in .m0\prepared\initrd.img `
    --out .m0\prepared\initrd-hvc.img `
    --set androidboot.console=hvc0 --set androidboot.serialno=OPENWSA0001
```

bootconfig 段格式是 `[数据][size: uint32 LE][checksum: uint32 LE]["#BOOTCONFIG\n"]`，
checksum 是文本的逐字节求和。脚本会校验原 checksum、只改指定键、再重算新值。

注意：这一步只把内核控制台换到了 hvc0（启动日志确实走这条命名管道），init 的 console
shell 没有跟过去（没有提示符，命令也没有回显）。8250 的输入后来由 `0009` 补上，命令
通道改走 ttyS0，`console.py` 是配套的工具。

### 为什么有 `console.py`

`--serial hardware=serial,type=namedpipe`（ttyS0 的 8250，输入由
`vmm/crosvm/0009-windows-serial-input.patch` 提供）与 `--serial hardware=virtio-console,type=namedpipe`
都由 crosvm 建服务端管道，脚本作客户端连上去，按行执行指令。脚本支持两种通道：

- **ttyS0**：`send`、`run`（标记行协议）走 8250。8250 的输入侧没有流控，客机输出拥挤时
  整行会丢，所以先用 `waitinput` 反复发探测行，直到回显出现再发真正的命令。
- **TCP 反连 shell**：`netshell` 在 ttyS0 上只发一行，让客机用 FIFO 回环
  （`cat $f | sh 2>&1 | nc HOST PORT > $f`）连回宿主；连上以后 `run` 与 `capture` 都走
  TCP，没有回显、没有内核日志、不丢字节，还能 `screencap -p | base64` 取回二进制。
  crosvm 的 Windows 构建没有编入 `guest-to-host-net-loopback`，监听地址用宿主自己的
  局域网地址，不用 127.0.0.1。

`run` 先发一条独占的标记行（`echo B1Z`）并等它作为输出出现，再发命令、再发结束标记，
取两次标记之间的文本，去掉内核日志行与提示符。按次数匹配标记会被启动日志里的同名字样
骗到，所以标记必须整行匹配。每条 `run` 打印的时间戳（`t=NN.Ns`）可用于给启动测量打点。
`capture <宿主路径> <命令>` 给输出包一层 base64 再解码落盘，用于取回截图。

`run-direct.ps1 -ConsoleWatch <文件>` 让脚本跑完后继续从文件收指令（写 `quit` 结束），
交互式实验不必为每一步重启 VM。

ttyS0 输入以前不稳定的根因是同一个命名管道上挂了两个读者：上游
`arch/src/serial/sys/windows.rs` 的 20 ms 轮询线程与 `0004` 补丁的 `PipeSerialInput`
各持一个克隆句柄，Windows 把字节交给任一挂起的读，一行命令会被拆进两条下游队列。`0009`
删掉了上游那条轮询读者，只留设备侧的阻塞重叠读线程，并让 `SerialInput::read` 阻塞到有
字节或管道关闭；`--serial` 不再需要 `stdin=true`（那个参数现在会关掉唯一的读者）。实测
6 行命令连发全部执行，见 [vmm/crosvm/README.md](../../vmm/crosvm/README.md) 的串口一节。

命名管道一次只能连一个客户端，客户端断开后不能重连（再连是 `ERROR_PIPE_BUSY`），读线程
也随之失效。`console.py` 一次连接、活到 VM 结束的行为要保持，不要用"连上试一下"的脚本
碰这条管道。

## 快速开始

```powershell
.\fetch-cuttlefish.ps1
.\build-crosvm.ps1
```

构建默认把 crosvm 放在仓库根的 `.m0/crosvm`，需要 Rust 1.88（由 crosvm 的
`rust-toolchain.toml` 自动安装）与 MSVC C++ 工具链。protoc 21.12 由脚本下载并
校验。

采集 gameDroid 的启动和稳定空闲 CPU（从仓库根目录执行）：

```powershell
.\tools\m0\measure.ps1 -Label gamedroid -Executable $GameDroid `
    -Arguments @($Prepared, '--cpus', '2', '--memory', '4096') `
    -IdleDelaySeconds 120 -SampleSeconds 60
```

采集命令使用实验用磁盘。它会启动 VMM，并在采样完成后终止这棵进程树。
每轮生成新的日志子目录，秒数从 VMM 启动前的单调时钟起点算起。两边默认只认
客机 init 的 `processing action (sys.boot_completed=1)` 行。空闲采样遇到进程集合变化
会重新累计完整窗口，持续不稳定则该轮不产生空闲 CPU 值。

crosvm 用 `run-direct.ps1 -ExitStats -StopAfterIdleSeconds 120 -SampleSeconds 60`。
`run.json` 会记录启动标记、控制台脚本退出码、VMM 退出状态和
`main_stdout.log` 的 VM exit 表。串口 A/B 的两组都加 `-BootProbe`，精简组额外加
`-QuietSerial`。启动 I/O 对照用同样的磁盘初始副本和 `-StopAtBoot`，统计范围含
启动标记到有序退出之间的活动。稳定空闲 CPU 另用同样的稳定等待和采样窗口重跑。

## 客机网络

crosvm 的 `console.py` 在执行 `netshell` 时检测 `buried_eth0`，将其恢复为
`eth0` 并拉起接口，让 Android 的 EthernetTracker 启动 DHCP。客机脚本可以直接用
`netshell` 建立反连通道。

gameDroid 的跑分与独立网络检查共用 `scripts/gamedroid-network.script`。宿主起
HTTP 204 服务，客机配置验证 URL、恢复 `buried_eth2` → `eth2`，等待 IPv4
和 eth2 的 `VALIDATED` 状态。单独检查时，在仓库根目录执行：

```powershell
.\tools\m0\check-gamedroid-network.ps1 -GameDroid $GameDroid `
    -Prepared $GameDroidPreparedCopy -HostAddress $HostLanAddress
```

`-Prepared` 使用实验副本，包含 `os.layout` 声明的可写组件。
公网检查从客机直连 `1.1.1.1:80`，请求 `/cdn-cgi/trace`，确认返回 301 和对应的
HTTPS 跳转地址。每轮保留客机 IPv4、路由和 HTTP 响应头。

## Geekbench

使用 Geekbench 5.4.1（`com.primatelabs.geekbench5`，APK SHA-256
`415987E77E1D3B23A8F26D8583002B141AB28AFBDC776318B9A28CBF804606DE`）。
给两边准备同一份已安装该 APK 且已接受 EULA 的 userdata，以及相同的
`misc.img`、`metadata.img`、`frp.img` 初始文件。实验使用 2 vCPU / 4096 MiB。

```powershell
.\tools\m0\benchmark.ps1 -Crosvm $Crosvm -GameDroid $GameDroid `
    -Archive $ImageZip -Fingerprint $GuestFingerprint -Apk $GeekbenchApk `
    -GameDroidPrepared $GameDroidPrepared -CrosvmPrepared $CrosvmPrepared `
    -CrosvmDiskSpec $CompositeDiskTextProto -CompositeDiskProto $CompositeDiskProto `
    -Protoc $Protoc -HostAddress $HostLanAddress -CalibratedTsc
```

`-Archive` 对应实际客机镜像。历史的 `16644040` 与下载锁文件里的 `16968706` 是两个构建。
`-HostAddress` 是 gameDroid NAT 可达的宿主 IPv4。脚本为 gameDroid 提供本地 HTTP 204
验证服务。两边都以客机窗口焦点确认解锁，以客机 UI 确认 Geekbench 结果页。每轮保留
脚本输出、结果截图和 `benchmark.json`。Windows OCR 从截图读出单核、多核和 `Invalid`
提示。截图无法读分或 Geekbench 判定计时异常时，该轮不进入基线。批次的 `inputs.json` 记录归档、VMM、APK 和可写初始
磁盘的 SHA-256。默认交替运行各三轮。`-CalibratedTsc` 让本轮 crosvm 提供校准过的
TSC 频率 CPUID leaf，便于复现 2026-11-26 的计时器对照。crosvm 的启动观察窗口是
180 s（宿主负载高时启动可达 90 s 以上）；gameDroid 的上滑解锁在同一手势上最多重试
4 次，避免慢启动时错过一次焦点检查。

两个客机脚本在点击 RUN 之前执行 `cmd time_detector set_auto_detection_enabled false`，
结果页之后取回 `dumpsys time_detector` 的配置与建议历史，以及 `logcat` 里的
`Set system clock` 行。`benchmark.ps1` 把每轮的 `clock_step_ms` 与
`auto_detection_enabled` 写进 `benchmark.json`；墙钟跳变超过 1 s，或者自动授时仍然
开着，该轮判为无效。客机在测量窗口内校时会让 `time()` 前跳，单调时钟不跳，
Geekbench 据此把本轮标为 `Invalid`；根因与实测见状态文档的“Geekbench 计时器异常的根因”
一节。

跑分有两项测量前提：客机自动授时关闭，宿主时钟已同步。宿主的偏差经虚拟 RTC 原样带进
客机，客机只要在测量窗口内校时，本轮就作废。两项前提都在材料里记录：客机侧是
`benchmark.json` 的 `auto_detection_enabled` 与 `clock_step_ms`，宿主侧是 `inputs.json`
的 `host_clock`。`host-clock.ps1` 用 `w32tm /stripchart` 采 NTP，站点 `Date` 头复核量级；
默认时间源是 pool.ntp.org 与 ntp.aliyun.com，本机到 time.windows.com 的 UDP 123 会超时。
偏差超过 1 s 时 `benchmark.ps1` 只告警，因为关闭自动授时后该轮仍然可用，但偏差要跟着
材料一起走。恢复宿主同步需要管理员：`Set-Service W32Time -StartupType Automatic`、
`Start-Service W32Time`、`w32tm /resync`。本机在 2026-11-26 10:44 执行过一次，偏差从
13.83 s 降到 0.06 s 以内，服务状态 Leap 0、层次 3。


## 跨 vCPU 时钟

`clock-test.ps1` 用 WSL 里的 gcc 把 `clock-probe.c` 编译成静态二进制，按 48 KB 一段把
base64 推进客机的 `/data/local/tmp`，校验 SHA-256 后执行：

```powershell
.\tools\m0\clock-test.ps1 -Build
```

2026-11-26 的结果（2 vCPU、`clocksource=tsc`、自动授时开启）：两个 vCPU 的计时速率差
≤0.04 ppm，同一 TSC 时刻的读数差 ≤0.4 µs（首轮 0.15–0.31 µs，次轮 0.04–0.05 µs），
相隔 10 s 的两轮之间偏移变化 ≤0.3 µs。测的是 `CLOCK_MONOTONIC` 在 vCPU 之间的一致性，
合成定时器与 APIC 定时器不在范围内。批次目录里的 `clock.json` 记录探针哈希、客机
`auto_time` 与 `clocksource`、逐轮采样数与拟合结果。

## 当前结果

见 [`docs/status/2026-11-25-m0-baseline.md`](../../docs/status/2026-11-25-m0-baseline.md)：

- 两个 VMM 都完成启动（crosvm 28.5 s、gameDroid 25.5 s；本轮重测 crosvm 34–76 s），
  稳定空闲 CPU 7.16% 与 7.58% 单核（crosvm 需要 `vmm/crosvm/0003-input-error-loop.patch`）。
- crosvm 的 VM exit 已采到：修掉统计打印的死锁（`0005`）后，用
  `run-direct.ps1 -ExitStats -StopAfterIdleSeconds 60` 启动，再让
  `crosvm stop` 干净退出，`main_stdout.log` 里有 Port IO / MMIO / Vm Exits 三张表。
  141.6 s 窗口（启动 + 60 s 空闲）Io 737,813 / MMIO 91,135 / CPUID 1,531。
- crosvm 的 ttyS0 命令通道：`0009` 让设备侧的一条阻塞重叠读线程独占命名管道，删掉了
  `arch` 里那条 20 ms 轮询读者，`--serial` 不再需要 `stdin=true`。实测开机后按 1 s
  间隔连发 6 行全部执行（`.m0/logs/ser4`），可以直接驱动客机里的测量脚本。
- 两个 VMM 的 Geekbench 5 已按同一方法交替复测（2026-11-26，两批各 6 轮）：crosvm 6 轮有效、中位单核 942 / 多核 1777（926–1137 / 1739–1861），gameDroid 5 轮有效、中位单核 893 / 多核 1844（868–943 / 1808–1960），两者基本持平。此前 gameDroid 的单次 502 / 772 没有复现，按离群样本处理。证据见
  [`docs/status/2026-11-25-m0-baseline.md`](../../docs/status/2026-11-25-m0-baseline.md) 的“2026-11-26 最终交替复测”一节。
- gameDroid 的 Geekbench 5 跑通需要先上滑解锁屏幕、把 `buried_eth2` 改回 `eth2` 拿到 DHCP，再用宿主上的 204 服务（`net204.py` + `captive_portal_http_url`）让连通性验证通过；这些步骤已并入 `scripts/gamedroid-geekbench.script` 与 `gamedroid-network.ps1`。
- crosvm 的客机网络已修通：`0006` 修掉 Windows vhost-user net 队列启动的单行 bug 后，
  slirp 的 DHCP 给出 `10.0.2.4/24`；需要 `no_timer_check`，并把 `buried_eth0` 改回
  `eth0` 才能被 EthernetTracker 接管。
- crosvm 的 Geekbench 5 最早在 2026-11-25 采到三次：单核 978 / 1017 / 959、多核
  1890 / 1871 / 1827（2 vCPU / 4 GiB），中位数 978 / 1871；2026-11-26 的交替复测
  已用新数据替代这三个单点，见上一条。通路是 `scripts/crosvm-geekbench.script`：
  ttyS0 只做一行引导，命令与截图都走 TCP 反连 shell。
- 多核时钟已达成：`clock-test.ps1` 在 2 vCPU、自动授时开启时测得两个 vCPU 的速率差
  ≤0.04 ppm、同一 TSC 时刻读数差 ≤0.4 µs、10 s 内漂移 ≤0.3 µs；宿主时钟已同步，
  `host-clock.ps1` 复测偏差 0.06 s 以内。
- 冷启动到可操作已采：crosvm 用 logcat（virtio-console num=3，`logcat-host.py`）打点，
  home resumed 约 38 s（框架层判定）；gameDroid 为 boot 46.6 s + Settings
  `am start -W` 3.1 s。crosvm 的 GPU 窗口在宿主上仍是隐藏的 1×1，"可操作"还不是窗口
  层面的事实。
