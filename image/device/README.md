# OpenWSA 设备树

本目录是 OpenWSA 的 Android 设备树源码，按 `image/aosp17.sh stage` 复制到 AOSP 源码树的 `device/openwsa/openwsa_x86_64/`。仓库本身不是 AOSP 检出，设备树放在这里便于评审和版本管理。

`openwsa_x86_64` 首版派生自 Cuttlefish 的 `aosp_cf_x86_64_only_phone`，保留它的用户态、GPU 通路和 64 位限定，替换产品标识，并把内核指向 `image/kernel.sh` 的产物。按 [ADR-0018](../../docs/adr/0018-device-tree-desktop-and-hal.md)，下一轮构建将设备树从手机形态切向桌面产品配置（`PRODUCT_CHARACTERISTICS := desktop`、`android.software.freeform_window_management`），把传感器替换为客机内静态默认 HAL、移除电话与蜂窝基带等无用用户态服务，并去掉 `buried_eth0` 重命名与未计费网络类型障碍，解除对 20 路 `virtio-console` 端口与外部 `sensors-host.py` 脚本的启动耦合。

`stage` 把内核产物按 Cuttlefish 的预编译布局写进设备树的 `kernel/`：

| 路径 | 内容 |
|---|---|
| `kernel/kernel-6.12` | 自编 `bzImage`，构建时复制为 `$(PRODUCT_OUT)/kernel` 并打进 `boot.img` |
| `kernel/*.ko` | 内核产物 `system_dlkm/` 中的 GKI 模块，重建 `system_dlkm` |
| `kernel/vendor_dlkm/*.ko` | 内核产物的虚拟设备模块，重建 `vendor_dlkm` |
| `kernel/modules.builtin` | 内置模块列表，用来确认没有把内置驱动再当模块安装 |

设备树的 `BoardConfig.mk` 在包含 Cuttlefish 配置之前设置这些路径，因为 Cuttlefish 的 `PRODUCT_COPY_FILES` 和模块列表在包含时就展开。内置的 virtio 与 vsock 驱动不在产物里，`BoardConfig.mk` 在包含之后把第一阶段模块列表过滤为实际存在的模块。

`kernel/` 目录由脚本生成，不放入版本库。设备树其余文件随仓库提交。

许可证为 Apache-2.0。
