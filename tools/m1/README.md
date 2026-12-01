# M1 GPU 通路实验

探针在 Android 客机内运行。`vulkan` 提交 `vkCmdFillBuffer`，等待 fence，并校验读回的 4 KiB。`gles` 建立 GLES 3 pbuffer、清屏并校验 RGBA 像素。记录两个 `PASS` 标记和所报告的设备名。判定宿主 GPU 通过时，设备还须对应本轮厂商驱动。SwiftShader 和 lavapipe 可作为软件对照。

`gles-bench` 在 1280×720 RGBA pbuffer 上绘制全屏三角形，每帧改变片段着色器输入，同步读回并核对像素。预热 30 帧后记录五组，每组 120 帧。每轮保留 `GLES_BENCH=PASS`、全部样本、GPU 型号与驱动版本。汇报样本中位数与范围，并记录镜像、vCPU、内存、窗口状态和宿主负载。这个指标衡量离屏绘制加同步读回的吞吐，游戏帧率和上屏时延另测。

## 构建客机探针

在仓库根目录运行，`$ndk` 指向 Android NDK，`ninja` 在 `PATH` 中。首轮使用 NDK `28.2.13676358`。

```powershell
cmake -S tools/m1/guest-gpu-probe -B .m1/guest-gpu-probe -G Ninja `
    "-DCMAKE_TOOLCHAIN_FILE=$ndk/build/cmake/android.toolchain.cmake" `
    -DANDROID_ABI=x86_64 -DANDROID_PLATFORM=android-28 -DCMAKE_BUILD_TYPE=Release
cmake --build .m1/guest-gpu-probe
python -c "from pathlib import Path; data=Path('.m1/guest-gpu-probe/guest-gpu-probe').read_bytes(); Path('.m1/guest-gpu-probe.img').write_bytes(data+b'\0'*(-len(data)%512))"
```

## 按显卡验证两个 VMM（M1 基线复现）

> 说明：[ADR-0002](../../docs/adr/0002-vmm-base-selection.md) 已定案 crosvm 为唯一底座，[ADR-0019](../../docs/adr/0019-gpu-matrix-crosvm-only.md) 起社区向 [GPU 兼容性矩阵](../../docs/gpu-compatibility.md) 提交新显卡结果**只需运行下文 `## crosvm` 一节**，不再要求编译和运行 gameDroid 的 VMM。本节的双 VMM 脚本仅供复现 M1 底座对照实验使用。

M1 参考机对照需要把两种 VMM 各跑一遍。复现双 VMM 对照时，换卡需把下面的 `-GpuPciId` 与 `-GpuModel` 换成该卡的厂商、设备 ID 与型号片段；为 crosvm 准备独立的可写 composite disk，为 gameDroid 准备同一构建的 `prepared` 目录。两个 VMM 使用同一份 DLL。crosvm 需要按该 DLL 的文件名生成导入库，运行依赖须能从 crosvm 目录或 `PATH` 加载，可用 `dumpbin /dependents` 核对导入名称。

下面的示例使用参考机（Intel Arc B390）。换显卡时，把 `GpuPciId` 换成该机显卡的 PCI 厂商、设备 ID，把 `GpuModel` 换成客机 Vulkan 设备名与 GLES renderer 共用的型号片段。可用 `Get-CimInstance Win32_VideoController` 查宿主设备 ID 和驱动版本。

```powershell
./tools/m1/run-gpu-matrix.ps1 -Crosvm .m1/crosvm/release/crosvm.exe `
    -GameDroid .m0/src/gamedroid/target/release/gamedroid-run.exe -Prepared $prepared `
    -CrosvmDisk $compositeDisk -CmdlineFile .m0/prepared-hvc/cmdline-net.txt `
    -ProbeDisk .m1/guest-gpu-probe.img -RendererDll $renderer `
    -GpuPciId '8086:b080' -GpuModel 'Arc(TM) B390'
```

