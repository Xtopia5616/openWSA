# 文档索引

仓库的文档分五类：面向用户的入口、设计决策、实现约定、构建与运维、过程记录。新增文档时按下面的类别放，并在对应表格里登记。

## 入口

| 文档 | 内容 |
|---|---|
| [README](../README.md) | 项目定位、已定决策、当前状态、快速开始与许可证 |
| [路线图](roadmap.md) | 里程碑 M0–M8 的完成标准、进度与任务清单 |
| [贡献指南](../CONTRIBUTING.md) | 开发环境、提交规范、DCO 与许可证分层 |
| [安全模型](../SECURITY.md) | 威胁模型、客机信任边界与漏洞报告方式 |
| [变更记录](../CHANGELOG.md) | 进入 0.1.0 之前的主要改动 |
| [进度与交接](status/2026-12-10-handoff.md) | 当前做到哪、下一步做什么 |

## 设计

| 文档 | 内容 |
|---|---|
| [技术路线（第三版）](design/technical-route-v3.md) | 整体技术方案、性能目标与里程碑划分 |
| [架构决策记录](adr/README.md) | 25 条已定决策及其代价 |
| [镜像接口](design/image-interface.md) | 宿主与镜像之间的属性、分区与命令行契约 |
| [客机代理](design/guest-agent.md) | `OpenWSAAgent` 的组件、命令与数据通道 |
| [GPU 兼容性矩阵](gpu-compatibility.md) | 社区提交的显卡结果与填写规则 |
| [应用兼容性报告](compat/COMPATIBILITY.md) | 兼容性测试平台的自动生成结果 |

## 构建与运维

| 文档 | 内容 |
|---|---|
| [构建指南](building.md) | 启动器、客机代理、内核与镜像的构建步骤 |
| [系统镜像构建](../image/README.md) | AOSP 17 同步、设备树、打补丁与产物校验 |
| [crosvm 分支](../vmm/README.md) | crosvm 补丁栈与 gfxstream 构建 |
| [云构建机工具](../tools/cloud/README.md) | 云构建、产物回传与本机 WSL2 封版路径 |
| [M0 脚本](../tools/m0/README.md) | 基线测量、crosvm 构建与窗口输入脚本 |
| [验收脚本](../tools/m2/README.md) | 镜像启动验收的全流程脚本 |

## 过程记录

`status/` 下按日期记录每一轮的实测数据、根因与结论。文件是当时状态的快照，不回填后来的结论；结论有变化时由新文件说明。

| 主题 | 文件 |
|---|---|
| M0 基线与交接 | [2026-11-25-m0-baseline](status/2026-11-25-m0-baseline.md)、[2026-11-25-m0-handoff](status/2026-11-25-m0-handoff.md)、[2026-11-25-environment](status/2026-11-25-environment.md) |
| M1 VMM 评估 | [2026-11-26-m1-vmm](status/2026-11-26-m1-vmm.md)、[2026-11-26-m1-gfxstream](status/2026-11-26-m1-gfxstream.md) |
| M2 镜像流水线 | [2026-11-28-m2-cuttlefish-whp](status/2026-11-28-m2-cuttlefish-whp.md)、[2026-12-02-m2-cloud-build](status/2026-12-02-m2-cloud-build.md)、[2026-12-02-digitalis-integration](status/2026-12-02-digitalis-integration.md) |
| WHP 启动与合成特性 | [2026-12-02-whp-boot-blocker](status/2026-12-02-whp-boot-blocker.md)、[2026-12-02-whp-enlightenment](status/2026-12-02-whp-enlightenment.md)、[2026-12-02-pure-win32-sandbox](status/2026-12-02-pure-win32-sandbox.md) |
| 内存、多窗口与 scanout | [2026-12-02-m3-memory-and-scanout](status/2026-12-02-m3-memory-and-scanout.md)、[2026-12-03-gfxstream-runtime-display-black](status/2026-12-03-gfxstream-runtime-display-black.md)、[2026-12-04-multi-window-minimal](status/2026-12-04-multi-window-minimal.md)、[2026-12-05-app-window-mouse-input](status/2026-12-05-app-window-mouse-input.md) |
| 镜像批次 4–10 | [第四批](status/2026-12-03-image-batch-4.md)、[第五批](status/2026-12-03-image-batch-5.md)、[第五批构建](status/2026-12-03-image-batch-5-build.md)、[第六批](status/2026-12-03-image-batch-6.md)、[第七批](status/2026-12-04-image-batch-7.md)、[第八批](status/2026-12-04-image-batch-8.md)、[第九批验收](status/2026-12-04-image-batch-9-acceptance.md)、[第十批验收](status/2026-12-04-image-batch-10-acceptance.md) |
| 摄像头 | [2026-12-03-camera-stream-selinux](status/2026-12-03-camera-stream-selinux.md)、[2026-12-06-camera-camera-pull-host](status/2026-12-06-camera-camera-pull-host.md)、[2026-12-06-camera-provider-mjpeg](status/2026-12-06-camera-provider-mjpeg.md) |
| 视频解码 | [2026-12-04-video-decode-host-bridge](status/2026-12-04-video-decode-host-bridge.md)、[2026-12-04-video-decode-guest-codec2](status/2026-12-04-video-decode-guest-codec2.md)、[2026-12-05-hevc-input-slots](status/2026-12-05-hevc-input-slots.md)、[2026-12-06-hevc-host-fixes](status/2026-12-06-hevc-host-fixes.md) |
| 封版轮 | [2026-12-05-image-freeze-b12](status/2026-12-05-image-freeze-b12.md)、[2026-12-06-final-image-plan](status/2026-12-06-final-image-plan.md)、[2026-12-04-remaining-build-plan](status/2026-12-04-remaining-build-plan.md)、[2026-12-08-final-round-status](status/2026-12-08-final-round-status.md) |
| 0.1.0 收尾 | [2026-12-09-user-acceptance](status/2026-12-09-user-acceptance.md)、[2026-12-09-userdebug-acceptance](status/2026-12-09-userdebug-acceptance.md)、[2026-12-09-gui-polish](status/2026-12-09-gui-polish.md)、[2026-12-09-camera-auto-and-mouse-pipe](status/2026-12-09-camera-auto-and-mouse-pipe.md)、[2026-12-09-camera-auto-and-mouse-bridge-fix](status/2026-12-09-camera-auto-and-mouse-bridge-fix.md) |
| M5–M8 评估 | [M5](status/m5-virtio-opt-and-snapshot.md)、[M6](status/m6-virtio-media-and-camera.md)、[M7](status/m7-dxgi-dcomp-evaluation.md) |
| 分辨率跟随窗口 | [诊断结论](status/2026-12-11-display-follow-diagnosis.md)、[验收记录](status/2026-12-11-display-follow-acceptance.md)、[进度与阻塞](status/2026-12-11-display-follow-progress.md) |

## 写文档的约定

- 中文书面语，术语统一，同一概念只用一个名称；表格用于并列比较，步骤用编号列表。
- 链接用相对路径，`tools/dev/check-links.py` 检查断链，CI 会跑一遍。
- 过程记录里不写“调研了”这类没有结果的话，只写做了什么、数据是什么、结论是什么。
- 改变已定决策时新增 ADR，不改写旧条目，见 [ADR 说明](adr/README.md)。
