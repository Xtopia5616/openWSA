# HEVC 两个宿主侧缺陷的修复与端到端验收（2026-12-05 晚～12-06）

[上一份记录](2026-12-05-hevc-input-slots.md) 的 §十一 留了两个宿主侧缺陷：HEVC 只出 8 帧、`monotonic=false`。这次把两处都修了，并且发现第二处还牵到一个客机侧的错误（组件按提交顺序 FIFO 派发输出帧），一并修进 `guest/codec2/`，用**本机 NDK 重建组件 .so + 重打 APEX** 的方式在 b13 冻结镜像上做了端到端验收。结论：**HEVC 连续解满 30 帧，首帧 CRC 不变，pts 单调，四个编码全部通过**。

## 一、修法 1：`VIDEO_SUBMIT` 改成非阻塞（宿主）

**现象**：HEVC `frames=8`，`8 = 12 个输入槽 − 5（解码器首帧延迟）+ 1`。

**机理**：宿主在 `submit` 里同步写 ffmpeg 的 stdin。客机喂满 12 个输入槽后停下，宿主这边的背压链是 `ffmpeg stdout → 读线程 sync_channel(4) → 无人 poll`，于是 ffmpeg 不读 stdin、stdin 管道满、`write_all` 阻塞，`VIDEO_SUBMIT` 迟迟不返回；客机在 submit 返回之前不会 poll，形成"输入不流动 → 不解码 → 不出帧 → 不还输入缓冲"的互等。

**改法**（`crates/launcher/src/vm/video_ffmpeg.rs`）：

- `submit` 只把访问单元（VP9/AV1 已按 IVF 封好）放进**有界输入队列**（16 个），由独立的写线程往 stdin 写；协议线程不再碰管道。
- 队列满时返回 `busy`，对应协议里定义好的可重试错误，组件会先 poll 再重送；`VIDEO_SUBMIT` 收到 busy 时顺手取走一帧并回 `{"ok":false,"error":"busy"}`，把背压链松开。
- 读线程通道从 4 帧提到 8 帧，给突发留余量；`drain` 改成丢弃输入队列的发送端、由写线程写完已排队的字节后关闭 stdin（送 EOF），不再 sleep 300 ms 假装排空。
- `stop_child` 的顺序改成"先丢队列、杀子进程、再 join 写线程与读线程"，因为写线程可能正阻塞在 `write_all` 上。

## 二、修法 2：输出帧按显示序配 pts（宿主 + 客机各一处）

**现象**：`monotonic=false`。宿主按提交顺序把输出帧配给工作项，但 ffmpeg 按**显示顺序**吐帧；带 B 帧的 HEVC 提交序（解码序 = 0,133,66,33,100…ms）与显示序（0,33,66,100,133…ms）不同，画面被贴上了解码序的时间戳。

**宿主侧**（`video_ffmpeg.rs`）：把 `pending_pts` 从 FIFO 换成"当前最小未配 pts"（`BTreeMap<pts, count>`）。ffmpeg 的输出顺序就是显示序，所以每次输出取最小未配 pts 正好是这一帧的显示时间戳；没有待配 pts 时回退到帧序号推算。`flush`/`restart` 清空。

**客机侧**（`guest/codec2/OpenWsaVideoDecoder.cpp`）：只改宿主不够。组件原来在 `deliverFrame()` 里取 `mPending.front()`，也就是**按提交顺序**把刚收到的帧塞给最早的工作项；宿主改成显示序交付后，这样会配错帧、时间戳也还是解码序。改成**按 `pts_us` 精确匹配 `mPending` 里的工作项**，并用 `finish(frameIndex, …)` 允许乱序完成（`SimpleC2Component` 支持）；匹配不到（宿主没给可靠时间戳、或前面掉过帧）时退回 FIFO，行为与旧实现一致。

这三处配合起来，客户端看到的输出顺序 = 显示序、每帧时间戳 = 该帧自己的 pts，`monotonic=true`；画面与时间戳也一一对应（AVC-with-B 帧同样受益）。

## 三、顺带补全的宿主能力

