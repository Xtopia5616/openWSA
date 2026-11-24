# ADR-0006：不实现 Play Integrity 通过或绕过

- 状态：已接受
- 日期：2026-11-24
- 来源：技术路线第三版第 0 节、第 8 节

## 背景

Play Integrity 的设备完整性（MEETS_DEVICE_INTEGRITY）在 Android 13 及以上要求硬件级证明：引导加载程序锁定、系统为经过认证的厂商镜像。虚拟完整性（MEETS_VIRTUAL_INTEGRITY）专为模拟器设计，但 Google 文档明确目前仅限 Google Play Games on PC，BlueStacks、MuMu、雷电等商业模拟器同样拿不到判定结果。接口由 Google Play 服务提供，microG 不提供。

能通过判定的办法只剩伪造硬件证明，例如使用泄露的设备密钥冒充已认证的真机。

## 决策

项目不实现伪造硬件证明，不提供任何绕过 Play Integrity 的方案。

## 后果

- 依赖设备完整性的海外银行、支付与部分游戏不可用，兼容性页面统一标注“受 Play Integrity 限制”。
- 国内应用大多不依赖 GMS，走各自的风控与模拟器、root 检测，按 ADR-0007 的方式如实暴露，被拒绝的如实标注。
- 加固应用在翻译环境下崩溃的问题，通过兼容性测试发现并回馈 Digitalis。

## 被否的备选

泄露的 keybox 伪造：违反 Google 与应用的服务条款，密钥会被吊销，用户账号可能因此被封，开源项目还要承担持续的法律与声誉风险。