脚本依次启动两个 VMM，固定 2 vCPU、2048 MiB、720×1080。两边须完成探针并正常退出，客机指纹须一致。Vulkan 须由 gfxstream 报告预期 PCI ID，GLES 和 Vulkan 的设备名须包含预期型号。保留 `.m1/gpu-matrix/<运行编号>/result.json`、对应的控制台日志和帧文件。JSON 包含驱动版本、探针与渲染器的 SHA-256，以及两边的通过状态。吞吐用下文的 `gles-bench` 另测。

## gameDroid bvmm

`$prepared` 指向 16644040 的 `prepared` 目录，其中 `initrd-gpu.img` 选择 ranchu Vulkan 和 ANGLE。使用独立的一份可写磁盘，准备方法与 [M0 基线](../../docs/status/2026-11-25-m0-baseline.md) 相同。`--apk` 将探针作为第二块只读磁盘提供给客机，脚本从 `/dev/block/vdb` 取出 ELF 并执行两项探针。

```powershell
$rendererDir = "$env:LOCALAPPDATA/Android/Sdk/emulator/lib64"
$renderer = Join-Path $rendererDir 'libgfxstream_backend.dll'
$env:PATH = "$rendererDir;$env:PATH"
& .m0/src/gamedroid/target/release/gamedroid-gpu-check.exe $renderer
& .m0/src/gamedroid/target/release/gamedroid-run.exe $prepared --gpu $renderer `
    --cpus 2 --memory 4096 --display 720x1280 --apk .m1/guest-gpu-probe.img `
    --script tools/m1/scripts/gamedroid-gpu.script --screenshot .m1/gamedroid-frame.ppm `
    > .m1/gamedroid-stdout.log 2> .m1/gamedroid-stderr.log
```

## crosvm

在 x64 Visual Studio Developer PowerShell 中运行。`$renderer` 和 `$rendererDir` 沿用上面的值。首次构建在 `.m1/src/crosvm` 准备独立的源码目录，将实验版 crosvm 放到 `.m1/crosvm`。`-GpuMode gfxstream-guest-angle` 对应由 gameDroid 生成的 `initrd-gpu.img`。

```powershell
./tools/m1/new-gfxstream-import-lib.ps1 -Dll $renderer -OutputDir .m1/gfxstream-import
./tools/m0/build-crosvm.ps1 -Source .m1/src/crosvm -GfxstreamLibDir .m1/gfxstream-import
$env:PATH = "$rendererDir;$env:PATH"
$probeDisk = (Resolve-Path .m1/guest-gpu-probe.img).Path
./vmm/crosvm/run-direct.ps1 -Crosvm .m1/crosvm/release/crosvm.exe `
    -Kernel "$prepared/kernel" -Initrd "$prepared/initrd-gpu.img" `
    -CmdlineFile .m0/prepared-hvc/cmdline-net.txt -Disk $compositeDisk `
    -GpuMode gfxstream-guest-angle -ExtraBlock "$probeDisk,ro=true,sparse=false" `
    -ConsoleScript tools/m1/scripts/crosvm-gpu.script `
    -LogDir .m1/crosvm-gpu-logs -Seconds 150 -ConsoleTimeoutSeconds 180
```

`$compositeDisk` 指向这轮可写镜像副本对应的 crosvm composite disk 描述符。`console.out.log` 保存探针结果与设备名，`main_stdout.log` 保存宿主渲染器日志，`guest-frame.png` 留作显示证据。`run.json` 中的 `valid` 记录启动、控制台和退出流程，GPU 结果以日志里的 `VULKAN=PASS`、`GLES=PASS` 和设备名为准。应用 `0012` 后可加 `-LogcatPipe '\\.\pipe\m1-logcat'` 采集 logcat。

