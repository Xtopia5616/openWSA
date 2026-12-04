# 客机 Codec2 视频解码组件

四个客机自建组件，把压缩码流经 vsock 5002 交给宿主解码，再把宿主解出的 NV12
帧拷进 Codec2 的 `C2GraphicBlock`：

| 组件名 | 编码 | MIME | 协议 `codec` 串 | 模块（.so） |
|---|---|---|---|---|
| `c2.openwsa.avc.decoder` | H.264/AVC | `video/avc` | `avc` | `libcodec2_soft_openwsa_avcdec.so` |
| `c2.openwsa.hevc.decoder` | H.265/HEVC Main | `video/hevc` | `hevc` | `libcodec2_soft_openwsa_hevcdec.so` |
| `c2.openwsa.vp9.decoder` | VP9 Profile 0 | `video/x-vnd.on2.vp9` | `vp9` | `libcodec2_soft_openwsa_vp9dec.so` |
| `c2.openwsa.av1.decoder` | AV1 Main 8-bit | `video/av01` | `av1` | `libcodec2_soft_openwsa_av1dec.so` |

设计见 [ADR-0023](../../docs/adr/0023-guest-codec2-vsock-host-decode.md) 与
[ADR-0025](../../docs/adr/0025-image-freeze-scope.md)，协议见
[客机代理协议](../../docs/design/guest-agent.md) 3.2，宿主实现是
`crates/launcher/src/vm/video.rs` 与 `video_ffmpeg.rs`。

客机这一侧不做解码。宿主既没有 ffmpeg、也没有可用的 Media Foundation 解码器时，
组件在 `onInit` 返回 `C2_NOT_FOUND`；`MediaCodec` 的候选列表由应用逐个尝试，系统
软解（`c2.android.avc.decoder` 等）仍是兜底。宿主有 ffmpeg 时流式播放走 ffmpeg
（可硬解，见 [ADR-0024](../../docs/adr/0024-ffmpeg-video-backend.md)）。

## 文件

| 文件 | 内容 |
|---|---|
| `OpenWsaVideoDecoder.h` / `.cpp` | 通用 `SimpleC2Component` 组件：编码描述结构、接口参数、工作项与帧的对应、NV12→YV12 拷贝、CSD 策略、drain/flush |
| `OpenWsaVideoDecoderFactory.cpp` | 每个模块编一份的薄工厂，导出 `CreateCodec2Factory` / `DestroyCodec2Factory` |
| `OpenWsaBitstreamNormalizer.h` / `.cpp` | AVC/HEVC 输入归一化：avcC/hvcC CSD 与长度前缀 NAL → Annex-B（纯 C++，可独立单测） |
| `OpenWsaVideoChannel.h` / `.cpp` | vsock 5002 客户端：连接、NDJSON 头、裸载荷、`VIDEO_*` 请求与字段解析 |
| `Android.bp` | `libcodec2_soft_openwsa_{avc,hevc,vp9,av1}dec` 四个模块，共用一份源码与 `libcodec2_soft-defaults` |

四个 `.so` 编同一份 `OpenWsaVideoDecoder.cpp`，由模块的 `-DOPENWSA_CODEC_*` 宏选中
一个 `OpenWsaCodecDesc`（组件名、MIME、协议 codec 串、profile/level 默认值与允许
集合、CSD 策略）。“恰好定义一个宏”由源码里的 `#error` 检查：漏定义或重复定义都
编不过，避免某个库悄悄变成别的编码。C2Store 按库加载、每个库只认一个组件名，
所以四个 `.so` 是必须的，不能合成一个。

## 8 位 profile 限制

只声明 8 位 profile，10 位内容交给系统软解（ADR-0025）：

- AVC：沿用原有的 profile 列表（Constrained Baseline/Baseline/Main/Constrained
  High/Progressive High/High）。
