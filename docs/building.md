# 构建指南

## 启动器

### 环境

- Windows 11 x86_64，Build 22000 或更高
- Rust 1.100 或更高，默认 `x86_64-pc-windows-msvc` 工具链；版本与组件（`rustfmt`、`clippy`）由仓库根目录的 `rust-toolchain.toml` 固定，rustup 首次运行时会自动安装
- 已安装 Visual Studio 生成工具（C++ 桌面开发工作负载）

启动器只使用 Win32 文档化接口，没有第三方依赖，离线环境也能构建。

### 命令

```powershell
cargo build --workspace
cargo test --workspace
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo run -p openwsa-launcher -- doctor
```

`doctor` 只读取系统状态，不创建虚拟机、不改注册表。默认退出码为 0，`--strict` 在任一检查失败时返回 1。持续集成使用默认模式做冒烟运行：托管 runner 通常没有启用 WHP，严格模式会让它失败。

### 持续集成

`.github/workflows/ci.yml` 在 `windows-latest` 上执行格式化检查、Clippy、测试、构建与 `doctor` 冒烟运行。CI 按 `rust-toolchain.toml` 的同一版本安装工具链，不依赖 runner 预装的 stable。

## 系统镜像（M2）

客机内核与系统镜像分开构建。内核用 `image/kernel.sh` 按官方内核的源码清单以 Kleaf 编译，构建机按 Linux x86_64、16 个以上逻辑 CPU、32 GB 内存与 150 GB 可用磁盘估算。系统镜像用 `image/aosp17.sh` 从固定版本的 AOSP 17 源码构建 Cuttlefish x86_64 基线，构建机按 64 GB 内存与 400 GB 可用磁盘准备。构建命令、产物和 Windows 启动验收见 [系统镜像构建](../image/README.md)。

M0 与 M1 使用 Google 预编译的 Cuttlefish 镜像，不需要先搭建构建机。

## VMM（M0 起）

crosvm 分支以独立仓库维护，许可证 BSD-3-Clause，与上游保持一致以便回馈。构建
用固定提交与两个本地补丁：

```powershell
.\tools\m0\build-crosvm.ps1
```

脚本把源码放在仓库外的 `.m0/crosvm`，下载并校验 protoc，应用
[`vmm/crosvm/`](../vmm/crosvm/README.md) 下的补丁，然后构建
`all-msvc64,whpx,stats,composite-disk`。Windows 启动脚本与已知问题同样见该
目录；M0 的结果见
[`docs/status/2026-11-25-m0-baseline.md`](status/2026-11-25-m0-baseline.md)。

如果 M1 改用 gameDroid 的 VMM，VMM 部分的许可证随它的上游。

## 故障排查

### WHP 不可用

在“启用或关闭 Windows 功能”中勾选“Windows 虚拟机监控程序平台”，重启。该操作需要管理员权限。`doctor` 会区分四种情况：缺少 `WinHvPlatform.dll`、缺少 `WHvGetCapability` 导出、接口调用失败、接口正常但虚拟机监控程序未运行。

### Vulkan 未枚举到设备

安装或更新显卡驱动，运行 `vulkaninfo --summary` 对照。`doctor` 直接调用 Vulkan 加载器枚举物理设备，不依赖 `HKLM\SOFTWARE\Khronos\Vulkan\Drivers` 注册表项：新版加载器还会从设备的 PnP 注册信息发现 ICD。

### 输出中文乱码

`doctor` 在标准输出连接控制台时把代码页切到 65001。输出被重定向到文件或管道时按 UTF-8 解释。