加 `-SeparateGpuProcess` 可让 Windows broker 创建独立渲染进程，此时查 `gpu_stdout.log` 和 `gpu_syslog.log`。要验证沙箱，在上述构建命令加 `-Sandbox`，将 `-Crosvm` 改为 `.m1/crosvm-sandbox/release/crosvm.exe`，同时传入 `-SeparateGpuProcess -EnableSandbox`。构建和实验主机需要能加载 Chromium 沙箱预编译库依赖的 MSVC 调试 UCRT。降权后 `gpu_syslog.log` 应记录 `Lowered sandbox token`。核对 GPU 进程的令牌和客机的两项读回结果。

多 scanout 实验时让 VM 保持运行，`$controlPipe` 取启动脚本输出的控制管道，`$crosvm` 指向当前使用的二进制。

```powershell
& $crosvm gpu list-displays $controlPipe
& $crosvm gpu add-displays $controlPipe --gpu-display 'mode=windowed[640,480],dpi=[160,160],refresh-rate=60'
& $crosvm gpu list-displays $controlPipe
& $crosvm gpu remove-displays $controlPipe --display-id 1
```

用空 watch 文件和 `-ConsoleWatch` 保持客机控制台运行。如同时带 `-ConsoleScript`，先去掉脚本结尾的 `quit`。热插拔前后往 watch 文件追加 `run dumpsys SurfaceFlinger --display-id`，最后追加 `quit`，让启动脚本执行 `crosvm stop`。

Cuttlefish `16644040` 可用 `su 0 insmod /system_dlkm/lib/modules/virtio_balloon.ko` 加载气球驱动。检查客机 `/sys/bus/virtio/drivers/virtio_balloon` 及设备的 `features`，再用 `crosvm balloon 268435456 $controlPipe --wait` 请求充气，随后用大小 `0` 恢复。

用含补丁 `0018` 的二进制、独立的可写镜像副本和 `-BalloonPageReporting -LogLevel DEBUG -ConsoleScript tools/m1/scripts/crosvm-balloon-page-reporting.script` 复查空闲页回报。检查客机回报特性位、`M1_PAGE_REPORTING_REUSE=PASS`、宿主的 `Balloon: discarded … bytes from free page reporting`，以及 `run.json` 的控制台和停机退出码。此实验脚本将回报阶数调为 5，以便在有限时间内产生回报。

## 独立构建 gfxstream

在 x64 Visual Studio Developer PowerShell 中运行，`$clang` 指向 LLVM 21.1.8 的 `clang-cl.exe`。审阅和应用补丁后，CMake 会构建整个宿主后端及其依赖。

```powershell
git clone https://github.com/google/gfxstream .m1/src/gfxstream
git -C .m1/src/gfxstream checkout --detach b8537e6d4db20caaa581d769a8543bddb377a30b
$gfxstreamPatch = (Resolve-Path tools/m1/gfxstream-win-string-log.patch).Path
git -C .m1/src/gfxstream apply $gfxstreamPatch
cmake -S .m1/src/gfxstream -B .m1/gfxstream-clang21 -G Ninja `
    "-DCMAKE_C_COMPILER=$clang" "-DCMAKE_CXX_COMPILER=$clang" `
    -DCMAKE_BUILD_TYPE=Release -DCMAKE_C_FLAGS=-DWIN32_LEAN_AND_MEAN `
    -DCMAKE_CXX_FLAGS=-DWIN32_LEAN_AND_MEAN
