# image/

AOSP 设备树、内核配置与镜像构建脚本从 M2 起放在这里。

- 基线：AOSP 17，与 Digitalis 的 android17 分支对齐。
- 设备树：派生自 Cuttlefish 的 `aosp_cf_x86_64_only_phone`。
- 内核：开启 Hyper-V 客户机支持（参考 TSC 页、合成定时器）、virtio 驱动全部内置（含气球与空闲页回报）、无滴答模式。
- 系统层：只保留 64 位；删除电话、蓝牙等桌面无关组件；系统应用与常用框架提前 AOT 编译；系统分区只读，每实例一层可写分区。
- 构建机：Linux x86_64，64 GB 内存，400 GB 以上可用磁盘。

许可证：Apache-2.0（设备树、框架补丁），内核改动 GPL-2.0。见根目录 `LICENSES/`。

当前状态：未开始。M0 与 M1 使用 Google 预编译的 Cuttlefish 镜像，不需要本目录。