- **HEVC 访问单元切分**：`split_access_units()` 原来只认 AVC 的 NAL 头（1 字节、VCL 1..=5、`first_mb_in_slice`）。新增 `split_access_units_for(codec, data)` 支持 HEVC（2 字节 NAL 头、类型 `(b0>>1)&0x3f`、VCL 0..=31、`first_slice_segment_in_pic_flag`、AUD 35、前缀 SEI 39）。`probe` 改用它。
- **HEVC SPS 尺寸解析**：`parse_hevc_sps_dimensions()`（跳过 `profile_tier_level`，读 `pic_width_in_luma_samples`/`pic_height_in_luma_samples` + conformance window）。之前 `openwsa video probe --codec hevc` 因为没有客机给尺寸提示直接报"无法得到 HEVC 帧尺寸"；现在能独立探测文件（`frames=30`，1280×720，约 0.4 s）。`resolve_frame_size` 里仍是客机提示优先、SPS 兜底。
- **排障开关**：`OPENWSA_VIDEO_TRACE=1` 时 `video.log` 逐条记录 submit/poll 的结果，用来判断"停住"是宿主先取不到帧还是客机不再 poll。

## 四、验证

### 4.1 本机（不占实例）

- `cargo test --offline --bin openwsa -- --test-threads=1`：**120 项通过**；`cargo clippy --offline --all-targets -- -D warnings` 与 `cargo fmt --check` 通过。
- 新增回归：
  - `vm::video_ffmpeg::tests::submit_does_not_block_when_nobody_polls`：1080p 的 12 个访问单元连续提交、期间完全不 poll，旧实现会卡在写 ffmpeg stdin 上，新实现全部立即返回、随后仍能连续出帧。
  - `vm::video_ffmpeg::tests::hevc_b_frame_stream_gets_display_order_pts`：用 `guest/videotest/assets/hd30.hevc.mp4`（解码序 pts 非单调）逐帧提交，断言解出 30 帧、交付 pts **严格递增**且等于输入 pts 的升序集合、SPS 解析出 1280×720。
  - `vm::video::tests::splits_hevc_access_units_on_first_slice_segment`：合成 HEVC 码流按片头标志/AUD 切分。
- `openwsa video probe hd30.hevc --codec hevc`：`{"codec":"hevc",…,"width":1280,"height":720,"frames":30,…}`。

### 4.2 b13 冻结镜像 + 重打包 APEX（WHP）

APEX 里的四个组件 .so 用**本机 NDK r28c 独立重建**（见下一节），替换进上一轮的干净 payload，版本号从 `370400000` 提到 `370400001`，重签 AVB 与容器签名后 `pm install --apex --force-non-staged`。**装完必须重启一次再跑测试**：非 staged 安装换掉的是 `/apex` 的 dm-linear 映射，已经在跑的 `media.swcodec` 不会重载，装完直接跑会 `Failed to create client from default component store`（本轮实测）。

重启后（`apexd: Found "/apex/com.android.media.swcodec@370400001"`，`/apex/…/libcodec2_soft_openwsa_hevcdec.so` = `7c282671…`）用串口 `am force-stop` 后单实例启动 `videotest`：

| 编码 | 组件 | 帧数 | 首帧 CRC | fallback | monotonic |
|---|---|---|---|---|---|
| AVC | `c2.openwsa.avc.decoder` | 60 | `19cf45c8` | false | true |
| HEVC | `c2.openwsa.hevc.decoder` | **30** | **`07531065`** | **false** | **true** |
| VP9 | `c2.openwsa.vp9.decoder` | 30 | `cd8beebb` | false | true |
| AV1 | `c2.openwsa.av1.decoder` | 30 | `d384a351` | false | true |

两次独立启动结果相同（`.artifacts/accept-diag2`、`.artifacts/accept-diag3`、`.artifacts/accept-diag4`；`logcat.log` 的 `OpenWsaVideoTest: codec=` 行）。HEVC 首帧 CRC 与系统软解基线一致、`fallback=false`，说明确实走了 `c2.openwsa.hevc.decoder`，且解码结果没变。

