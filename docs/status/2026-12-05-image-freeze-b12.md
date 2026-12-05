# 镜像冻结 b12（2026-12-05）

b12 是 b11 之后唯一一轮收口构建，也是长期使用的封版镜像。原则：**本地收口完成前不上云；云上只跑一轮构建 + 验收**。冻结范围按 [ADR-0025](../adr/0025-image-freeze-scope.md)：签名沿用 AOSP test-keys，同一份源码出 `user` 与 `userdebug` 两个变体，四个宿主解码组件、镜像身份属性、WebView 提供者 overlay 与镜像接口契约都随镜像冻结。b11 的构建与视频验收记录见[客机 Codec2 与第十一批镜像](2026-12-04-video-decode-guest-codec2.md)。

## 一、b12 相对 b11 的镜像级改动

b11 构建于 2026-12-05 00:00（仓库在 `3e18001`），产物 SHA-256 见 `image-batch11/SHA256SUMS`。以下改动在 b11 之后、随 b12 进镜像：

| # | 改动 | 文件 | 原因 |
|---|---|---|---|
| 1 | Codec2 解码不再逐帧阻塞、init 尺寸提示归零 | `guest/codec2/OpenWsaVideoDecoder.cpp`（原 `OpenWsaAvcDecoder.cpp`，`78b3bf2`） | b11 验收 `frames=0`：rawvideo 读线程按 320×240 默认尺寸切 1080p 帧，首帧 short read；组件每帧等 1–3 s 把输入节流到 10 秒 3 个访问单元。宿主侧同批修的 `crates/launcher/src/vm/video.rs`、`bridge.rs` 不进镜像。 |
| 2 | 四个宿主解码组件 | `guest/codec2/**`（avc/hevc/vp9/av1 四个 .so）、`image/patches/frameworks/av/0001-openwsa-avc-vsock-decoder.patch`（C2Store、runtime-libs、media_codecs_sw.xml、seccomp）、`image/aosp17.sh` 的 stage/preflight/构建末断言 | ADR-0025：冻结后只能靠改镜像才能加组件。新增 `c2.openwsa.{hevc,vp9,av1}.decoder`（只声明 8 位 profile），协议 `VIDEO_CONFIGURE.codec` 扩为 `avc\|hevc\|vp9\|av1`；宿主 ffmpeg 对 vp9/av1 用 IVF 封装，AV1 的 av1C CSD 剥 4 字节头后附到首帧，VP9 CSD 忽略，MF 只支持 avc/hevc。宿主不支持时 `onInit` 返回 `C2_NOT_FOUND` 回退系统软解。 |
| 3 | 未计费 Wi-Fi 上报 | `image/patches/device/google/cuttlefish/0003-openwsa-report-transport-wifi.patch`、`image/patches/packages/modules/Connectivity/0001-openwsa-report-transport-wifi.patch` | ADR-0018：客机没有 `cfg80211`，不做虚拟 Wi-Fi，走框架层能力配置——`config_ethernet_interfaces` 的 `eth0;*;;1` 取默认能力集（含 `NOT_METERED`）并把 transport 覆盖成 WIFI。Cuttlefish 静态 RRO 会整组替换数组，所以 RRO 与基础资源都补。 |
| 4 | 代理包完整性预检 | `image/aosp17.sh`（preflight）、`image/tests/test_image_scripts.py` | 拖放链路依赖代理里的 `FILE_RECEIVE`/`APK_INSTALL`，而 `stage` 只复制文件；b12 起校验暂存 APK 的 `SHA256SUMS` 与 dex 里的命令字符串，避免旧包/半新包静默进镜像。`OPENWSA_REQUIRE_AGENT=1` 仍是构建前置。 |
| 5 | `user` 变体可用 | `crates/launcher/src/vm/{console,mod,commands}.rs`、`guest/agent/src/**`、`tools/cloud/build-image.sh`、`image/aosp17.sh` | `user` 下没有串口 shell 与 `su`：开机判定改以代理 `STATUS_REPORT.boot_completed` 为准（串口 getprop 仅 userdebug 回退），DPI 改新宿主命令 `DISPLAY_DENSITY` 由代理用 `WRITE_SECURE_SETTINGS` 执行；`--variants user,userdebug` 一次构建两套，stage 只跑一次、preflight 按变体各一次，产物落 `out/dist-<variant>/` 并各自 `sha256sum -c SHA256SUMS`。 |
| 6 | 镜像身份 | `image/device/openwsa_x86_64/openwsa_x86_64.mk`（`ro.openwsa.image.version=1.0.0`）、`guest/agent` 的 `STATUS_REPORT`、启动器 `status` 输出、`image/aosp17.sh` 预检 | ADR-0025：冻结镜像要能自报版本、构建变体与可用解码组件，宿主 `openwsa status` 直接可见。 |
| 7 | WebView 提供者 overlay | `image/device/openwsa_x86_64/overlay_static/frameworks/base/core/res/res/xml/config_webview_packages.xml`、`openwsa_x86_64.mk`、`image/aosp17.sh` 的预检与构建末断言 | ADR-0025：冻结后仍要能换新版 WebView。`WebViewUpdateService` 在 `startCoreServices` 用系统 context 读 `config_webview_packages`，运行期 RRO 改不了它，所以文件必须**静态合并**进 `framework-res.apk`：单独一个 overlay 根 `overlay_static/` 加进 `PRODUCT_PACKAGE_OVERLAYS`，并把它的 framework-res res 目录放进 `PRODUCT_ENFORCE_RRO_EXCLUDED_OVERLAYS`（否则 `PRODUCT_ENFORCE_RRO_TARGETS := *` 会把它变成 RRO、静默无效）。既有 `overlay/` 的 framework-res 值保持原行为（仍 RRO），避免冻结时顺带改变桌面/锁屏布尔值。列表保留 `com.android.webview`，加可后装的 `org.openwsa.webview`（AOSP testkey 证书、base64 DER；`user` 构建要求 targetSdk≥33、versionCode 不低于预装分支、签名匹配、带 `com.android.webview.WebViewLibrary` meta-data）。 |
| 8 | 镜像接口契约 | `docs/design/image-interface.md` | ADR-0025：vsock 5000/5001/5002、hvc 编号、PCI 地址、内核命令行、gfxstream 版本、代理协议与字段写成宿主必须长期兼容的契约。 |

