# ADR-0013：文件共享走 vsock 双通道与挂载桥，不移植 virtio-fs

- 状态：已接受
- 日期：2026-12-01
- 来源：技术路线第 5.4 节；crosvm Windows 分支现状

## 背景

crosvm 的 virtio-fs 设备只对 Android 与 Linux 编译：`devices/device_virtio_fs/src/lib.rs` 开头就是 `#![cfg(any(target_os = "android", target_os = "linux"))]`，Windows 的 vhost-user 入口是 `unimplemented!`。要在 Windows 上用 virtio-fs，得把设备本体、passthrough 后端（现在依赖 libc）和 Windows 文件语义一起移植，按周计。

内核侧已经就绪：`CONFIG_VIRTIO_FS=y`，`virtiofs` 内置。缺的只有宿主侧设备。

vsock 在 Windows 上已经可用，但只支持客机发起的连接，宿主发起的连接仍是 TODO。若把桌面集成的控制信令（窗口、焦点、输入法、剪贴板、通知）与大块数据传输（文件读写、APK 推送）混在同一条连接上，传大文件时会造成界面信令队头阻塞；此外，许多安卓应用直接扫描共享存储路径或 MediaStore，不会主动调起系统文件选择器（SAF）。

## 决策

- 不做 virtio-fs 的 Windows 移植。
- 共享目录由客机内的服务和宿主代理经 vsock 传输；宿主只服务用户明确指定的目录，默认不共享任何路径。
- 连接全部由客机主动发起，但按职责拆成两类独立通道：**控制信令连接**（窗口生命周期、焦点、输入法文本提交、通知、剪贴板）与**数据流连接**（文件分块读写、文件拖放、APK 安装流），避免大块传输阻塞交互信令。
- 客机侧同时规划 `DocumentsProvider`（供系统文件选择器访问）与基于 `StorageManager` / FUSE 的用户态挂载路径（后端共用同一 vsock 文件协议，不改内核），让直接读写共享存储目录的应用也能看到共享文件。
- 共享目录的访问控制、路径逃逸校验、审计和断线重连写入桌面集成代理的设计。

## 后果

- 无需移植 Windows virtio-fs 即可获得文件选择器与路径级共享能力。
- 吞吐受 vsock 与用户态代理协议限制，大文件传输需要分块、流水线读写与进度上报。
- 控制信令不受大文件拷贝或 APK 安装阻塞；连接池与重连生命周期由客机服务统一维护。
- 内核不需要改，virtio-fs 的内置状态保留，作为未来替换方案的余地。
