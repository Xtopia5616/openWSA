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
- 本地重打包能拼出 APEX，但装不上，见§七：APEX 的签名证书是构建期按模块名生成的（`CN=com.android.media.swcodec`），不是平台 testkey，私钥随构建机一起没了。
- 结论：改动就位，等下一次能出镜像时验证；运行期验证用§七的 bind-mount 方式做过了，机制本身是通的。

## 五、宿主临时策略（同日落地）

`crates/launcher/src/vm/video.rs` 的 `VIDEO_CONFIGURE` 默认对 `hevc` 回：

```json
{"ok":false,"error":"hevc declined: this image allocates 4 input slots, the host decoder needs 5 access units for the first frame; …"}
```

组件在 `onInit` 拿到失败就返回 `C2_NOT_FOUND`，应用直接落到 `c2.android.hevc.decoder`。之前只有像 `videotest` 那样自己换候选解码器的应用才会回退，普通播放器会一直等第一帧（黑屏）。装了修好的组件之后用 `OPENWSA_VIDEO_HEVC=1` 打开。`openwsa video probe --codec hevc` 不受影响。

## 六、遗留：pts 与显示顺序（宿主桥的独立缺陷）

宿主把输出帧按**提交顺序**配给工作项（`pending_pts` 队列），而 ffmpeg 按**显示顺序**输出。实测：喂 6 个访问单元，出来的第 2 帧是整片的显示序第 1 帧（B 帧），不是解码序第 2 帧。所以带 B 帧的码流交付的 `pts_us` 是解码序的，非单调——播放器上表现为抖动/音画不同步，验收的 `monotonic` 判据也会挂。这条与槽位修复无关，对 AVC-with-B 帧同样成立。

修法方向（都在宿主侧，不需要镜像）：解析 HEVC 的 POC（SPS 的 `log2_max_pic_order_cnt_lsb` + slice header）按显示序排 `pts_us`；或者用第二路 `-f framecrc` 拿到每个输出帧的源包序号再映射；或者把码流塞进带 pts 的容器喂 ffmpeg。第一种最稳，但要一个小的位流解析器加测试。

## 七、运行期验证与 APEX 交付的结论（2026-12-05 晚）

构建机没了之后，用**二进制补丁 + 运行期 bind mount** 在真实镜像上验了一遍：

- 环境：b13 `userdebug` 的 dist zip 重新 `assemble_cvd` + `prepare-whp.py` 导出，WHP、`--gpu 2d`、2 vCPU / 3 GB。
- 做法：构建期没有 AOSP 树，所以没有重编 `.so`；把 b12 那份 `libcodec2_soft_openwsa_hevcdec.so` 在 `0xf6ec` 的 5 字节 `call noInputLatency` 就地改成 5 字节 NOP（这是整个修复唯一要改的调用点）。补丁过的 `.so` 放进一块 8 MB 的 ext4 探针盘，用 `--block` 挂进客机，`mount --bind` 覆盖 `/apex/com.android.media.swcodec/lib64/libcodec2_soft_openwsa_hevcdec.so`（`sha256sum` 前后都是补丁文件的 `54497d7e…`），`kill -9` 掉旧 `media.swcodec` 后跑 `videotest`。
- 结果（`.artifacts/accept-hevc-fix4/`，`logcat.log` 的 `OpenWsaVideoTest: codec=` 行）：

| 编码 | 组件 | 帧数 | 首帧 CRC | fallback | monotonic |
|---|---|---|---|---|---|
| AVC | `c2.openwsa.avc.decoder` | 60 | `19cf45c8` | false | true |
| HEVC | `c2.openwsa.hevc.decoder` | **8** | **`07531065`** | **false** | **false** |
| VP9 | `c2.openwsa.vp9.decoder` | 30 | `cd8beebb` | false | true |
| AV1 | `c2.openwsa.av1.decoder` | 30 | `d384a351` | false | true |

HEVC 第一次真正走宿主组件解出帧，首帧 CRC 与系统软解基线（`07531065`）一致，说明解码本身是对的；槽位从 4 提到 12 解决了"4 个访问单元就双方互等"的死锁。

**还剩两个宿主侧缺陷**（都不是镜像/槽位的事）：