- HEVC：只声明 `C2Config::PROFILE_HEVC_MAIN`，默认 `LEVEL_HEVC_MAIN_5_1`。
- VP9：只声明 `C2Config::PROFILE_VP9_0`，默认 `LEVEL_VP9_5`。
- AV1：只声明 `C2Config::PROFILE_AV1_0`，默认 `LEVEL_AV1_2_1`（与 AOSP 的
  gav1/dav1d 组件一致）。

颜色/输出仍声明 `HAL_PIXEL_FORMAT_YCBCR_420_888`，块按 `HAL_PIXEL_FORMAT_YV12`
取（与 AOSP 软解一致）。NV12 的 UV 交织按 `C2PlaneInfo.colInc` 拆到 U/V 两个平面；
宿主行宽与块行宽不同时逐行按宽度拷，对齐多出的列不碰。

## CSD 策略

Codec2 把 CSD（SPS/PPS 等配置）作为 `FLAG_CODEC_CONFIG` 工作项单独送来。宿主
解码器“一次 submit 排一个 pts”，单独提交 CSD 会让后续时间戳整体错一位，所以
组件按编码各自处理，再附到第一个访问单元前一起发：

| 编码 | 策略 | 说明 |
|---|---|---|
| AVC / HEVC | 缓存后附到首个访问单元前 | 先做 Annex-B 归一化（见下节） |
| VP9 | 直接丢弃 | 宿主 ffmpeg 的 VP9 解码器不需要 CSD |
| AV1 | 原样附到首个访问单元前 | 通常是 `av1C`（首字节 `0x81`），宿主剥掉 4 字节头后把配置 OBU 拼进首个访问单元 |

## AVC/HEVC 输入归一化（avcC/hvcC → Annex-B）

宿主只收 Annex-B（`ffmpeg -f hevc` 按起始码切帧）。但 MediaExtractor 从 MP4
取的 HEVC/AVC 不是 Annex-B：**CSD 是 avcC/hvcC 配置记录**，**访问单元是“长度前缀
+ NAL”**。真实播放器与验收 APK 都走 MediaCodec，所以组件在提交前统一归一化
（`OpenWsaBitstreamNormalizer`）：

- **CSD**：首个 `FLAG_CODEC_CONFIG` 载荷首字节为 `1`（configurationVersion）且长度
  足够时按配置记录解析，参数集各加 `00 00 00 01` 后转成 Annex-B，再走上面的
  `kPrepend` 缓存；同时记录 NAL 长度前缀大小（默认 4）。字段偏移依据 ISO/IEC
  14496-15：
  - avcC（5.2.4.1）：byte4 低 2 位 `lengthSizeMinusOne`，byte5 低 5 位
    `numOfSequenceParameterSets`；之后每个 SPS 是“2 字节长度 + 数据”；再 1 字节
    `numOfPictureParameterSets`，每个 PPS 同样是“2 字节长度 + 数据”。
  - hvcC（8.3.3.1）：0..21 是 22 字节固定头（byte21 低 2 位
    `lengthSizeMinusOne`），byte22 `numOfArrays`；每个 array 是 1 字节
    （`array_completeness` + 保留位 + `NAL_unit_type`）、2 字节 `numNalus`，随后每个
    NALU 是“2 字节长度 + 数据”。只输出参数集与 SEI：32/33/34（VPS/SPS/PPS）与
    39/40（SEI），按出现顺序加起始码。
- **访问单元**：若样本不以 `00 00 00 01` / `00 00 01` 开头，且按已知的
  `nalLengthSize` 能**恰好**切分到样本末尾（每段长度非零），就把每段 NAL 前加
  `00 00 00 01` 再提交；切分不完整时原样提交（兼容 Annex-B 片源与未知封装）。
- **幂等**：已以起始码开头的数据直接原样通过；CSD 解析成功后，后续帧直接按记住的
  `nalLengthSize` 处理，默认 4 字节。`start/stop/flush` 时重置。
- **AV1/VP9 不受影响**：AV1 的 av1C 原样 prepend，VP9 的 CSD 直接丢弃、访问单元
  原样提交。

