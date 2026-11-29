# M2 客机验证工具

## 自由窗口探针

`desktop-freeform.script` 在已启动的 Cuttlefish 客机里解锁、打开自由窗口支持，用 `--windowingMode 5` 启动 Settings 与 Contacts，并取回截图。它验证的是运行时的自由窗口行为；桌面优先的任务栏与桌面窗口特性要由 desktop 产品配置构建出来。

先用 [系统镜像构建](../../image/README.md#在-windows-上启动) 的方式导出同一个构建的启动文件，再在仓库根目录运行（`$crosvm` 用带 gfxstream 的 Windows 构建，`libgfxstream_backend.dll` 从 Android SDK 的 `emulator/lib64` 加载）：

```powershell
$media = (Resolve-Path .m2/whp-aosp17-cloud).Path
$crosvm = (Resolve-Path .m1/crosvm-standalone/release/crosvm.exe).Path
$env:PATH = "C:\Users\<you>\AppData\Local\Android\Sdk\emulator\lib64;$env:PATH"
.\vmm\crosvm\run-direct.ps1 -Crosvm $crosvm `
    -Kernel "$media/kernel" -Initrd "$media/initrd.img" `
    -CmdlineFile "$media/cmdline.txt" -Disk "$media/os.cdisk" `
    -ExtraBlock @("$media/persistent.cdisk,pci-address=00:14.0") `
    -GpuMode gfxstream-guest-angle -DisplayPreset Legacy `
    -MemoryMiB 2048 -Seconds 180 -ConsoleTimeoutSeconds 420 `
    -ConsoleScript tools/m2/desktop-freeform.script `
    -LogcatPipe '\\.\pipe\cf-logcat' -LogDir .m2/whp-desktop-freeform
```

脚本通过 `netshell` 建立 TCP 反连通道后再取截图，避免 ttyS0 丢字节。`run.json` 应给出 `sys.boot_completed=1` 的时间、控制台与 VMM 退出码 0；任务栈里应出现两个 `mode=freeform` 的任务，截图里的窗口带标题栏。客机若停在锁屏，先按 `crosvm-geekbench.script` 的 `224`、`dismiss-keyguard`、`82`、上滑顺序解锁。
