# 镜像第五批改动：microG、联网验证地址、强制可调整大小，以及对第四批的一处修正

本记录列出 2026-12-03 并入下一次 `openwsa_x86_64` 云端构建的改动、没有做的项和原因，以及构建后的验收清单。第四批的改动见[上一份记录](2026-12-03-image-batch-4.md)，两批一起编译一次。这些改动没有在 AOSP 17 树里编译过。本地做了这些静态核对：`image/tests` 19 项通过；`Provisioner.java` 对 Android 类存根用 `javac -Xlint:all` 通过；`OpenWsaSignatureSpoof.java` 对存根用 `javac` 通过；框架补丁对 `android16-release` 的 `ComputerEngine.java` 与 `core/res/AndroidManifest.xml` 用 `git apply --check` 并实际应用通过，`aosp17.sh` 的补丁应用与还原函数在临时仓库里跑通；`fetch.py` 对真实的 FakeStore 发布包校验通过（SHA-256 与发布页一致，证书为 microG 发布证书）。Android 17 的 `frameworks/base` 与 Soong 源码在写这批时读不到，凡对 17 的假设都列在“最可能出错处”。

## 对第四批的修正

`def_stay_on_while_plugged_in` 在框架里是 bool：`DatabaseHelper` 以 `res.getBoolean(R.bool.def_stay_on_while_plugged_in) ? 1 : 0` 写入。第四批把它写成 integer 7，那是另一个类型的同名资源，不会报错也不起作用，“默认不熄屏”实际没生效。现改为 `<bool>true</bool>`，写入值 1（交流电在线时保持唤醒，Cuttlefish 的 health HAL 报告交流电在线）。`image/tests` 新增了类型断言。`config_disableLockscreenByDefault`、`config_canInternalDisplayHostDesktops`、`config_isDesktopModeSupported`、`def_screen_off_timeout` 的名字与类型在 Android 16 源码里对得上。

## 改了什么

| 事项 | 位置 | 说明 |
|---|---|---|
| microG 编入 | `image/microg/`（`microg.lock.json`、`fetch.py`、`integration/`、`patches/`），`aosp17.sh`，`openwsa_x86_64.mk` | 默认编入，`--no-microg` 或 `OPENWSA_MICROG=0` 关闭。决策见 [ADR-0021](../adr/0021-microg-default-restricted-spoofing.md) |
| GmsCore 与 FakeStore | `image/microg/integration/Android.bp`、`microg-prebuilts.mk` | `android_app_import`，`presigned`、`preprocessed`、`privileged`、`system_ext_specific`，不重签、不做 dex 预编译。上游版本 `v0.3.18.252432`，在 `stage` 时下载并校验大小、SHA-256 与发布证书 |
| 受限签名伪造 | `image/microg/patches/frameworks/base/0001-*.patch` | 新增隐藏权限 `FAKE_PACKAGE_SIGNATURE`（`signature|privileged`）和新类 `OpenWsaSignatureSpoof`，在 `ComputerEngine.generatePackageInfo` 里调用一行。只对三个固定包名、系统特权应用、单一签名者且证书为 microG 发布证书时替换 `PackageInfo.signatures`（2026-12-04 修订：`signingInfo` 也一并替换，见 [ADR-0021](../adr/0021-microg-default-restricted-spoofing.md)） |
| 特权权限与默认授权 | `privapp-permissions-microg.xml`、`default-permissions-microg.xml`、`sysconfig-microg.xml` | 白名单按两个 APK 的 `uses-permission` 逐条对照框架清单列出，需要的授予，用不到或有风险的用 `deny-permission` 拒绝（电话、USB、`DUMP`、FakeStore 的安装与卸载应用权限）。默认授予 GmsCore 的定位、账户、通知，FakeStore 的账户、通知。省电与数据节省豁免、隐藏 API 豁免写在 `sysconfig` |
| 联网验证地址 | `Provisioner.applyNetworkProbesOnce` | 首启一次，把 `captive_portal_http_url`、`https_url`、`fallback_url`、`other_fallback_urls` 指向 `connect.rom.miui.com`、`connectivitycheck.platform.hicloud.com`、`wifi.vivo.com.cn` 的 `generate_204`（2026-12-03 实测三者对 HTTP 与 HTTPS 均返回 204），并请求系统重新评估当前网络。清单新增 `ACCESS_NETWORK_STATE`。用户之后改了不会被覆盖 |
| 强制应用可调整大小 | `Provisioner.applyForceResizableOnce` | 首启一次写 `force_resizable_activities=1`，让固定方向的应用在每应用窗口里可缩放。用户可在开发者选项里关 |
| 构建脚本 | `aosp17.sh`、`tools/cloud/build-image.sh` | `stage` 接 `--microg DIR`、`--no-microg`；补丁应用改为可接多个目录；`preflight` 校验 microG 的 APK、产品包、`com.android.location.provider` 与补丁结果；`build-image.sh` 新增 `--agent DIR`、`--no-microg` |

