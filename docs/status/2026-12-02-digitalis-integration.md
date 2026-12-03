# 2026-12-02 Digitalis ARM64 翻译接入

本文记录 Digitalis 以源码方式接入 `openwsa_x86_64` 的过程与结论，对应 [ADR-0004](../adr/0004-arm-translation-digitalis.md)。构建在 `i-6wefrbu40sgfbfoxhtga` 上完成，镜像为 `out/m2-dist.V3IEqh`。

## 结论

上游预编译包不能用在 Android 17 上，改用源码集成后一次通过。镜像含 ARM64 NativeBridge，`ro.dalvik.vm.native.bridge=libberberis_arm64.so`，21 个 proxy 库与 ARM64 guest 世界全部就位。

| 事项 | 结果 |
|---|---|
| 预编译包 | `digitalis-prebuilts-android17-2026-11-23-5d66dd11.tar.gz`，7.5 MB，SHA-256 `682125b3…`，**在 Android 17 上不可用** |
| 源码集成 | `binary_translation` 换为 Digitalis `android17` 分支 `5d66dd11` |
| 构建 | 4897 步，9 分 25 秒，零错误 |
| 产物 | `openwsa_x86_64-img-builder.zip` SHA-256 `8566df0f…`，`sha256sum -c` 通过 |
| 内核模块 | 131 个（`system_dlkm` 90、`vendor_dlkm` 33、`vendor_ramdisk` 11），vermagic `6.12.74-android16-6-g5d97738d6b33` |

`cvd-host_package.tar.gz` 与上一轮 SHA-256 相同（`3e648383…`），与之前几次构建一致。

## 预编译包为什么不可用