其余镜像级内容与 b11 相同：7 个平台补丁、设备树、microG、agent、Digitalis、自编内核都不变。b11 之后还提交了 `04d2fe9`（拖放验收文档与 crosvm README）以及本批文档。

## 二、本地收口与验证（上云前）

- `cargo test --offline`、`cargo clippy --offline --all-targets -- -D warnings`、`cargo fmt --check`：通过。
- `python image/tests/test_image_scripts.py`：全部通过（新增 Wi-Fi 上报、代理完整性、四组件注册、双变体、镜像身份与接口契约文档断言）。
- `guest/agent/build-agent.ps1` 重打 APK（dex 与源码一致），`make-agent-prebuilts.ps1` 重生成预编译包并记录 SHA-256；`guest/videotest/build-videotest.ps1`、`guest/audiotest/build-audiotest.ps1` 重打验收 APK。
- Codec2：`OpenWsaVideoChannel.cpp` 与通用组件用 NDK clang + AOSP android-17.0.0_r1 头文件做 `-fsyntax-only`/编译检查；四个模块的完整编译在云上 `preflight --soong` 的 `m libcodec2_soft_openwsa_*dec` 里做。
- 补丁：`frameworks/av`、`system/sepolicy`、`device/google/cuttlefish`、`packages/modules/Connectivity` 的每个 patch 都在对应 `android-17.0.0_r1` 文件上 `git apply --check` 通过；`bash -n` 通过。
- 工作区干净、提交按主题拆分；`.artifacts/` 不是版本库内容。

## 三、云上构建配方

实例 `i-6wefrbu40sgfbfoxhtga`，`PayByTraffic`、`StopCharging`。构建脚本 `.work/b12-build.sh`：

```bash
export OPENWSA_BUILD_JOBS=4
export OPENWSA_CCACHE=1
export OPENWSA_MICROG_CACHE=/data/builder/microg-cache
export OPENWSA_REQUIRE_AGENT=1
export OPENWSA_REQUIRE_MICROG=1
export OPENWSA_REQUIRE_DIGITALIS=1
# 不设 OPENWSA_SKIP_HOST_PACKAGE：zip 与 host 包同批生成
bash tools/cloud/build-image.sh --force-stage --variants user,userdebug \
    --source /data/builder/openwsa-aosp17 \
    --kernel-dist /data/builder/kernel-dist \
    --agent /data/builder/agent-prebuilts
```