1. **只出 8 帧**：12 个槽位正好被填满，宿主侧 12 帧队列 + 4 帧读线程通道填满后，`VIDEO_SUBMIT` 阻塞在写 ffmpeg 的 stdin 上；客机在 submit 返回前无法 poll，于是"输入不流动 → 不解码 → 不出帧 → 不还输入缓冲"再次互等（8 = 12 - 5 + 1，正好是槽位数减解码器首帧延迟）。修法：宿主把 submit 改成非阻塞（自己排队，写管道间隙继续 poll 并回帧），或让组件在 submit 期间也能 poll。
2. **`monotonic=false`**：§六的显示序/提交序错位，HEVC 带 B 帧必然踩到。

**APEX 重打包可行，钥匙就在 AOSP 源码树里**：`frameworks/av/apex/` 下有 `com.android.media.swcodec.pk8` + `com.android.media.swcodec.x509.pem`（容器签名，证书 SHA-256 `f7314f40…` 与镜像里那把完全一致）和 `com.android.media.swcodec.pem`（RSA 私钥，其 AVB 公钥 `7d3d3fc4…` 与 payload vbmeta 一致）。先前"私钥随构建机一起丢了"的判断是错的：这些是按模块名生成、但**提交在源码树里**的测试密钥。

重打包步骤（脚本在 `.work/apex-repack/`）：

1. 从 b12 的 sparse `super.img` 解出 system 的 EROFS，取 `com.android.media.swcodec.apex`；
2. 在 payload 的 ext4 里用 debugfs 换掉 `lib64/libcodec2_soft_openwsa_hevcdec.so`（保留 uid/gid 1000、0644 与 `security.selinux`）；
3. 版本号要在**两处**一起改：zip 里的 `apex_manifest.pb` 和 payload 里的 `/apex_manifest.pb`（apexd 会比对，二者不一致就报 `Manifest inside filesystem does not match manifest outside it`）；
4. `avbtool add_hashtree_footer` 用 `com.android.media.swcodec.pem`、沿用原 salt 与 `apex.key`、`--fec_num_roots 0 --do_not_generate_fec` 重签 payload；
5. 重新打 zip：`resources.arsc` 必须 stored（targetSdk≥30 的硬要求）、payload 放在 4096 对齐的偏移（apexd 用 dm-linear 映射它）、整个文件大小用 zip 注释补到 4096 整数倍（注释在 v3 摘要覆盖范围内，必须在签名前加）；
6. `apksigner` 用第 1 步的 `.pk8/.x509.pem` 签，签名证书与已装 APEX 相同，`apexd` 的 `GetPublicKey` 比对通过。

实测 `su 0 pm install --apex /data/local/tmp/swcodec.apex` 返回 **`Success. Reboot device to apply staged session`**：verity、manifest、签名全部通过，会话成功暂存。

`--force-non-staged` 那条路最初卡在 `Failed to create dm-linear: Extent is not sector-aligned: offset=251809788`。根因不在包，也不在镜像：`/metadata/apex/images/apex.img.metadata` 里记着 APEX storage 的分配游标，第一次装进去的是一个**没做 4096 对齐**的 APEX（40,440,466 B），游标就停在非扇区对界的偏移上，之后每次分配都从这里起算。删掉这个 metadata 文件、换用对齐到 4096 的 APEX 之后，分配从对齐的起点开始——所以这条"布局问题"不需要改镜像，规则是**只装 4096 对齐的 APEX**（重打包脚本已经这样做了）。

**没走完的一步**是让 staged 会话真正激活。三个尝试都被这套 WHP 环境挡住：

- 客机自己 `reboot`（apexd 的激活重启）会让启动器退出、crosvm 被带走，会话在 `/metadata` 里没等到激活完成；硬断电同理。
- 串口在这套镜像上开机 40–60 秒后**双向静默**（`console-input.log` 不再增长，输入也不再执行），没法再下发 `pm install`/`reboot`；`--console-script` 的写入在静默后只落第一行。
- 绕开串口写了 `guest/apexinstall`（把 APEX 放进 assets，Activity 里以 system uid 执行 `pm install --apex --force-non-staged`），`pm` 能起来，但 system_server 读不到 APEX 文件：app 私有目录、`/storage/emulated/0/Download`、`/data/media/0/Download` 都被拒（`Error: Can't open file`），因为 `pm` 的 shell 命令跑在 system_server 里，而 APEX 路径必须对它有读权限。

