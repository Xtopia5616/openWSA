# 构建指南

## 启动器

### 环境

- Windows 11 x86_64，Build 22000 或更高
- Rust 1.100 或更高，默认 `x86_64-pc-windows-msvc` 工具链；版本与组件（`rustfmt`、`clippy`）由仓库根目录的 `rust-toolchain.toml` 固定，rustup 首次运行时会自动安装
- 已安装 Visual Studio 生成工具（C++ 桌面开发工作负载）

启动器（`openwsa.exe` 与 `openwsa-gui.exe`）使用 `eframe`（`egui` + `glow`）与 `rfd` 构建高 DPI 图形界面及原生系统对话框，并通过 `windows-sys` 实现原生 CLI、管道 I/O、注册表探测、多窗口渲染与托盘集成；可通过 `tools/dev/vendor.sh` 配合 `cargo vendor` 保持离线环境可构建。

### 命令

```powershell
cargo build --workspace
cargo test --workspace
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo run -p openwsa-launcher -- doctor
```

`doctor` 只读取系统状态，不创建虚拟机、不改注册表。默认退出码为 0，`--strict` 在任一检查失败时返回 1。持续集成使用默认模式做冒烟运行：托管 runner 通常没有启用 WHP，严格模式会让它失败。`doctor` 已包含系统剩余可提交内存（`available_page_file`，提前拦截大内存实例触发的 `Win32 1455`）、真实硬件 Vulkan 物理设备与软件 ICD 区分，以及非 Hyper-V 监控程序 CPUID 签名识别。

构建完成后，可通过安装引导脚本一键部署到 `%LOCALAPPDATA%\OpenWSA`（含开始菜单快捷方式、用户 `PATH` 与 `.apk` 关联）：

```powershell
.\tools\installer\install-openwsa.ps1 -MediaDir <导出的镜像目录>
```

### 持续集成

`.github/workflows/ci.yml` 包含两条检查任务：

- `windows-latest`：执行格式化检查、Clippy、测试、构建与 `doctor` 冒烟运行，按 `rust-toolchain.toml` 安装固定版本工具链。
- `ubuntu-latest`：对 `image/*.sh` 运行 `bash -n` 与 `shellcheck -x`，运行 `image/tests/` 下的 Python 单元测试，并对固定上游提交（`573d0db04bf77a7ed439d03b2c5619004bffd1c4`）的 crosvm 顺序验证 `vmm/crosvm/*.patch` 应用无冲突，防止脚本与补丁随提交腐化。

## 系统镜像（M2）

客机内核与系统镜像分开构建。内核用 `image/kernel.sh` 按官方内核的源码清单以 Kleaf 编译，构建机按 Linux x86_64、16 个以上逻辑 CPU、32 GB 内存与 150 GB 可用磁盘估算；日常直接跑 `preflight` + `build ... openwsa`，无需每次先编 `stock`。系统镜像用 `image/aosp17.sh` 从固定版本的 AOSP 17 源码构建基线及 `openwsa_x86_64` 产品，构建机按 64 GB 内存与 400 GB 可用磁盘准备（双变体封版构建按 600 GB），云端建机、同步与收尾见 [云构建机工具](../tools/cloud/README.md)；同步前脚本会强制校验最低可用磁盘，`stage` 采用校验后增量同步以保留未改动文件时间戳（并支持 `--digitalis` 与 `--agent` 解耦预编译包暂存），构建前先用 `preflight`（完整源码树可加 `--soong` 跑 `m nothing`）校验 `lunch` 变量、内核命令行、已暂存拷贝文件与第一阶段模块列表，支持 `--patches` 在干净检出基础上临时应用与复位 AOSP 项目补丁，增量重编镜像时可设置 `OPENWSA_SKIP_HOST_PACKAGE=1` 复用已有 host 包及 `OPENWSA_CCACHE=1` 启用宿主 `ccache`。构建命令、产物和 Windows 启动验收见 [系统镜像构建](../image/README.md)。

M0 与 M1 使用 Google 预编译的 Cuttlefish 镜像，不需要先搭建构建机。

## VMM（crosvm Windows 分支）

[ADR-0002](adr/0002-vmm-base-selection.md) 已选定 crosvm 为唯一 VMM 底座。crosvm 源码位于仓库外（许可证 BSD-3-Clause，与上游一致以便回馈），自带 `rust-toolchain.toml`（Rust 1.88），与本仓库启动器的 Rust 1.100 并存，rustup 会按目录自动切换：

```powershell
.\tools\m0\build-crosvm.ps1
```

脚本把源码克隆到仓库外的 `.m0/crosvm`，下载并校验 `protoc 21.12`，按序应用 [`vmm/crosvm/`](../vmm/crosvm/README.md) 下的本地补丁，然后构建 `all-msvc64,whpx,stats,composite-disk`（传入 `-GfxstreamLibDir` 时启用 `gfxstream,gfxstream_display`）。

注意：

- 当前 `vmm/crosvm/` 存放了 M0–M1 积累的 18 个补丁文件，M3 将收敛为独立 fork 仓库上的主题提交栈，避免多个显示补丁叠加修改同一文件引发冲突。
- 实验阶段的 `-Sandbox` 构建（补丁 `0019`）因链接 Chromium 预编译 `libsandbox.lib` 而依赖机器上的 MSVC 调试版 UCRT（`ucrtbased.dll`），仅限装有 Windows SDK 的开发机使用；M4 发版前将移除该调试运行时依赖（[ADR-0017](adr/0017-vmm-sandbox-performance.md)）。
- 现已由 `openwsa` 原生启动器（`openwsa run` / `openwsa` 图形界面）直接接管 VM 进程编排，不再要求用户机器安装 PowerShell 7 或 Python 3；`vmm/crosvm/run-direct.ps1` 仅保留用于早期实验复现。

## 故障排查

### WHP 不可用

在“启用或关闭 Windows 功能”中勾选“Windows 虚拟机监控程序平台”，重启。该操作需要管理员权限。`doctor` 会区分四种情况：缺少 `WinHvPlatform.dll`、缺少 `WHvGetCapability` 导出、接口调用失败、接口正常但虚拟机监控程序未运行。

### 启动大容量客机报 Win32 1455 / 1450

Windows 错误 `1455`（`ERROR_COMMITMENT_LIMIT`）或 `1450` 表示宿主剩余可提交内存（物理内存加页面文件上限减去已提交量）不足以分配客机共享内存与图形映射，即使任务管理器显示仍有空闲物理内存也会发生。增大系统页面文件、关闭高提交内存的后台进程，或暂时调小 `-MemoryMiB` 即可解决。

### Vulkan 未枚举到硬件设备

安装或更新显卡驱动，运行 `vulkaninfo --summary` 对照。`doctor` 直接调用 Vulkan 加载器枚举物理设备，不依赖 `HKLM\SOFTWARE\Khronos\Vulkan\Drivers` 注册表项：新版加载器还会从设备的 PnP 注册信息发现 ICD。

### 输出中文乱码

`doctor` 在标准输出连接控制台时把代码页切到 65001。输出被重定向到文件或管道时按 UTF-8 解释。