## 没有做的项

- **机型外观**：用户决定不做，原因见第四批记录。
- **摄像头宿主侧视频流**：不改镜像，另行迭代。
- **硬件视频解码**：需要新的 Codec2 与宿主 MFT 桥，不是一次镜像构建能收口的，属 M6 后续。
- **dalvik 堆大小与 AOT 调优**：没有任何实测数据指向缺口，保持 AOSP 默认。
- **`user` 构建**：发布版要先定调试入口、签名密钥与 SELinux 策略，现阶段验收仍依赖 adb root，保持 userdebug。
- **GsfProxy**：没有核实它的发布包，可能要从源码构建，会增加失败面。依赖旧版 GSF 的应用不在首发范围内。
- **microG 的网络定位后端**：Mozilla 定位服务已停，国内可用的后端要另行选择，不在镜像里预置。位置由宿主 `openwsa location` 经 `GPS_PROVIDER` 提供，GmsCore 的融合定位走它。
- **`com.google.android.gms` 的 Play Integrity**：不做，见 ADR-0006。

## 构建

云构建机上：删掉旧的 stage 标记（`<源码目录>/.openwsa-staged`；`run-aosp-build.sh` 用的是 `/data/builder/logs/.staged-ok`），然后

```bash
# 构建机需能访问 GitHub：stage 会下载约 113 MB 的 microG 发布包并校验
bash image/aosp17.sh stage "$SRC" "$KERNEL_DIST" --agent "$AGENT_PREBUILTS"
OPENWSA_REQUIRE_AGENT=1 OPENWSA_REQUIRE_MICROG=1 OPENWSA_REQUIRE_DIGITALIS=1 \
    bash image/aosp17.sh preflight "$SRC" openwsa_x86_64 --soong
bash image/aosp17.sh build "$SRC" openwsa_x86_64
```

或者 `tools/cloud/build-image.sh --force-stage --agent "$AGENT_PREBUILTS" ...`，它做同样三步。`preflight --soong` 是这次最重要的一步：补丁对 Android 17 源码的 `git apply --check`、`Android.bp` 的属性与模块解析、产品包名都在这里几十秒到几分钟内暴露，而不是等编译几小时后。**不要跳过它。**

## 最可能出错处

按概率从高到低。前三项都会在 `preflight` 里报出，不会浪费一次完整编译。