cmake --build .m1/gfxstream-clang21
```

在 gameDroid 命令中把 `$renderer` 指向生成的 `gfxstream_backend.dll`。crosvm 则用同一 DLL 生成导入库，在新的 `-TargetDir` 中重编，并将新 DLL 所在目录放到 `PATH` 前面。SDK 的文件名为 `libgfxstream_backend.dll`，生成导入库时保留各自原名。

## GLES 跑分

两种 VMM 使用同一个 `guest-gpu-probe.img`。分别把上文的控制台脚本换成 `crosvm-gles-bench.script` 和 `gamedroid-gles-bench.script`。本轮对照使用 2 vCPU、2048 MiB 及同一个 SDK 渲染器。交替运行各轮，并记录宿主负载。

### AVD

使用单独的 Android 35 Google APIs x86_64 测试 AVD，运行 `emulator -avd <测试AVD> -port 5564 -no-window -no-audio -no-snapshot -gpu host -cores 2 -memory 2048`。看到该实例的 `sys.boot_completed=1` 后，用二进制 ELF 文件运行：

```powershell
adb -s emulator-5564 push .m1/guest-gpu-probe/guest-gpu-probe /data/local/tmp/guest-gpu-probe
adb -s emulator-5564 shell chmod 755 /data/local/tmp/guest-gpu-probe
adb -s emulator-5564 shell /data/local/tmp/guest-gpu-probe vulkan
adb -s emulator-5564 shell /data/local/tmp/guest-gpu-probe gles-bench
```

### Google Play Games on PC 开发版

启动已登录的开发版模拟器，记录产品版本、图形后端和窗口状态。首次启动需要登录 Google 账号。ADB 连接地址按 `adb devices` 的实际输出填写。 [Google 开发版模拟器文档](https://developer.android.com/games/playgames/pg-emulator)

```powershell
adb connect localhost:6520
adb devices
$serial = 'localhost:6520'
adb -s $serial shell getprop sys.boot_completed
adb -s $serial shell getprop ro.product.cpu.abilist
adb -s $serial shell getprop ro.build.fingerprint
adb -s $serial push .m1/guest-gpu-probe/guest-gpu-probe /data/local/tmp/guest-gpu-probe
adb -s $serial shell chmod 755 /data/local/tmp/guest-gpu-probe
adb -s $serial shell /data/local/tmp/guest-gpu-probe vulkan
adb -s $serial shell /data/local/tmp/guest-gpu-probe gles-bench
```

客机启动完成且提供 `x86_64` ABI 后再运行探针。保留 Vulkan 设备、GLES renderer、五组 FPS、宿主 GPU 和驱动版本。若开发版未暴露可核对的设备标识，在对照表记录产品报告的渲染器和图形后端。参考机尚未验证开发版上的 ELF 执行与跑分。该对照在参考机上已标记为无法启动（2026-11-29）：安装器等待的 `GooglePlayGamesServices` 共享服务反复启动超时，开发版前端停在启动画面，ADB 停在 `unauthorized`。本节保留为在可运行且已登录的开发版实例上复现的步骤，参考机没有这一项数据。

### 原生 Windows

使用同一份源码。Windows 版本显式选择 ANGLE 的 Vulkan 后端。在 x64 Visual Studio Developer PowerShell 中运行，`$angleHeaders` 指向包含 `EGL/eglext_angle.h` 的头文件目录，`$angleLibs` 包含 `libEGL.lib` 和 `libGLESv2.lib`，`$angleDlls` 包含匹配的 DLL。本轮头文件取自上述 gfxstream 检出中的 `third_party/opengl/include`，DLL 取自 Android Emulator SDK 的 `lib64/gles_angle`。若只拿到 DLL，可用 `dumpbin /exports` 提取 `egl*`、`gl*` 导出，按 DLL 文件名写入各自的 `.def`，再用 `lib /machine:X64 /def:<文件> /out:<导入库>` 生成导入库。

```powershell
cmake -S tools/m1/guest-gpu-probe -B .m1/native-gles-bench -G Ninja `
    "-DCMAKE_INCLUDE_PATH=$angleHeaders" "-DCMAKE_LIBRARY_PATH=$angleLibs" -DCMAKE_BUILD_TYPE=Release
cmake --build .m1/native-gles-bench
$env:PATH = "$angleDlls;$env:PATH"
& .m1/native-gles-bench/guest-gpu-probe.exe gles-bench
```
