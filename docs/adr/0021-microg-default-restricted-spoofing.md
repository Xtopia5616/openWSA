# ADR-0021：microG 默认编入镜像，签名伪造限定在固定包名与证书

- 状态：已接受（2026-12-04 修订：`PackageInfo.signingInfo` 也一并伪造），待重建镜像后验证，见[第五批构建记录](../status/2026-12-03-image-batch-5.md)与[验收记录](../status/2026-12-03-image-batch-5-acceptance.md)
- 日期：2026-12-03，修订 2026-12-04
- 来源：用户决定把 microG 编入镜像；替代 [ADR-0016](0016-microg-optional.md)

## 背景

ADR-0016 把 microG 留作可选项，理由是通用的签名伪造补丁会扩大安全面，也会让“可选兼容层”变成默认行为。现在要让依赖 Google Play 服务客户端库的应用（推送、地图与定位接口、登录）有可用的实现。microG 要工作，系统必须让 `com.google.android.gms` 在被查询签名时报告 Google 的证书。

这个决定不改变 [ADR-0006](0006-play-integrity.md)：microG 不提供 Play Integrity，项目也不伪造硬件证明。

## 决策

- 默认镜像含 microG：`GmsCore`（`com.google.android.gms`）与 `FakeStore`（`com.android.vending`），取自 GitHub 发布页 `v0.3.18.252432`，在 `image/microg/microg.lock.json` 固定大小、SHA-256 与 microG 发布证书。`image/microg/fetch.py` 在 `stage` 时下载并校验，不满足就失败。
- 两个应用以特权应用装入 `system_ext`，保持上游签名，不重签、不做 dex 预编译。
- 签名伪造用受限版本：框架补丁新增隐藏权限 `android.permission.FAKE_PACKAGE_SIGNATURE`（`signature|privileged`，不可由用户授予），并在 `ComputerEngine.generatePackageInfo` 里调用 `OpenWsaSignatureSpoof`。只有同时满足三个条件才替换 `PackageInfo.signatures` 与 `PackageInfo.signingInfo`：包名是 `com.google.android.gms`、`com.android.vending`、`com.google.android.gsf` 之一；包是系统分区的特权应用；包只有一个签名者且证书的 SHA-256 等于 microG 发布证书。两个字段各自只在调用方请求时替换（`GET_SIGNATURES` / `GET_SIGNING_CERTIFICATES`）；`signingInfo` 用同一份假证书重建为单签名、无轮换历史，公钥由该证书导出。`PackageStateInternal.getSigningDetails()` 保留真实证书，签名权限与 `checkSignatures` 仍按 microG 证书判定。
- 2026-12-04 修订：`signingInfo` 从“保持真实证书”改为“一并伪造”。microG 0.3.18 的自检把 `GET_SIGNATURES` 与 `GET_SIGNING_CERTIFICATES` 两个摘要分别与 Google 证书比较，两次都相等才通过；只替换旧接口时，“系统签名伪造”与“包含正确签名”两项都判失败（见[验收记录](../status/2026-12-03-image-batch-5-acceptance.md)第 15 项）。现在两个字段都报告 `fake-signature` 声明的证书。
- 特权权限白名单只授予 microG 需要的部分；电话、USB、电池统计、凭据管理、`DUMP`，以及 FakeStore 的 `INSTALL_PACKAGES`/`DELETE_PACKAGES` 一律在白名单里显式拒绝。
- 构建开关：`OPENWSA_MICROG=0` 或 `stage --no-microg` 不编入，也不应用补丁；`OPENWSA_REQUIRE_MICROG=1` 要求已编入。补丁在 `preflight` 阶段用 `git apply --check` 对 Android 17 源码核对，对不上就在几十秒内失败。

## 后果

- 依赖 Play 服务客户端库的应用多数可以启动并使用推送与定位接口；依赖 Play Integrity、Google 账号服务端能力或 Play 商店下载的应用仍不可用（ADR-0006）。兼容性页面按此标注。
- 镜像增加约 113 MB，GmsCore 的常驻进程增加空闲内存与 CPU。首发的空闲指标（CPU ≤ 1%、内存 ≤ 2 GB）要在带 microG 的镜像上重测，不达标时用 `--no-microg` 构建作为对照。
- 签名伪造补丁要随 Android 版本维护。补丁最初基于 `android16-release` 的 `ComputerEngine` 写成；2026-12-04 的修订用 `android-17.0.0_r1` 的 `ComputerEngine`、`PackageInfoUtils`、`SigningInfo`、`SigningDetails` 核对过插入点与构造方式。`preflight` 仍用 `git apply --check` 对构建树做最终确认，`m services` 负责编译级验证。
- 经公开 API 已经无法区分 microG 的真实证书与 Google 证书：任何应用调用 `getPackageInfo` 拿到的 `signatures` 与 `signingInfo` 都是 `fake-signature` 声明的证书，`hasSigningCertificate` 也会把 Google 证书判为匹配。需要真实签名的系统内部判定（签名权限、`checkSignatures`、安装与更新校验）仍读 `PackageStateInternal.getSigningDetails()`，不受影响。
- 默认不分发 microG 以外的 Google 组件。microG 版本升级只改锁文件。
- 以后若要换成不含补丁的构建，使用 `--no-microg`，不需要改源码。

## 被否的备选

- 沿用 lineageos4microg 的标准补丁（运行时权限，用户可授予）：任何应用都能申请并获得伪造签名，攻击面更大，而且需要改动权限控制器。
- 不改框架、只装 microG：Google 客户端库对 `com.google.android.gms` 的签名校验不通过，多数应用拒绝使用。
