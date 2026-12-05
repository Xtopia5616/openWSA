# HEVC 宿主解码：4 个输入槽位的根因、修法与当前策略（2026-12-05）

b12 的已知限制写着 HEVC 只能回退软解，并猜"框架取的是*实际*延迟，仍是 0"。这次把根因定到了组件接口的参数注册，改法只有一处；但**构建机已经不存在**，改动暂时进不了镜像或 APEX。同一天在宿主侧落了临时策略：默认不接 HEVC，应用立刻回退系统软解（[ADR-0025](../adr/0025-image-freeze-scope.md) 冻结之后宿主仍可演进）。

## 一、根因

AOSP 17 的 `CCodecBufferChannel::start()`（`frameworks/av/media/codec2/sfplugin/CCodecBufferChannel.cpp`）用组件报的延迟算输入槽位：

```cpp
size_t numInputSlots = inputDelayValue + pipelineDelayValue + kSmoothnessFactor;  // kSmoothnessFactor = 4
uint32_t inputDelayValue = inputDelay ? inputDelay.value : 0;                     // C2PortActualDelayTuning::input
```

组件侧（b12 的 `guest/codec2/OpenWsaVideoDecoder.cpp`）在 `IntfImpl` 构造里先调了 `noInputLatency()`。这个 helper（`SimpleC2Interface.cpp`）把 `C2_PARAMKEY_INPUT_DELAY` 注册成 **const 0**：

```cpp
DefineParam(mActualInputDelay, C2_PARAMKEY_INPUT_DELAY)
        .withConstValue(new C2PortActualDelayTuning::input(0u))
```

同一个类型的第二次 `DefineParam`（b12 里默认 8 的那份）会被忽略，所以框架查到的一直是 0，槽位数 = 0 + 0 + 4 = **4**。b12 第三轮"声明了 `C2_PARAMKEY_INPUT_DELAY=8` 却没生效"不是框架取实际值的问题，是这份 const 定义先占了位置。

二进制可以核对：b12 镜像里 `libcodec2_soft_openwsa_hevcdec.so`（156,176 B）只有**一处** `call ...noInputLatencyEv@plt`，在 `0xf6ec`。

## 二、为什么 4 个不够（用 b12 验收 dump 的真实 AU 量的）

| 输入 | 宿主 ffmpeg |
|---|---|
| 4 个访问单元 | 0 帧（b12 的 HEVC 就停在这里） |
| 5 个访问单元 | 1 帧 |
| 单个 AU + 关 stdin（flush） | 1 帧，`y_crc=8805e042`，与整片解出的第 0 帧一致，20–90 ms |
| 首个 AU 重复 4 次再送后续 | 出的是第 0 帧的拷贝，`Duplicate POC`，解码链被破坏 |
| `bframes=0` 的片源 | 3 个 AU 就出帧 |

`-flags low_delay`、`-threads 1`、`d3d11va`、`qsv` 都试过，阈值不变；MF 的 `HEVCVideoExtension` 不提供 NV12 输出。同样的 4 个槽位下 `c2.android.hevc.decoder` 能解满 30 帧（b12 回退记录），所以瓶颈在宿主解码器的吐帧延迟，不在框架。

## 三、修法（客机组件，一处）

删掉 `noInputLatency()`，只保留 `mInputDelay`（默认 8）。框架拿到 8 之后申请 **12** 个槽位（8 + 4），输入可以跑在宿主前面。

已改在 `guest/codec2/OpenWsaVideoDecoder.cpp`，注释里写明了为什么不能调 `noInputLatency()`；用 NDK r28c + AOSP 17 头文件对四个编码各做了一遍编译检查（`.work/codec2-check/verify-codec2.ps1`，全部通过）。

## 四、为什么还没进镜像或 APEX

- 构建机上已经没有 AOSP 树：实例 `i-6wefrbu40sgfbfoxhtga` 与它的数据盘都已释放（`DescribeInstances`/`DescribeDisks` 在 ap-northeast-1 返回空，账号里只剩 cn-beijing 一台无关的小实例）。重新拉一套 AOSP 17 + 编译不是本轮的代价。
- APEX 必须签名才能装：`pm install --apex` 会校验 APEX 签名与 payload 的 vbmeta，不能只换 `.so`。
- 本地重打包在原理上可行，工具也齐（从 b12 的 `super.img` 解出 system 的 EROFS，取 `com.android.media.swcodec.apex`，`deapexer` 解 payload 的 ext4，换 `.so`，`avbtool` 重算 hash tree，`apksigner` 用仓库里已有的 testkey 重签 APEX），但这是一次性交付、不是可复现流水线，且 `user` 变体没有 shell，下发还得靠代理。本轮没有继续做。
- 结论：改动就位，等下一次能出镜像或 APEX 时验证；验证点看 logcat 里 `CCodecConfig` 的 `input.delay.value` 是否变成 8、HEVC 是否 `fallback=false` 且解出全部帧。

## 五、宿主临时策略（同日落地）

`crates/launcher/src/vm/video.rs` 的 `VIDEO_CONFIGURE` 默认对 `hevc` 回：

```json
{"ok":false,"error":"hevc declined: this image allocates 4 input slots, the host decoder needs 5 access units for the first frame; …"}
```

组件在 `onInit` 拿到失败就返回 `C2_NOT_FOUND`，应用直接落到 `c2.android.hevc.decoder`。之前只有像 `videotest` 那样自己换候选解码器的应用才会回退，普通播放器会一直等第一帧（黑屏）。装了修好的组件之后用 `OPENWSA_VIDEO_HEVC=1` 打开。`openwsa video probe --codec hevc` 不受影响。

## 六、遗留：pts 与显示顺序（宿主桥的独立缺陷）

宿主把输出帧按**提交顺序**配给工作项（`pending_pts` 队列），而 ffmpeg 按**显示顺序**输出。实测：喂 6 个访问单元，出来的第 2 帧是整片的显示序第 1 帧（B 帧），不是解码序第 2 帧。所以带 B 帧的码流交付的 `pts_us` 是解码序的，非单调——播放器上表现为抖动/音画不同步，验收的 `monotonic` 判据也会挂。这条与槽位修复无关，对 AVC-with-B 帧同样成立。

修法方向（都在宿主侧，不需要镜像）：解析 HEVC 的 POC（SPS 的 `log2_max_pic_order_cnt_lsb` + slice header）按显示序排 `pts_us`；或者用第二路 `-f framecrc` 拿到每个输出帧的源包序号再映射；或者把码流塞进带 pts 的容器喂 ffmpeg。第一种最稳，但要一个小的位流解析器加测试。
