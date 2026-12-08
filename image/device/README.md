# OpenWSA 设备树

本目录是 OpenWSA 的 Android 设备树源码，按 `image/aosp17.sh stage` 复制到 AOSP 源码树的 `device/openwsa/openwsa_x86_64/`。仓库本身不是 AOSP 检出，设备树放在这里便于评审和版本管理。

`openwsa_x86_64` 首版曾从 Cuttlefish 的 `aosp_cf_x86_64_only_phone` 派生以验证自编内核与 DLKM 分区接入；现已按 [ADR-0018](../../docs/adr/0018-device-tree-desktop-and-hal.md) 切向桌面产品配置（`PRODUCT_CHARACTERISTICS := desktop`、`large_screen_common.mk`、`android.software.freeform_window_management`），Vendor 层基于 Cuttlefish PC 配置（移除电话、`com.google.cf.rild`、`com.google.cf.nfc`、生物识别、振动器、IR、UWB 与 Thread），将传感器替换为客机内自包含的 `com.android.hardware.sensors` APEX（解除对 `/dev/hvc18`、`/dev/hvc19` 与外部 `sensors-host.py` 的启动依赖），设置 `ro.vendor.disable_rename_eth0=true` 与 `DEVICE_VIRTWIFI_PORT := eth0` 去掉 `buried_eth0` 重命名障碍；未计费 Wi-Fi 上报不走虚拟 Wi-Fi（内核没有 cfg80211），由 image/patches/device/google/cuttlefish/0003-openwsa-report-transport-wifi.patch 与 image/patches/packages/modules/Connectivity/0001-openwsa-report-transport-wifi.patch 把 config_ethernet_interfaces 覆盖成 th0;*;;1（默认能力集 + TRANSPORT_WIFI，ADR-0018），并同时预留 Digitalis `digitalis-prebuilts.mk`（[ADR-0004](../../docs/adr/0004-arm-translation-digitalis.md)）与解耦客机桌面代理 `openwsa-agent-prebuilts.mk` 接入位（M3/M4 开发期独立编译迭代，合批收口时打包进镜像）。

`stage` 把内核产物按 Cuttlefish 的预编译布局写进设备树的 `kernel/`（传入 `--digitalis <目录>` 时同步写入 `digitalis/`，传入 `--agent <目录>` 时同步写入 `agent/`）：

| 路径 | 内容 |
|---|---|
| `kernel/kernel-6.12` | 自编 `bzImage`，构建时复制为 `$(PRODUCT_OUT)/kernel` 并打进 `boot.img` |
| `kernel/*.ko` | 内核产物 `system_dlkm/` 中的 GKI 模块，重建 `system_dlkm` |
| `kernel/vendor_dlkm/*.ko` | 内核产物的虚拟设备模块，重建 `vendor_dlkm` |
| `kernel/modules.builtin` | 内置模块列表，用来确认没有把内置驱动再当模块安装 |

设备树的 `BoardConfig.mk` 在包含 Cuttlefish 配置之前设置这些路径，因为 Cuttlefish 的 `PRODUCT_COPY_FILES` 和模块列表在包含时就展开。内置的 virtio 与 vsock 驱动不在产物里，`BoardConfig.mk` 在包含之后把第一阶段模块列表过滤为实际存在的模块。

`kernel/` 目录由脚本生成，不放入版本库。设备树其余文件随仓库提交。

许可证为 Apache-2.0。