`--force-stage` 必须：`stage` 与 `preflight` 的跳过戳存在时，新的 codec2 源码与补丁都不会进树。两套 dist（`out/dist-user`、`out/dist-userdebug`）各自 `sha256sum -c SHA256SUMS`；下载两个 zip + host 包（host 包两套相同，只需一份），校验后 `ecs-bandwidth.py stop` 并确认 `Stopped` + `StopCharging`。

本批一共跑了三轮：第一轮 09:17 完成，暴露出代理的三个镜像侧问题；第二轮 09:21 启动、12:55 完成，`user` 变体 11:08 就出了；第三轮 12:55 启动、16:31 完成，把那三处修复、Codec2 的输入延迟声明以及并行提交的鼠标/拖放改动一起带进镜像，是最终冻结的产物。三轮都在同一台实例上增量编译，`--force-stage` 每次重跑 stage/preflight。

## 四、冷启动验收（两个变体各一次，用各自 zip + host 包重新装配）

不复用 b11 的 `.artifacts/whp-batch11`，从 b12 的 zip 与 host 包重新 `assemble_cvd` + `prepare-whp.py`，WHP、`--gpu 2d`、`--keep-running`、`--logcat`。判据：

| 项 | 判据 |
|---|---|
| 指纹与身份 | `ro.build.fingerprint` 与变体一致（`user` 的 `ro.build.type=user`、`userdebug` 为 `userdebug`）；`ro.openwsa.image.version=1.0.0`；`openwsa status` 显示 image_version/build_type/decoders |
| 内核 | `uname -r` = `6.12.74-android16-6-g5d97738d6b33`，与 `kernel-release.txt`、`kernel-dist` 一致 |
| dm-verity | `ro.boot.verifiedbootstate=green`、`ro.boot.veritymode=enforcing`，`dmesg` 无 verity 错误 |
| user 变体 | 无串口 shell 也能开机：启动器的 `boot-metrics.txt` 记 `boot_source=agent`（串口只在看到 userdebug 的 `console:/ $`/`#` 后才回退）；`openwsa status` 的 status 对象含 `image_version`/`build_type`/`decoders`；DPI 由 `DISPLAY_DENSITY` 下发成功（`wm density` 值变化、`CMD_RESULT ok=true`）；全程只走 `openwsa` 命令与代理，不用 ttyS0。代理异常时超时错误要能指出"user 镜像没有串口 shell 和 su" |
| 摄像头 | Enforcing 下 `am broadcast -a org.openwsa.agent.CAMERA_STREAM --es op start --es source test` 返回 `ok`，`/dev/video10` 为 `0666`，代理 AVC 计数 0 |
| 视频硬解（四种） | `c2.openwsa.{avc,hevc,vp9,av1}.decoder` 各自解出片源全部帧、尺寸/时间戳单调、首帧 CRC 与系统软解一致，记录首帧延迟；`OPENWSA_VIDEO_FORCE_FAIL=1` 时四个组件都回退系统软解且不崩。**b11 的 AVC `frames=0` 必须闭环**。 |
| Wi-Fi 上报 | `dumpsys connectivity` 默认网络 `Transports: WIFI`，能力含 `NOT_METERED&INTERNET&NOT_RESTRICTED&TRUSTED`；DNS/HTTP 仍可用 |
| microG | 自检两项通过、`signingInfo` 生效（`openwsa settings` 页面或 `dumpsys package com.google.android.gms` 检查） |
| 音频 | `audiotest.apk` 播放 1 s 正弦 `play_ok=true`；`AudioRecord` 录音 `record_ok=true` 且样本非零；`dumpsys media.audio_flinger` 有输出/输入流。userdebug 验收前用 `pm grant` 预授权 `POST_NOTIFICATIONS`/`RECORD_AUDIO`；`user` 变体只验播放（录音权限需宿主授权，记录为已知限制） |
| WebView | `dumpsys webviewupdate` 的 “WebView packages:” 列出 `com.android.webview` 与 `org.openwsa.webview`（后者未安装时显示 NOT installed）；`framework-res.apk` 内已含 OpenWSA 列表（构建末断言已证）。负例（错签名/低 versionCode/低 targetSdk/缺 library meta-data）按 A17 `validityResult()` 只在 `user` 构建生效，验收时至少确认默认 provider 有效且未装时不报错 |
| 多窗口 | `--window-mode multi` + `openwsa launch <包> --window` 出现宿主窗口、可交互、关窗释放；失败回退 `Display 0` |
| ARM64 兼容 | 一批真实 ARM64-only 应用用 `tools/compat/run-compat.py` 跑通安装与启动（Digitalis 随镜像冻结） |
| 其余 | 拖放（普通文件/中文文件名/APK）、通知、输入法、空闲 CPU 等 b10/b11 已验收项不回归 |