官方包（[digitalis_prebuilts](https://github.com/DigitalisX64/digitalis_prebuilts)）的 `digitalis-prebuilts.mk` 用 `PRODUCT_COPY_FILES` 把 74 个产物复制进 system 分区，其中 guest 库来自 `system/lib64/arm64/` 与 `system/lib64/` 两个不同深度的源目录。Android 17 的 Soong 在 `build/soong/fsgen/prebuilt_etc_modules_gen.go` 里把 copy 条目按源目录分组，再用 `filepath.Rel(installDir, destDir)` 反推安装相对路径，分组后算出了 `../../../`，发布阶段直接报错：

```
error: build/soong/fsgen/Android.bp:41:1: module "soong_filesystem_creator":
/system/lib64/arm64/libz.so is outside of the source root
error: ... Path is outside directory: ../../../system/lib64/arm64/libz.so
```

AOSP 对这件事本来就有明确规定：ELF 预编译库不允许经 `PRODUCT_COPY_FILES` 装进 `lib/`、`lib64/`、`bin/`，必须定义 prebuilt 模块。我们此前只被 `PRODUCT_ENFORCE_ARTIFACT_PATH_REQUIREMENTS := relaxed` 放过了前面的检查，最终在 fsgen 才失败。把包改放到官方建议的 `vendor/digitalis/prebuilts/` 也一样，问题在目录结构到分区目录的映射关系，与路径前缀无关。

## 源码集成怎么做的

`image/aosp17.sh sync` 新增 `OPENWSA_DIGITALIS_SOURCE=1`，写一个 Repo local manifest 把 `frameworks/libs/binary_translation` 换成 Digitalis 的 fork：

```xml
<remote name="digitalis" fetch="https://github.com/DigitalisX64" revision="android17" />
<remove-project name="platform/frameworks/libs/binary_translation" />
<project path="frameworks/libs/binary_translation"
         name="platform_frameworks_libs_binary_translation"
         remote="digitalis" revision="5d66dd11e23f7822c13ef7f8f50b64d01bdcaf5d" />
```

两个提交都钉死，与官方预编译包 MANIFEST 里记的 `manifest-sha 9cd17507`、`binary_translation-sha 5d66dd11` 同源。产品侧继承 `frameworks/libs/binary_translation/enable_arm64_to_x86_64.mk`，这个 mk 用 `PRODUCT_PACKAGES` 和 `soong_config_set` 完成接线，不碰 `PRODUCT_COPY_FILES`，因此绕开了上面的 fsgen 问题。

`sync` 在 overlay 模式下自动带 `--force-sync frameworks/libs/binary_translation`：项目换了 remote，Repo 不加这个参数会拒绝改写工作树。同步完成后脚本核对 checkout 是否真的落在 Digitalis 的提交上，避免静默退回 stock Berberis。

`stage`、`preflight`、`build` 后续都从 `.repo/local_manifests/openwsa-digitalis.xml` 的存在推断源码集成已开启，不必重复设环境变量。`preflight` 对两条路线分别校验：源码集成看 `enable_arm64_to_x86_64.mk`，预编译看 `digitalis-prebuilts.mk`，两边都要求 `ro.dalvik.vm.native.bridge` 与非空 `TARGET_CPU_ABI_LIST` 含 `arm64-v8a`。

## 板级配置

`BoardConfig.mk` 新增四行。这是 ARM64-only APK 能安装的前提：guest bionic 变体与 ABI 列表都在镜像构建期由 Soong 生成，事后复制文件补不出来。

```makefile
TARGET_NATIVE_BRIDGE_ARCH := arm64
TARGET_NATIVE_BRIDGE_ARCH_VARIANT := armv8-a
TARGET_NATIVE_BRIDGE_CPU_VARIANT := generic
TARGET_NATIVE_BRIDGE_ABI := arm64-v8a
```

生效标志是 `TARGET_CPU_ABI_LIST=x86_64,arm64-v8a`，构建前已确认。

## artifact path requirement

Digitalis 的 enable mk 往 `PRODUCT_SYSTEM_PROPERTIES` 加四条属性，又经 `native_bridge_support` 带入 `libblasV8.so`。`generic_system.mk` 的 artifact path requirement 要求 system 分区内容和属性都来自它自己的 makefile，于是报：

```
internal error: Device makefile produces files inside generic_system.mk's artifact path requirement.
Offending entries: system/lib64/libblasV8.so
internal error: Device makefile has PRODUCT_SYSTEM_PROPERTIES ... Offending entries:
    ro.berberis.flags=disable-ir-check
    ro.dalvik.vm.isa.arm64=x86_64
    ro.dalvik.vm.native.bridge=libberberis_arm64.so
    ro.enable.native.bridge.exec=1
```

两条都是 native bridge 的正常组成部分：`enable_arm64_to_x86_64.mk` 的注释明确说它在覆盖 `runtime_libart.mk` 里的 `ro.dalvik.vm.native.bridge?=0`；`libblasV8` 则是 `libnative_bridge_guest_libRSSupport` 的必需依赖（b/376873507）。

处理办法是用 AOSP 自己的两条白名单，而不是关掉整棵树的检查：

```makefile
PRODUCT_ARTIFACT_PATH_REQUIREMENT_ALLOWED_LIST += system/lib64/libblasV8.so
PRODUCT_ARTIFACT_PATH_REQUIREMENT_SYSPROP_ALLOWED_LIST += ro.berberis.flags ro.dalvik.vm.isa.arm64 ro.dalvik.vm.native.bridge ro.enable.native.bridge.exec
```

`PRODUCT_ARTIFACT_PATH_REQUIREMENT_SYSPROP_ALLOWED_LIST` 是 `build/make/core/soong_config.mk` 送进 Soong 的专用属性白名单，AOSP 自用它放行 `apexd.config.compressed_apex`。另一条路是把 `PRODUCT_ENFORCE_ARTIFACT_PATH_REQUIREMENTS` 设成 `false`，那样会连整张镜像每个文件的校验一起停掉，代价太大，没有采用。

## 验证

镜像内的证据：

| 检查 | 结果 |
|---|---|
| `system/lib64/libberberis_arm64.so` | 存在 |
| `system/lib64/libberberis_proxy_*.so` | 21 个 |
| `system/bin/arm64/linker64`、`system/lib64/arm64/libc.so` | 存在 |
| `system/etc/ld.config.arm64.txt` | 存在 |
| `ro.dalvik.vm.native.bridge` | `libberberis_arm64.so` |
| `ro.dalvik.vm.isa.arm64` | `x86_64` |

### 运行时翻译验证（2026-12-02 补测通过）

解决 `persistent.cdisk` 缺少 `pci-address=00:14.0` 的启动脚本缺陷后，在 WHP 上完成两项验证：

1. **静态与内核检查**（`whp-digitalis-check-fixed`）：`sys.boot_completed=1` 耗时 21.18 秒，`valid=true`；`ro.dalvik.vm.isa.arm64=x86_64`、`ro.enable.native.bridge.exec=1`、`ro.product.cpu.abilist=x86_64,arm64-v8a`、`ro.berberis.flags=disable-ir-check`、21 个 proxy 库与 `/system/bin/arm64/linker64` 等均就位；`/sys/devices/system/cpu/cpufreq/` 与 `cpuidle/current_driver` 均为空。
2. **ARM64-only APK 翻译执行**（`whp-digitalis-translate3`）：将 `tools/dev/arm64-probe/build/arm64probe.apk`（仅含 `lib/arm64-v8a/libarm64probe.so`，12,767 字节）安装进客机并启动 `org.openwsa.arm64probe/.Probe`：
   - `pm install -r -t` 返回 `Success`，`primaryCpuAbi=arm64-v8a`；
   - `pidof org.openwsa.arm64probe` = `1818`，`/proc/1818/maps` 检出 **`memfd_exec=4`**（`/memfd:exec (deleted)` 映射）；
   - `logcat` 输出 `berberis: trans#5100 ... JIT jit=5100` 与 `Arm64Probe: ABI: arm64-v8a WORKLOAD: 60000299994`，`valid=true`、退出码全 0。

## 排查中的两个坑

1. **`scp` 写错目标**。设备树在构建机上有两份：`/data/builder/openwsa/image/device/...`（仓库副本）与 `/data/builder/openwsa-aosp17/device/...`（AOSP 树里 stage 后的副本）。Lunch 读的是后者。我一度把产品 mk 改在仓库副本上，构建一直报同一个错，而 `grep`、`sha256sum` 看起来都"对"。判断依据是 AOSP 树里那份的行数一直停在旧值。
2. **`m nothing` 能过、整包构建不能过**。用临时补丁把白名单写进 `generic_system.mk` 后 `m nothing` 通过，说明机制可行、问题在产品 mk 有没有真正生效，从而排除了语法方向。该补丁已还原，AOSP 树未留下改动。
