# 贡献指南

## 开始之前

- 阅读[技术路线](docs/design/technical-route-v3.md)与[架构决策记录](docs/adr/README.md)。M0、M1 的结论会改变后续设计，动手前先确认当前阶段。
- 当前做到哪一步、卡在哪，见[进度与交接](docs/status/2026-12-10-handoff.md)与[路线图](docs/roadmap.md)。
- 大型改动先开 issue 说明目标与方案；改变已定决策需要新增 ADR，而不是直接改旧条目。
- 项目不做商业发行版，也不接受以绕过安全机制为目标的改动。
- 本仓库大量使用中文文档与提交信息；讨论、issue 与 PR 用中文或英文都可以。

## 开发环境

Windows 11 x86_64，Rust 1.99 或更高，MSVC 工具链。工具链版本固定在 `rust-toolchain.toml`，rustup 会自动安装对应版本与组件。启动器除了 `eframe`、`rfd` 与 `windows-sys` 没有自己的第三方绑定，离线构建见 `tools/dev/vendor.sh`。

提交前运行：

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run -p openwsa-launcher -- doctor
```

涉及 Windows API 的改动要在 Windows 11 上实测，不只是编译通过。`doctor` 只读系统状态，可以放心运行。

## 显卡适配报告

手上有 NVIDIA、AMD 或 Intel 独显时，最有用的贡献是按 `tools/m1` 说明在 crosvm 上跑一遍探针，把结果填进 [GPU 兼容性矩阵](docs/gpu-compatibility.md)（M1 定案后不再要求运行对照 VMM，见 [ADR-0019](docs/adr/0019-gpu-matrix-crosvm-only.md)）：改矩阵里的一行，附 `run.json`、驱动与渲染器校验信息、crosvm 控制台与渲染器日志以及一张客机帧截图。这类 PR 不改代码，不必先开 issue；同一型号有多份报告时，以驱动版本与日期较新的为准。`.m1/` 下的原始产物不入库，只提交矩阵指向的少量证据。

## 提交

- 提交信息用英文，格式为 `area: summary`，例如 `launcher: report Vulkan devices`。
- 每个提交只做一件事；格式化与逻辑改动分开提交。
- 使用 `git commit -s` 签署 DCO，声明有权按所在模块的许可证提交代码。
- 引用第三方代码时，在提交信息与源码注释中注明来源与许可证。

## 许可证

| 模块 | 许可证 |
|---|---|
| `crates/launcher`、`docs`、`.github` | GPL-3.0-or-later |
| `image` | Apache-2.0 |
| `vmm`（独立仓库） | BSD-3-Clause |
| 内核改动 | GPL-2.0 |

提交即表示同意以所在模块的许可证发布。新增目录时在 `LICENSES/README.md` 中登记许可证。

## 不做的事

- 不提交 libndk_translation 或其他需要用户自行提取的闭源组件。
- 不提交用于伪造 Play Integrity 判定或对抗模拟器检测的代码。
- 不把未经测量的性能数字当作结论；数据要附机器配置、驱动版本与测试方法。
- 不在没有 ADR 的情况下改变已定决策。

## 文档

文档用中文书面语，术语统一，同一概念只用一个名称。表格用于并列比较，步骤用编号列表，判断之间的因果与条件写成段落。修改技术路线时同步检查 `docs/roadmap.md` 与相关 ADR 的引用。
