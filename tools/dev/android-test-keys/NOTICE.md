# Android test keys (AOSP `test-keys`)

`platform.pk8` 与 `platform.x509.pem` 取自 AOSP 公开的测试签名密钥：

<https://github.com/aosp-mirror/platform_build/tree/master/target/product/security>

| 文件 | SHA-256 |
|---|---|
| `platform.pk8` | `1ad8ef556870edb70f69a9d3c112544c07de5162ba440d84d33f8bb0c5962875` |
| `platform.x509.pem` | `9837de028f460c35cc8d3fa45f14eecce30f6fbfe4b93d399aef1acb80c20d14` |

这组密钥是 Google 公开分发的测试密钥，任何人都能下载，签名本身不证明来源。项目用它只有一个原因：`openwsa_x86_64` 镜像以 `test-keys` 构建，用同一组平台密钥重打的客机代理 APK 才能通过 `APK_INSTALL` 覆盖安装到系统分区。证书指纹（`c8a2e9bc…92ab8`）由 `guest/agent/build-agent.ps1` 在签名后核对。

`platform.pk8` 是**私钥**。它公开可用，但不要用于任何需要可信的场景。镜像继续沿用这组 `test-keys` 是 [ADR-0025](../../../docs/adr/0025-image-freeze-scope.md) 的决定：客机只是宿主上的虚拟机，宿主用户本来就完全控制它，因此不为镜像保管自有发布密钥。

其它 `debug.keystore` 由各构建脚本在 `build/` 下按需生成（口令 `android`），不入库。