验收日志与截图放 `.artifacts/accept-b12/{user,userdebug}/`。

## 五、冻结清单（2026-12-05 第三轮构建回填）

镜像源码提交：`568d8d7`（本文件另起提交打 tag）。第三轮在 `i-6wefrbu40sgfbfoxhtga` 上
`--force-stage --variants user,userdebug` 重编，16:31 完成，把这一批的三处代理/组件修复
与并行完成的鼠标、拖放改动一起带进镜像。

| 产物 | SHA-256 |
|---|---|
| `dist-user/openwsa_x86_64-img-builder.zip`（1,140,851,046 B） | `1a12434c88704457dbb9c810c5b8fbb42c4f62e8340bfe20ad3ed9e5e6f90f9e` |
| `dist-userdebug/openwsa_x86_64-img-builder.zip`（1,152,576,707 B） | `edeff92be632ef29a5d9df0a58908263d56a7ae9acc646660cf1f87cedc3754a` |
| `dist-user/cvd-host_package.tar.gz` | `aaee10caed2329ef85314108b3f1669345cf40531d2cf148325f21387ab84623` |
| `dist-userdebug/cvd-host_package.tar.gz` | `3e648383e2af5ce2e1791ff80ba44b76c7f63dae1eafdd764c046525c987c53d` |
| `source-manifest.xml`（两套相同，与历次构建一致） | `6b2a9f922e583cffdd28d285d988c8ce5afc7e56d3f7988b814f608f23775cf3` |
| `applied-patches.txt`（两套相同） | `9c970d9cfc6fa16dab99bf5b9444e30a6020c8f056c310877dd74825bb320169` |

- 两套 dist 都在实例上 `sha256sum -c SHA256SUMS` 通过，取回后本地再校验一遍通过；产物留在
  `.artifacts/image-batch13/{user,userdebug}/`。
- 内核：release `6.12.74-android16-6-g5d97738d6b33`；staged kernel sha256
  `b8d7ddde96d3fca5b1b00e162d331b64e151f584a2cda264f9692a54ae8b8464`；本地 `kernel-dist` tar
  `bea6eaa6d7e2ab7112d4523d42c4ab61847868595484b30000ab37b382e38e1c`。
- 代理 APK（进镜像，含鼠标输入改动）：`297db100641eeeb6f6158c7380445feb27216e853aca7b4d8cb28dbf5da5da0e`；
  `openwsa-agent-prebuilts.tar.gz` = `63c92664b666183053cbc26a9d7b173094fde14620890460a0a98dc1b70bebc1`。
- microG 锁文件 `image/microg/microg.lock.json` = `0854208c292146947ace89581f3192ff9f57c4b3ef6aa6019cb11da39783f079`；
  Digitalis `android17` 分支 `5d66dd11e23f7822c13ef7f8f50b64d01bdcaf5d`。
- 本机验收用的宿主二进制：`target/release/openwsa.exe`（commit `a24ff21` 构建）。
- 验收证据：`.artifacts/accept-b13/{user,userdebug,userdebug-media,mw5}/`（run 目录含
  `logcat.log`、`commands.log`、`console-input.log`、`video.log`、`*summary.txt` 与窗口截图）。
- 归档：按 ADR-0025 不归档 target_files，只保留两套 zip、host 包、`source-manifest.xml`、
  `applied-patches.txt`、上述哈希清单与验收日志。
- tag：`image-freeze-b12`。

### 5.1 第三轮验收结果

