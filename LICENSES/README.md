# 许可证分层

本仓库按模块使用不同许可证，完整文本在本目录。

| 目录 / 组件 | 许可证 | 说明 |
|---|---|---|
| `crates/launcher`、`docs`、`.github` | GPL-3.0-or-later | 启动器、窗口、输入映射、安装器与文档 |
| `image`、`guest` | Apache-2.0 | AOSP 设备树、框架补丁、客机代理与 Codec2 组件 |
| `vmm`（独立仓库） | BSD-3-Clause | crosvm 分支，与上游一致 |
| 内核改动（M2 起） | GPL-2.0 | Linux 内核本身的要求 |

根目录 `LICENSE` 为 GPL-3.0 全文，覆盖启动器与未单独声明的部分。

`openwsa video` 与宿主解码桥可选地调用外部的 **ffmpeg**（GPL-2.0-or-later，或自行构建的 LGPL 版本）。仓库不提交该二进制，由用户或安装器提供；分发时按对应许可证提供源码与声明，见 [ADR-0024](../docs/adr/0024-ffmpeg-video-backend.md)。

启动器以独立进程调用 VMM，两者不链接，许可证互不影响。分发镜像或二进制时，按对应许可证提供源码。
