# ADR-0004：ARM 翻译默认 Digitalis，libndk 由用户自备

- 状态：已接受
- 日期：2026-11-24
- 来源：技术路线第三版第 0 节、第 4.1 节

## 背景

只带 arm64 原生库的应用需要 NativeBridge 翻译。Digitalis 是开源实现，与 android17 分支对齐，并提供了 AOSP 集成指南与基准结果；libndk_translation 闭源，需要用户从其他渠道提取，项目不能分发。

## 决策

- 默认集成 Digitalis 作为 NativeBridge。
- libndk_translation 作为可选兼容包：由用户自行提供，项目不分发，下载器只校验哈希。
- 通过启动参数在 Digitalis、libndk、关闭三种模式之间切换，同一镜像可以做兼容性与性能对比。

## 后果

- 翻译性能与兼容性由上游决定，发现的问题优先回馈 Digitalis。
- 兼容性测试覆盖三种翻译模式；被加固或反作弊拒绝的应用如实标注。
- 项目不承诺 libndk 的可用性，也不为其兼容性负责。