## 尺寸提示（`VIDEO_SUBMIT.width/height`）

宿主 vp9/av1 必须知道分辨率才能起 rawvideo 读线程，而 Codec2 的 picture-size 在
configure 对齐之前是占位的 320×240。组件在 `process()` 时读当前 picture-size，
把真实尺寸放进 `VIDEO_SUBMIT` 头：

```json
{"op":"VIDEO_SUBMIT","size":N,"pts_us":N,"width":W,"height":H,"key":K}
```

- W/H 是客户端 configure 后的真实尺寸；仍是 320×240 占位值时发 `0/0`，表示
  “还不知道，等码流里的头”。`onInit` 的 `VIDEO_CONFIGURE` 沿用同一口径。
- 向后兼容：宿主老版本按 key 取字段，多出来的 `width`/`height` 不影响解析；AVC/
  HEVC 的宿主仍以 SPS 为准。

## 组件行为

- **一帧进、一帧出**：`process()` 送一个访问单元后最多合计等 30 ms 收帧，把最早
  的待完成工作项交出去；等不到就先把工作项挂着，由下一次输入或 drain 收尾。不能
  逐帧长阻塞：ffmpeg/qsv 要先攒够输入才会吐帧，每帧等 1–3 秒会把输入节流到
  “一帧数秒”（2026-12-05 的 `frames=0` 根因之二，`78b3bf2` 修复）。
- **init 尺寸提示归零**：init 时 picture-size 若 ≤320×240，按 `0×0` 发给宿主，
  避免宿主按默认尺寸切 1080p 帧（`frames=0` 根因之一）。
- **输出块**：见上。
- **回退**：连接失败、`VIDEO_CONFIGURE` 失败时 `onInit` 返回 `C2_NOT_FOUND`；
  应用按候选列表落到 `c2.android.*.decoder`。
- **背压**：`VIDEO_SUBMIT` 返回 `busy` 时重送同一访问单元（最多 20 次、每次 2 ms），
  不跳帧。宿主输出队列上限 12 帧，组件在每次 submit 后取走已就绪的帧。

## 镜像集成

`bash image/aosp17.sh stage` 会把本目录复制到
`device/openwsa/openwsa_x86_64/codec2/`。让它真正被用起来还需要
`image/patches/` 里的五处改动（都由 `preflight --soong` 检查，四个编码各一条）：

1. `frameworks/av/media/codec2/vndk/C2Store.cpp`：平台组件的库列表加四个
   `libcodec2_soft_openwsa_{avc,hevc,vp9,av1}dec.so`。
2. `frameworks/av/media/module/codecserviceregistrant/Android.bp`：
   `libcodec2-runtime-libs` 的 `runtime_libs` 加四个同名模块，库才会进
   `com.android.media.swcodec` APEX。
3. `frameworks/av/media/libstagefright/data/media_codecs_sw.xml`：声明四个组件，
   `rank="512"` 让它们排在进程内软解之前。**不标 `software-codec`**：宿主用
   d3d11va/qsv 时这是真的硬件解码，标成软解会让要求硬件加速的应用直接跳过它。
4. `system/sepolicy/private/mediaswcodec.te`：`unconstrained_vsock_violators` 与
   `vsock_socket` 的 allow 规则。
5. `frameworks/av/services/mediacodec/seccomp_policy/mediaswcodec-x86_64.policy`：
   放行 `socket` / `connect` / `poll`。

构建末 `aosp17.sh` 还会拆开 `com.android.media.swcodec.apex`，确认四个
`lib64/libcodec2_soft_openwsa_*dec.so` 与 APEX 内 `etc/media_codecs.xml` 的条目
都在——只检查输入文件的话，`runtime_libs` 写错或 XML 装到别的路径都能编过。

## 本地校验