结论：**组件修复验证通过；APEX 重打包验证到"可安装、签名与 verity 全过"，只差"激活"这一步**，而激活卡在串口静默/无法以 shell 身份下发命令，不是包或镜像的问题。要不依赖 APEX 仍以重出镜像最稳（源码改动已在仓库）。

## 八、激活的三条路都止于 17 版 apexd 的存储/激活行为（2026-12-05 晚补记）

串口问题定位（见下节）之后，用 `--no-boot-probe` + 单个 `tools/m0/console.py` 客户端把命令送进了客机，三条激活路径都试过：

1. **staged 会话 + 重启**：`pm install --apex` 返回 `Success. Reboot device to apply staged session`（签名、verity、manifest 都过），但激活要求客机重启；客机一重启启动器就退出、crosvm 被带走，硬杀又会丢掉还没 fsync 的 session 状态。
2. **`--force-non-staged`**：在干净 userdata（连 `/data/apex/images` 都清空重建）上仍失败在 APEX image manager：`Failed to activate new apex: Failed to create dm-linear: Extent is not sector-aligned: offset=295847388, length=27114020`。`apexd_image_manager.cpp` 用 fiemap 把 `apex.img` 的 extent 按逻辑区间切分，切出来的 offset/length 不是 512 的倍数；删 `apex.img.metadata` 只重置游标，改不了切分结果，这套 WHP 的 /data 上必现。
3. **手工放 `/data/apex/active/<pkg>@<ver>.apex` + 重启**：文件被删，logcat 是 `apexd: Removing inactive data APEX /data/apex/active/com.android.media.swcodec@370400000.apex`——17 的 apexd 只保留自己数据库里登记的 active data apex，手工放的不认领。

所以卡点是 17 版 apexd 的存储/激活机制与这套 WHP 的 /data 布局，不是包或镜像本身。真机或标准 Cuttlefish 上 staged + 重启即可；在这套实例上要激活只能改镜像（把 APEX 换进 system 并重签 verity）或换一个能切出对齐 extent 的 /data 布局。apexd 源码考证（`apexd_main.cpp` 没有 activate 子命令、`IApexService` 无 activate、`apexd --dump` 可查 mounts/config、staged 写入不带 fsync 等）见 `.work/apex-research/REPORT.md`。**注：本条结论已被 §十 推翻——干净重建的 payload 打出的 APEX 可以正常安装并激活，不需要改镜像。**

## 九、串口静默的根因（同日定位）

- **不是** shell 退出，也**不是**内核写 ttyS0 阻塞：`console` 服务没有退出日志，logcat 与代理全程活着；丢的是 host→guest 的**输入方向**——命令连内核回显都没有，说明字节没进 tty。
- 与 `--quiet-serial` 强相关：quiet 把 GceEventReporter 每 10 秒的 TX 输出压掉后，8250 在串口空闲时丢掉 RX 边沿中断，第一笔"晚到"的输入就永久丢失；verbose 运行（b13、apex10、apex11）能连续执行到 t≈110–137。
- 另一个独立现象：没有客户端连着串口管道时，crosvm 的 serial 写会失败（`serial failed write: 等候打开管道另一端的进程 (os error 536)`），guest 输出被丢。
- 可用做法：不要用 `--quiet-serial`；启动后几秒内接上 `tools/m0/console.py`（配 `--no-boot-probe` 把 ttyS0 让出来），并让**同一个 client 全程保持连接**——断开后再连会丢输入；更稳的是 `--debug-shell` 走 `/dev/hvc5`（AGENTS.md 已记）。

## 十、干净重打包 APEX 激活成功：HEVC 经 `c2.openwsa.hevc.decoder` 出帧（2026-12-05 晚，最终验证）

§八"只能改镜像才能激活"的结论不再成立。不碰文件系统布局，用**干净重建**的 payload 打出的 APEX 在 b13 userdebug 上以 `--force-non-staged` 一次激活成功，同一 userdata 重启后仍生效；§七 的 bind-mount 验证升级为"源码修复的组件经 APEX 交付并解出 HEVC"。