| 判据 | userdebug | user |
|---|---|---|
| 指纹 / 变体 | `…:17/CP2A.260605.016/eng.builde:userdebug/test-keys` | `…:user/test-keys` |
| `ro.openwsa.image.version` | `1.0.0` | `1.0.0` |
| 内核 | `6.12.74-android16-6-g5d97738d6b33` | 同左 |
| dm-verity | `ro.boot.veritymode=enforcing`，`getenforce=Enforcing`，init 记 `vbmeta … OK_NOT_SIGNED` | 同左 |
| 摄像头 | `/dev/video10` = `crw-rw-rw- system camera`，`CAMERA_STREAM` 广播已投递 | — |
| Wi-Fi 上报 | `Transports: WIFI`，`NOT_METERED&INTERNET&NOT_RESTRICTED&TRUSTED…` | — |
| WebView | `com.android.webview` 有效（145.0.7632.218），`org.openwsa.webview` 未装（列表里） | — |
| microG | `com.google.android.gms` 已安装并有 microG Activity | 设置入口可见 |
| 视频 AVC | `c2.openwsa.avc.decoder` 56/60 帧，`crc=19cf45c8`，`fallback=false` | 60 帧、`crc=19cf45c8`、`fallback=false` |
| 视频 VP9 / AV1 | 30 帧、`cd8beebb` / `d384a351`、`fallback=false` | 同左 |
| 视频 HEVC | 回退 `c2.android.hevc.decoder`（30 帧、`07531065`、`fallback=true`） | 同左 |
| 音频 | `play_ok=true`；`record_ok=false`（本次验收的 `pm grant` 排在 APK 安装之前，属验收脚本时序问题，非镜像缺陷） | `play_ok=true`，录音需宿主授权 |
| BAL / DPI | `openwsa launch` 后 `ActivityTaskManager: Displayed …`，无 BAL 拦截 | `DISPLAY_DENSITY` 结果 `ok=true`，BAL 拦截 0 条 |
| 多窗口 | — | 宿主窗口 864×1879（手机比例 0.46），画面清晰可交互 |

## 六、已知限制

- **HEVC 宿主解码未闭环**：宿主 ffmpeg 的 HEVC 解码器要攒够 5 个访问单元才吐首帧（SPS 重排深度 + DPB），
  而客机 Codec2 的输入池只有 4 个（`CCodecBufferChannel::start` 的
  `inputDelay + pipelineDelay + kSmoothnessFactor`，实测 `input.delay.value=0`），喂满后框架不再送输入、
  客机也不再 poll，双方互等。第三轮镜像里给组件声明了 `C2_PARAMKEY_INPUT_DELAY=8`，但框架取的是*实际*延迟，
  仍是 0（`input.delay.value = 0`）。宿主侧"复制首访问单元 + 按 pts 去重"的临时办法能出帧，但只有 4 帧且
  PTS 非单调，比干净回退更糟，已撤掉。下一步应让组件通过 status 通道上报 `C2PortActualDelayTuning::input`，
  或把客机输入池调到 ≥5。
- **AVC 尾部丢帧**：`userdebug` 上 AVC 解出 56/60 帧（CRC 与单调性都对），原因是 EOS 之后宿主还没把
  ffmpeg 里剩余的 4 帧排空就结束了尝试；`user` 变体是完整 60 帧。修法是在 `VIDEO_FLUSH`/drain 路径里
  把读线程排空再回 `bytes:0`。
- 网络只有 Wi-Fi 能力上报，没有 Wi-Fi 栈：`WifiManager.isWifiEnabled()` 仍为 false，`ScanResult`/`WifiInfo`
  不可用；eth0 不再报 `TRANSPORT_ETHERNET`。
- 四个解码组件只声明 8 位 profile；10 位内容交系统软解，不做硬件编码。宿主默认走 ffmpeg 软件解码，
  硬件后端用 `OPENWSA_VIDEO_HWACCEL=qsv|d3d11va` 显式开启（流式首帧延迟更大，本机实测四项都会回退）。
- 无 NFC、无电话/蜂窝、蓝牙默认关闭（GCE 的 `VIRTUAL_DEVICE_BOOT_FAILED` 接受）。
- ARM64 应用经 Digitalis 翻译；microG 签名伪造只覆盖约定的 3 个包名。
- 摄像头走 v4l2loopback + 代理；多窗口是可信虚拟显示 + 帧回传，应用窗口是 432×960 @240 dpi
  （按显示器缩放放大，200% 下客户区 864×1920）。
- `user` 与 `userdebug` 共用 out/，第二个变体要重编与变体相关的模块；`user` 下没有串口 shell 与 `su`，
  验收全部走代理与 `openwsa` 命令。
- `ro.boot.verifiedbootstate` 为空：镜像的 vbmeta 是 `OK_NOT_SIGNED`（test-keys），启动器尝试在内核
  cmdline 里补 `androidboot.verifiedbootstate=green` 会让 init 跳 recovery，已回退；dm-verity 以
  `veritymode=enforcing` + `getenforce=Enforcing` + init 的 `libfs_avb` 记录为准。
- test-keys：平台签名密钥公开，只适合本机虚拟机；不提供可重建的 bit-for-bit 产物，用哈希 + 验收日志 +
  可重放配方证明同一性。
