# GPU 兼容性矩阵

本页记录 gfxstream 在各家显卡上的实测结果，并说明怎么提交一组结果。适配范围见 [ADR-0009](adr/0009-gpu-coverage-baseline.md) 与 [ADR-0019](adr/0019-gpu-matrix-crosvm-only.md)：参考机是回归基线，其他显卡由社区用同一份探针在 crosvm 上验证并提交，结果不阻塞里程碑。

## 参考机

| 项目 | 值 |
|---|---|
| 系统 | Windows 11 Pro（Dev），Build 29708.1003 |
| CPU | Intel(R) Core(TM) Ultra X7 358H，16 逻辑核 |
| 显卡 | Intel(R) Arc(TM) B390，PCI `8086:b080` |
| 驱动 | `32.0.101.9034`（M1 复测）、`32.0.101.8860`（首轮） |
| 虚拟化 | WHP 可用，VBS 已启用 |

回归和性能对照在这台机器上做。机器或驱动变化时，旧数据不直接沿用，需要重测。

## 判定一组适配通过的条件

自 [ADR-0002](adr/0002-vmm-base-selection.md) 定案 crosvm 后，社区显卡验证只测 crosvm 通路，不再要求运行 M1 对照用的 gameDroid VMM（[ADR-0019](adr/0019-gpu-matrix-crosvm-only.md)）。其余条件不按厂商放宽：

1. 客机内 gfxstream 报告的 Vulkan 设备 PCI ID 等于宿主显卡的实际 ID；
2. Vulkan 路径通过 4 KiB 填充与读回校验（`VULKAN=PASS`）；
3. GLES 路径（ANGLE on Vulkan）通过像素校验（`GLES=PASS`），设备名包含宿主型号；
4. crosvm 控制台、停机命令与进程退出码均为 0；
5. 记录的驱动版本与本轮宿主实际驱动一致。

SwiftShader、lavapipe 等软件渲染只能作对照，不算通过。

## 矩阵

“通过”指 crosvm 上的 Vulkan 与 GLES 探针均通过并正常停机（参考机在 M1 同时通过了对照 VMM）；“—”表示还没有记录。

| 显卡 | 类型 | PCI ID | 驱动 | crosvm Vulkan | crosvm GLES | 状态 |
|---|---|---|---|---|---|---|
| Intel Arc B390 | 核显 | `8086:b080` | 32.0.101.9034 | 通过 | 通过 | 参考机，已通过（2026-11-26，含 M1 双 VMM 对照） |
| Intel Arc 独显（A/B 系列） | 独显 | 待填 | — | — | — | 待验证，可认领 |
| AMD Radeon 独显（RDNA 2/3/4） | 独显 | `1002:xxxx` | — | — | — | 待验证，可认领 |
| AMD Radeon 核显（RDNA 2/3） | 核显 | `1002:xxxx` | — | — | — | 待验证，可认领 |
| NVIDIA GeForce / RTX | 独显 | `10de:xxxx` | — | — | — | 待验证，可认领 |

认领是指在 issue 或 PR 里说明你有一台可用的机器和打算测的型号，避免重复。没有认领也可以直接交结果。

## 提交一组结果

前置条件：一台满足[快速开始](../README.md#快速开始)环境要求的 Windows 11 机器（WHP 可用）、已安装厂商驱动、能构建带 gfxstream 的 crosvm。具体命令见 [M1 工具说明的 crosvm 一节](../tools/m1/README.md#crosvm)，这里只列产出物。

1. 用 `tools/m1/guest-gpu-probe` 编译探针，镜像按说明补齐 512 字节扇区对齐。
2. 按 `tools/m1/README.md` 启动 crosvm（`-GpuMode gfxstream-guest-angle`）执行 `tools/m1/scripts/crosvm-gpu.script`，核对宿主显卡的厂商与设备 ID（`Get-CimInstance Win32_VideoController` 可查）与客机输出的 PCI ID、型号一致。
3. 需要吞吐数据时再跑 `crosvm-gles-bench.script`，记录五组样本的中位数与范围；这一项可选，结果异常不影响适配结论。
4. 把证据放到 `docs/status/gpu/<日期>-<厂商>-<型号>/`，至少包含：
   - 运行记录 `run.json`，并在说明或附加元数据中写明宿主驱动版本、PCI ID、探针与渲染器 DLL 的 SHA-256；
   - crosvm 的控制台日志（`console.out.log`）与宿主渲染器日志（`main_stdout.log` 或独立 GPU 进程日志）；
   - 一张客机帧截图（PNG）。
5. 在本页矩阵里把对应行改成你的型号、PCI ID、驱动版本和结果，状态写“已通过（日期）”，并在 PR 描述里贴出上面列出的文件路径。

维护者核对口径，不逐卡复测。矩阵行从“待验证”改为“已通过”只认一份可复现的记录；记录缺项时退回补充，不按厂商酌情通过。

## 边界

- 首发版本的兼容性声明只覆盖参考机与矩阵中“已通过”的行，其余标注“未验证”。
- 不承诺参考机以外任何显卡的性能数值。帧率、上屏时延与 GPU 目标（原生 80%）以参考机为准，其他机器的数据只作参考。
- 厂商驱动引起的问题按 issue 记录，回馈 gfxstream 或驱动厂商；本项目内不为单一显卡加特判代码。
- 参考机只有核显，独显特有的路径（独占全屏、多显示器混合显卡切换、VRR）在矩阵里没有对应行，属于后续里程碑的范围。