**payload 不再就地改**（§七 的 `debugfs rm + write` 把 av1/avc/vp9 三个库写坏了）：

1. 从 `apex_payload.img` 截出 data part（39,948,288 B），loop 挂载只读后 `cp -a` 整树导出；uid/gid、mode、`security.selinux` 都要保留，selinux 值必须带结尾 NUL（缺了会变成 29/25 字节的短值）。
2. 只替换两个文件：`lib64/libcodec2_soft_openwsa_hevcdec.so`（`54497d7e…`）与 `/apex_manifest.pb`（370399999→370400000；zip 里与 payload 里两处必须一致）。
3. `mke2fs -t ext4 -b 4096 -I 256 -N 144 -m 0 -O ^has_journal,^resize_inode,^flex_bg,^metadata_csum,^64bit,^orphan_file,uninit_bg -U <原 UUID> -E root_owner=1000:1000 -d <树> <img> 40M`。原 payload 只有 9753 块，是因为它用了 `shared_blocks` 做块级去重（116 个文件的 4K 块 union 只有 9714 块）；普通重建没有去重，要 9809 块，所以 data part 用 10240 块（40 MiB）。mke2fs 1.47 不接受 `-O shared_blocks`，也不需要。
4. 完整性核对：原镜像与新镜像同时 loop 挂载后逐项比对，121 个条目（lib64 的 101 个文件 + 其余 16 个文件 + 4 个目录）只允许上面两个文件不同，其余内容/mode/uid/gid/xattr 全等 → `differing=2 unexpected=0`。
5. AVB 重签参数与 §七 相同（sha256、4096、salt `3dc2f81d…`、`SHA256_RSA4096`、`apex.key`、无 FEC）。payload 41,943,040 B + tree/vbmeta → **42,283,008 B**，`Public key (sha1): 7d3d3fc4…`，`avbtool verify_image` 通过。
6. APEX zip：payload 放在 4096 对齐偏移、整包用 zip 注释补到 4096 整数倍（签名前加）；**`resources.arsc` 必须 stored 且 4 字节对齐**——这条 §七 只写了 payload 对齐，漏了它，否则 pm 会在激活完成后仍报 `Failure [-124: … Targeting R+ … resources.arsc of installed APKs to be stored uncompressed …]`。容器签名证书 SHA-256 `f7314f40…` 不变；最终 APEX **42,311,680 B**，sha256 `177622a7…`。

实测（`.artifacts/accept-hevc-clean1`、`accept-hevc-clean2`）：

- 整块复位 userdata 后启动，探针盘挂 `/dev/block/vdb`，`pm install --apex --force-non-staged` 返回 **`Success`**；apexd 日志依次 `Mapped the image com.android.media.swcodec_1.apex as /dev/block/dm-18` → `Activating the new APEX com.android.media.swcodec from /dev/block/dm-18` → `Installation succeeded from /data/app-staging/session_…/base.apex to /dev/block/dm-18`，`/apex/.../libcodec2_soft_openwsa_hevcdec.so` = `54497d7e…`。§八 的 `Extent is not sector-aligned` 没有再出现；这次装的是 4096 对齐的包（更早的几个候选包如 40,425,457 / 40,440,466 B 都不是 4096 整数倍）。
- 用同一 userdata 重启：sha256 仍是 `54497d7e…`，`media.swcodec`（pid 707）常驻，logcat 里 `could not dlopen` / `Abort message` / `Fatal signal` 均为 **0**。
- `videotest` 四条（`logcat.log` 的 `OpenWsaVideoTest: codec=` 行）：

| 编码 | 组件 | 帧数 | 首帧 CRC | fallback | monotonic |
|---|---|---|---|---|---|
| AVC | `c2.openwsa.avc.decoder` | 60 | `19cf45c8` | false | true |
| HEVC | `c2.openwsa.hevc.decoder` | 8 | `07531065` | false | false |
| VP9 | `c2.openwsa.vp9.decoder` | 30 | `cd8beebb` | false | true |
| AV1 | `c2.openwsa.av1.decoder` | 30 | `d384a351` | false | true |

