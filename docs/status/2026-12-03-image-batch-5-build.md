# 2026-12-03 镜像第四、五批云端构建记录

第四批与第五批镜像改动（[第四批](2026-12-03-image-batch-4.md)、[第五批](2026-12-03-image-batch-5.md)）在 `openwsa_x86_64` 上合批编译通过，产物已下载并复核。本文记录构建结果、构建中修掉的问题与尚未完成的启动验收。

## 产物

构建机 `i-6wefrbu40sgfbfoxhtga`（ap-northeast-1c，16 vCPU，61.7 GiB，`PayByTraffic`，30 Mbps），源码树 `/data/builder/openwsa-aosp17`，产物目录 `out/m2-dist.n09sNe`。

| 文件 | 大小 | SHA-256 |
|---|---|---|
| `openwsa_x86_64-img-builder.zip` | 1,156,362,538 B | `fc0d7836e6c1e754134ab7588447236d7c41346a6e4869130fff418103fc8d9e` |
| `cvd-host_package.tar.gz` | 858 MiB | `3e648383e2af5ce2e1791ff80ba44b76c7f63dae1eafdd764c046525c987c53d` |
| `source-manifest.xml` | 247 KiB | `6b2a9f922e583cffdd28d285d988c8ce5afc7e56d3f7988b814f608f23775cf3` |
| `applied-patches.txt` | 131 B | `01c99015548e97a7d7452e2f1a61371fc852cc77bfcc70620a770670f55bc703` |

`cvd-host_package.tar.gz` 与历次构建逐字节一致，`source-manifest.xml` 也相同；只有镜像 ZIP 变化，说明这两批改动只影响镜像内容。`applied-patches.txt` 记录了 microG 签名伪造补丁 `9b92f649…`，构建结束后 `frameworks/base` 已还原为干净检出。

产物在 `.artifacts/image-batch5/`，本地复核 `SHA-256` 一致；`bash image/aosp17.sh verify` 对镜像 ZIP 与 host 包输出 `Cuttlefish archive layout verified.`。

## 构建

沿用 `tools/cloud/build-image.sh` 的三步，`stage --agent` 带上按第四批重打的代理预编译包（`openwsa-agent.apk` 45,670 B，SHA-256 `810a4c02…`），microG 默认编入。内核仍为 `6.12.74-android16-6-g5d97738d6b33`，`system_dlkm` 90、`vendor_dlkm` 42 个模块，`kernel-6.12` 与暂存产物逐字节一致。

构建结束时 `aosp17.sh build` 自动完成：`$(PRODUCT_OUT)/kernel` 与暂存内核比对、模块 vermagic 与分区核对、镜像 ZIP 条目校验、`SHA256SUMS` 生成。

## 构建中修掉的问题

1. **microG 补丁对 Android 17 的 API 不匹配。** 补丁原用 `PackageStateInternal.getSigningInfo()` 与 `SigningInfo`，Android 17 的接口是 `getSigningDetails()` 返回 `SigningDetails`；改为 `details.getSignatures()`。补丁先在本机用真实的 `PackageStateInternal`、`SigningDetails`、`AndroidPackage` 源码核对，再在源码树上 `git apply --check` 通过。

2. **SELinux `neverallow` 拒绝代理写 `/dev/video10`。** `system/sepolicy/private/app.te` 的 neverallow 覆盖 `video_device` 的 `read write`，`openwsa_agent.te` 里的 `allow … video_device:chr_file rw_file_perms` 被策略编译拦下。按第四批记录里预留的退路删掉该规则；代理仍能通过 `camera` 组拿到 DAC 权限，写节点要改由厂商辅助进程完成，客机侧摄像头视频流的验收项因此暂不成立。

3. **microG 预签名 APK 被特权应用校验拒绝。** `check_prebuilt_presigned_apk.py` 要求特权应用的 dex 未压缩，而上游 GmsCore/FakeStore 的 dex 与 JNI 库都是 deflate 的。APK 是预签名的，不能再压平否则会破坏 microG 签名，故对两个模块加 `skip_preprocessed_apk_checks: true` 并在 `Android.bp` 里注明原因。

4. **8 并发 r8 触发 OOM 与内存停顿。** `-j8` 时 16 核机器上并行 r8 各占 4 GB，内核在 19:50 杀掉 java 进程；随后 siso 记录 5 分 58 秒的内存停顿，机器假死，只能强制重启。之后固定 `OPENWSA_BUILD_JOBS=4`（`aosp17.sh` 现已支持该变量），剩余部分顺利跑完。

5. **硬停残留。** 抢占式实例在 15:54 被中断一次（事件 `PreemptibleInstanceInterruption`），留下 685 个 0 字节 `.o/.a/.so` 与 62 个损坏的 metalava srcjar；续跑脚本现在会在构建前删除这两类残留。

## 时间与代价

15:33 开机，21:15 构建成功，21:59 停机，约 5.5 小时。其中约 2 小时花在失败重试上，最大的一笔是 16:12–19:41 的全量编译跑到 99% 才被 SELinux 拦下。

教训：SELinux 策略编译只要两三分钟，microG 两个 APK 的校验同理，都应在全量编译前单独跑（`m system_ext_sepolicy.cil` + 两个模块的预检）。这一点已写进 [AGENTS.md](../../AGENTS.md) 的构建前检查。下一次框架或产品级改动仍会是 1.5 小时量级，小改动才是 20–40 分钟；`out/` 与 ccache 保留在数据盘上，无需重新同步源码。

## 尚未完成

第四批验收清单 1–11 与第五批 12–20 都需要在 WHP 上启动新镜像逐项核对，本地尚未执行，主要是：microG 的安装与签名伪造、联网验证地址、强制可调整大小、不熄屏、区域设置、扩展屏、摄像头节点（第 10 项的视频流已改为走 AOSP 策略豁免，见[摄像头视频流的 SELinux 方案](2026-12-03-camera-stream-selinux.md)，将在下一次构建生效）。启动验收用本机 `.artifacts/image-batch5/openwsa_x86_64-img-builder.zip` 与复用的 host 包组装，不需要再开构建实例。
