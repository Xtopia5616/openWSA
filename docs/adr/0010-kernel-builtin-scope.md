# ADR-0010：内核只内置启动必需的 virtio 驱动，不裁剪内核子系统

- 状态：已接受
- 日期：2026-12-01
- 来源：技术路线第三版第 3 节；M2 自编内核验收

## 背景

技术路线原先要求“virtio 驱动全部内置”并“关闭用不到的子系统”。M2 的实测把两件事分开了：内置 virtio 块设备、PCI、控制台、网络与气球驱动，解决的是挂根文件系统、拿控制台输出和让内存管理在加载任何模块之前可用；这几项有明确收益，也已经验证。virtio-gpu、virtio-input、virtio-snd、virtio-media 继续做成模块，在 WHP 上同样能启动、渲染和收发输入，没有出现额外的失败。

驱动内置与否不改变运行期性能，编进内核和做成模块是同一份代码。内置的代价是内核变大、改任何一个驱动都要重编内核并重算模块分区；裁剪内核子系统的收益同样不在性能上，VM exit 和调度抖动才是瓶颈，删内核模块只会让后续外设与兼容性工作失去余地。真正的冷启动拖累来自用户态无用的手机 HAL 与宿主通道等待，这部分由设备树在用户态单独处理（见 ADR-0018）。

## 决策

- 内置范围保持现状：virtio-blk、virtio-pci、virtio-console、virtio-net、virtio-balloon；virtio-fs 已由 GKI 配置内置。
- `openwsa_defconfig` 显式锁定关键内核开关（含 `CONFIG_HYPERV=y`、`CONFIG_HYPERV_TIMER=y`、`CONFIG_NO_HZ_IDLE=y`、`CONFIG_PAGE_REPORTING=y` 及关闭 `CONFIG_IA32_EMULATION`），由 Kleaf 在构建期强校验。
- virtio-gpu、virtio-input、virtio-snd、virtio-media 继续作为模块，从 `system_dlkm`、`vendor_dlkm` 和第一阶段 ramdisk 加载。
- 不裁剪内核子系统：蓝牙、无线、CAN、USB gadget、PPP、9p 等模块保留在内核产物里；用户态 HAL 与系统服务的精简归入设备树（ADR-0018）。
- 构建自编内核时在分离 HEAD 上以临时提交应用补丁、构建后复位，避免 `--config=stamp` 生成带 `-dirty` 后缀的内核版本号。
- 新驱动是否内置的判断标准只有一条：挂根或系统第一阶段必需。满足才内置，其余保持模块。

## 后果

- 模块分区结构与第一阶段装载列表维持 M2 验收时的布局，不再为新增内置而重算。
- 技术路线第 3 节“virtio 驱动全部内置”“关闭用不到的内核子系统”的表述按本 ADR 修订。
- 新增设备驱动时优先给模块；只有启动路径需要的才改内核配置。
- 内核版本号保持干净可复现，体积与模块基线延续 M2 记录。