与 §七 的 bind-mount 结果逐项相同：HEVC 真的走了宿主组件，首帧 CRC 与系统软解基线一致。8 帧与 `monotonic=false` 仍是 §七 的两个宿主侧缺陷（submit 阻塞在 ffmpeg stdin、pts 按提交序），与这次交付无关。

重打包脚本留在 `.work/apex-rebuild/`（不入库）。



## 十一、待修：两个宿主侧缺陷的记录（2026-12-05，暂不动代码）

交付链路已完成（组件修复 + APEX 可安装/可激活/重启保持），但 HEVC 真正可用还差两处，都在宿主侧、都不需要动镜像：

### 1. HEVC 只解出 8 帧就停

- 现象：`frames=8`，首帧 `first_frame_ms≈2516`、CRC `07531065` 正确，之后不再出帧直到应用超时（AVC/VP9/AV1 分别 60/30/30 帧正常）。
- 机理：组件报 `input.delay=8` 后框架给 12 个输入槽；12 个访问单元喂满后，宿主侧 12 帧输出队列 + 4 帧读线程通道（`video_ffmpeg.rs` 的 `sync_channel(4)`）被填满，`VIDEO_SUBMIT` 阻塞在写 ffmpeg 的 stdin 上；客机在 submit 返回之前不会 poll（`process()` 里 poll 在 submit 之后），于是"输入不流动 → 不解码 → 不出帧 → 不还输入缓冲"再次互等。8 = 12 槽 − 5（解码器首帧延迟）+ 1。
- 修法（宿主侧，二选一）：
  1. `VIDEO_SUBMIT` 改成非阻塞：访问单元先进宿主自己的队列，由写线程分块写 stdin，写的同时继续 poll 并把帧回给客机；队列有界、满了才回 `{"ok":false,"error":"busy"}`（组件已有重试逻辑）。
  2. 或者把"读线程通道 + 帧队列"与输入写解耦（单独线程写 stdin，reader 一直排空），并让 `VIDEO_POLL` 有帧就立即返回；组件侧不动。
- 判据：同一 `videotest` 下 HEVC `frames` 达到 30、`fallback=false`、首帧 CRC 不变。

### 2. `monotonic=false`（pts 与显示顺序错位）

- 现象：HEVC 交付的 `pts_us` 非单调；AVC/VP9/AV1 单调（这些片源无 B 帧或宿主的输出顺序恰好与提交序一致）。
- 机理：宿主按提交顺序把输出帧配给工作项（`video.rs` 的 `pending_pts` FIFO），而 ffmpeg 按**显示顺序**输出；HEVC 有 B 帧（实测喂 6 个访问单元，第 2 个输出是整片的显示序第 1 帧），于是显示序的画面被贴上解码序的时间戳。对 AVC-with-B 帧同样成立，是宿主桥的独立缺陷。
- 修法（宿主侧）：
  1. 解析 HEVC 的 POC（SPS 的 `log2_max_pic_order_cnt_lsb` + slice header 的 `pic_order_cnt_lsb`，按 GOP 排序）把 `pending_pts` 按显示序重排——最稳，但要一个小的位流解析器加测试；
  2. 或用第二路 `-f framecrc` 拿到每个输出帧的源包序号再映射（Windows 下多一路管道较麻烦）；
  3. 或把码流封进带 pts 的容器喂 ffmpeg（NUT/TS 解析成本高）。
- 判据：HEVC `monotonic=true`，且首帧 CRC 仍为 `07531065`。

两处都改完后，HEVC 才算"连续可播"。当前状态与证据：`.artifacts/accept-hevc-clean1`（安装/激活）、`.artifacts/accept-hevc-clean2`（重启后 videotest）、`.artifacts/accept-hevc-apex26`（同一缺陷在更早的候选包上复现）。

> **2026-12-06 补记：两处都已修复并端到端验收通过**（HEVC 30 帧、首帧 CRC `07531065`、`monotonic=true`、`fallback=false`）。修法不止宿主侧：第二处还牵到客机组件按提交顺序 FIFO 派发输出帧的错误，已在 `guest/codec2/` 一起修掉，并用本机 NDK 重建 .so + 重打 APEX 交付。详见 [HEVC 两个宿主侧缺陷的修复与端到端验收](2026-12-06-hevc-host-fixes.md)。