**注意**：同一 userdata 上如果重复 `openwsa launch`，客机桌面会累积多个 `VideoTestActivity` 实例（一轮里见过 2～4 个并行解码头），重负载下 HEVC 会重新出现"停在 N 帧"。验收要用 `am force-stop` 后只启动一份；这不是解码桥的问题。

## 五、组件 .so 的独立重建（不再依赖 AOSP 构建机）

上一轮认为组件改动只能等下次出镜像/重打 APEX。这次验证了**用本机 NDK 也能重建**，脚本 `.work/codec2-check/build-codec2-so.ps1`（不入库）：

- 头文件用 `.work/codec2-check/` 里已镜像的 AOSP 17 头（codec2 base/vndk、foundation、core17、native17）；
- **libc++ ABI 是关键坑**：原 .so 用 AOSP 平台 libc++ 的 `std::__1`，NDK 默认 `std::__ndk1`，直接链接会在 `C2InterfaceHelper::query(std::__ndk1::vector…)` 等处报大量 undefined。解法是用 shadow `__config_site` 把 ABI 命名空间改成 `__1`，`-nostdlib++` 并直接链设备端 `libc++.so`（取自 `.work/stock-system/system/lib64/`）——单 libc++ runtime，NEEDED 集合与原版逐项一致；
- `-fno-rtti -fno-exceptions`（AOSP 平台默认，原 .so 也没有 `__cxa_throw`）；target `x86_64-linux-android29`（AOSP 侧 `min_sdk_version=29`）；
- 四个 `.so` `-Wl,--no-undefined` 零未解析、SONAME/NEEDED 与原版一致、导出符号只剩 `CreateCodec2Factory`/`DestroyCodec2Factory`。缺 `__cfi_check` 不影响加载：AOSP 17 linker 把没有 `__cfi_check` 的 DSO 整段标为 unchecked，`__cfi_slowpath` 直接放行（只是失去 CFI 加固），实测四个组件都能 dlopen、正常解码。

| 组件 | 字节数 | sha256 |
|---|---|---|
| `libcodec2_soft_openwsa_avcdec.so` | 124416 | `481c7c73…6286` |
| `libcodec2_soft_openwsa_hevcdec.so` | 124352 | `7c282671…20995` |
| `libcodec2_soft_openwsa_vp9dec.so` | 124304 | `9bc31f41…7754` |
| `libcodec2_soft_openwsa_av1dec.so` | 124352 | `634cfefe…6e74` |

重打 APEX 的脚本在 `.work/verify-hevc/`（`10-extract-tree.sh` 导数、`20-build-payload.sh` 换 .so + bump manifest + mke2fs + AVB 重签、`30-build-apex.sh` 打 zip 并签名、`40-make-disk.sh` 做探针盘）。与上一轮相比补了两个坑：`verify_image` 要用 PEM 公钥（`*.avbpubkey` 是 AVB 二进制格式，avbtool 用 openssl 解析会失败）；manifest 的 version varint 在 offset 28，从 `370400000` 到 `370400001` 只改首字节 `0x80→0x81`。

## 六、遗留

1. **镜像里的组件仍是旧的 4 槽位版本**：宿主对 HEVC 的默认回退策略保留（`VIDEO_CONFIGURE` 直接回 `false`），要 `OPENWSA_VIDEO_HEVC=1` + 装新 APEX 才启用宿主 HEVC。下一轮出镜像时应把 `guest/codec2/` 的当前源码编进去（`input.delay=8` + 按 pts 匹配），之后可以去掉默认关闭。
2. 重建的 .so 没有 cross-DSO CFI（安全加固弱化，功能无影响）；如果要发版，最好还是用 AOSP 构建机出镜像，别用 NDK 重建的 .so 长期交付。
3. 本轮的端到端验收脚本依赖 `.work/whp-b13`（b13 冻结镜像）与 b13 的 userdata（已装 `370400001`）；换镜像/清 userdata 后要按 §4.2 重装一次 APEX 并重启。