不依赖 AOSP 全量构建，可用 NDK clang 对组件与通道做编译（`-c`，不链接）。AOSP 17
的头文件从 googlesource 取到 `.work/codec2-check/` 下，这些是本地校验材料，不进
提交：

```powershell
pwsh .work/codec2-check/verify-codec2.ps1        # NDK clang 编组件/通道/归一化
pwsh .work/codec2-check/run-normalizer-test.ps1  # MSVC 宿主单测 avcC/hvcC 转换
pwsh .work/codec2-check/run-real-assets.ps1      # 真实 MP4 的 hvcC/avcC + 首样本
# 日志：.work/codec2-check/build-codec2.log、normalizer-test.log、real-assets.log
```

`verify-codec2.ps1` 用 `--target=x86_64-linux-android29 -std=c++17 -Wall -Werror`
分别编译 `OpenWsaBitstreamNormalizer.cpp`、`OpenWsaVideoChannel.cpp`、四个
`-DOPENWSA_CODEC_*` 变体的 `OpenWsaVideoDecoder.cpp` 和
`OpenWsaVideoDecoderFactory.cpp`。`run-normalizer-test.ps1` 用 MSVC 把纯 C++ 的
归一化器编成宿主 exe，跑 avcC/hvcC（4/2 字节长度前缀）、长度前缀访问单元、
Annex-B 原样通过、截断/零长度/误判等用例。`run-real-assets.ps1` 从
`guest/videotest/assets/hd30.hevc.mp4` 取真实 hvcC 与首个长度前缀样本，并用
`ffmpeg -c copy` 把 `hd60.h264` 封成 AVC MP4 取 avcC；断言 CSD 参数集类型
（HEVC 32/33/34，AVC 7/8）、首个样本的 NAL 载荷逐段不变、以及归一化结果再次
输入时按 Annex-B 原样通过。缺的 AOSP 头
（`media/module/foundation`、`system/core/libutils`、`frameworks/native` 的
`arect`/`nativewindow`/`ui`）已从对应 tag 补到 `.work`；本机没有 AOSP 源码树，
链接与 APEX 打包验证仍要等云构建。

## 分发

宿主解码是可选运行时依赖，仓库不提交任何 ffmpeg 二进制：

- 解析顺序 `OPENWSA_FFMPEG` → `openwsa.exe` 同目录 → `PATH`；没有时退 Media
  Foundation（参考机上只有软解，且软解在 EOS 前不出帧，不能流式播放）。
- 随产品分发 ffmpeg 时按 [ADR-0024](../../docs/adr/0024-ffmpeg-video-backend.md)
  的口径：优先 LGPL 构建（`--disable-gpl`，H.264/HEVC 解码、D3D11VA/QSV 都在
  LGPL 范围），随附许可证与对应源码（或书面要约）；H.264/HEVC 的专利许可另行评估。
- `LICENSES/README.md` 记录这条运行时依赖；安装器/文档给出版本与获取方式。

## 已知限制

- 一个组件实例一条连接，进程内不共享解码器；同时播放多路会各起一个宿主 ffmpeg。
- VP9 与 AV1 的访问单元不是 Annex-B：宿主 ffmpeg 后端用 IVF 封装（32 字节文件头 +
  每帧 12 字节帧头）喂 `-f ivf`；Media Foundation 后端只做 `avc|hevc`，对
  `vp9|av1` 回 `{"ok":false}`，由 `auto` 选择 ffmpeg。
- 1080p NV12 每帧约 3.1 MiB，30 fps 约 93 MiB/s。4K 会明显吃带宽，共享缓冲的
  零拷贝方案见 [ADR-0022](../../docs/adr/0022-per-app-window-frame-transport.md)。
- 宿主 ffmpeg 后端按**提交顺序**给帧配时间戳；带 B 帧的码流时间戳单调但不是严格
  的显示顺序。验收用无 B 帧/基线流；完整重排留待后续。
- 不支持播放中改分辨率（APEX 的 XML 因此没有声明 `adaptive-playback`）。