1. **补丁对不上 Android 17。** `ComputerEngine.generatePackageInfo` 里 `packageInfo.packageName = packageInfo.applicationInfo.packageName = resolveExternalPackageName(p);` 之后，以及 `core/res/AndroidManifest.xml` 里 `SET_TIME_ZONE` 权限之后，是两处插入点，补丁只带两行上下文。`preflight` 输出会指出哪一块不匹配；把 17 里对应位置的几十行发给我即可改。补丁已改为只加一个新类加两处插入，把需要匹配的上下文压到最少。
2. **`Android.bp` 属性。** `android_app_import` 用了 `presigned`、`preprocessed`、`dex_preopt.enabled`、`system_ext_specific`，第四批的注释说 17 的 `android_app_import` 属性有限，这几个我没能对 17 核对。报“unrecognized property”时去掉对应行：去掉 `dex_preopt` 一行最安全；`presigned` 与 `preprocessed` 不能去，否则 APK 会被重签，证书校验失效。
3. **`PRODUCT_PACKAGES` 缺 `com.android.location.provider`。** Android 16 的 `base_system.mk` 带它，`preflight` 会校验；GmsCore 把它声明为必需库。
4. **特权权限白名单。** `deny-permission` 元素与 `system_ext` 白名单路径的行为我按 Android 16 的记忆写，未核对 17。若 `system_server` 在 `systemReady` 抛 `not in privileged permission allowlist`，说明还有未列入的权限，日志里会点名。
5. **GmsCore 首次启动的 dex 编译。** 108 MB、5 个 dex，首次开机会让后台编译占用 CPU 一段时间，冷启动与首次空闲数字要等它结束后再测。
6. 第四批的 SELinux、默认权限、loopback 节点等风险项仍然有效，见[上一份记录](2026-12-03-image-batch-4.md)的验收清单。

## 验收清单

接第四批清单之后：

12. **补丁与构建。** `preflight` 输出 `microG: staged and the signature-spoofing patch applies to frameworks/base`；构建产物的 `applied-patches.txt` 记录了补丁 SHA-256；`source-manifest.xml` 里没有因补丁产生的 `-dirty`。
13. **安装。** `pm list packages -f com.google.android.gms com.android.vending` 指向 `/system_ext/priv-app/GmsCore/` 与 `/system_ext/priv-app/FakeStore/`；`dumpsys package com.google.android.gms | grep -E "FAKE_PACKAGE|INSTALL_LOCATION_PROVIDER|flags="` 显示权限 `granted=true`，标志含 `PRIVILEGED`；原生库在 x86_64 下：`dumpsys package com.google.android.gms | grep primaryCpuAbi` 为 `x86_64`。
14. **签名伪造只对 microG 生效。** 用一个调试应用调用 `getPackageInfo("com.google.android.gms", GET_SIGNATURES)`，返回的证书是 Google 的而不是 microG 的；对 `com.android.vending` 同理；`signingInfo` 仍是 microG 证书（2026-12-04 修订后这条改为：`signatures` 与 `signingInfo` 都应等于 `fake-signature`，见 [ADR-0021](../adr/0021-microg-default-restricted-spoofing.md)）。再装一个自己声明了 `fake-signature` 元数据与同名权限的测试应用，查询它的签名，应当是真实签名（补丁不对它生效）。
15. **microG 自检。** 打开 microG 设置的自检页：“签名伪造”“位置提供程序”“省电优化豁免”应为通过；账户与通知权限已授予。
16. **推送与定位。** `dumpsys location` 里 network 与 fused 提供者绑定到 `com.google.android.gms`；`openwsa location 31.2304,121.4737` 后，用一个使用 FusedLocationProviderClient 的应用能读到该位置。
17. **没有收敛不到的回归。** 带 microG 的镜像重测首发指标：空闲 30 秒整机 CPU（目标 ≤ 1%）与主进程工作集（目标 ≤ 2 GB）。超标时用 `--no-microg` 构建同一份源码做对照，把差值记进 [ADR-0021](../adr/0021-microg-default-restricted-spoofing.md)。
18. **联网验证。** 全新 userdata 首启后 `settings get global captive_portal_http_url` 为 `http://connect.rom.miui.com/generate_204`；`dumpsys connectivity` 里以太网网络的 `Capabilities` 含 `VALIDATED`；`logcat -s OpenWSA` 有 `connectivity probes set`。
19. **强制可调整大小。** `settings get global force_resizable_activities` 为 1；`openwsa launch` 起一个固定竖屏的应用，窗口可拖拽缩放。
20. **不熄屏修正。** `settings get global stay_on_while_plugged_in` 为 1（第四批清单第 8 项的预期值已同步改为 1）。
