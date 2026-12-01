# ADR-0019：社区 GPU 兼容性矩阵只验收 crosvm

- 状态：已接受（修订 ADR-0009 第 2 条）
- 日期：2026-12-01
- 来源：ADR-0002 VMM 底座定案；GPU 兼容性矩阵提交流程

## 背景

M1 期间为在两个候选 VMM 之间做底座定案，ADR-0009 与 `tools/m1/run-gpu-matrix.ps1` 要求每一组显卡验证同时跑通 crosvm 与 gameDroid 的 VMM，两边都正常停机才记为“已通过”。

ADR-0002 已正式选定 crosvm 为唯一 VMM 底座，项目不再维护或分发 gameDroid 的 VMM。继续要求社区贡献者编译、配置并跑通已淘汰的对照 VMM，既增加了一倍的环境准备与排障负担，也会让对照 VMM 自身的兼容性问题误伤 OpenWSA 的显卡适配结论。

## 决策

- 自 M1 收口之后，[GPU 兼容性矩阵](../gpu-compatibility.md)的新增与更新记录只需在 OpenWSA 选定的 **crosvm（WHP + gfxstream）** 通路上通过全部探针与停机检查。
- 保留其它硬性验收标准不变：客机 Vulkan 物理设备 PCI ID 与宿主显卡一致、Vulkan 4 KiB 读回校验通过、ANGLE GLES 3.2 像素校验通过、设备名匹配、crosvm 正常停机且退出码为 0、禁止将软件渲染计为通过。
- 参考机（Intel Arc B390）在 M1 留下的双 VMM 对照记录作为历史基线保留，不回改历史状态文档。

## 后果

- 社区提交 NVIDIA、AMD 及 Intel 独显结果的步骤简化为单 VMM 流程，更容易收集真实硬件覆盖率。
- `docs/gpu-compatibility.md`、`CONTRIBUTING.md` 与 `tools/m1/README.md` 同步调整提交要求，保留双 VMM 脚本参数仅供复现 M1 历史对照使用。
