# 镜像接口契约（冻结版 1.1.0）

**冻结版 1.1.0（b12 契约的超集），接口只保证向后兼容：允许新增字段/命令，不删除或改变既有语义。**

镜像封版后长期不改，宿主（启动器、crosvm、宿主解码桥）继续演进但不得破坏本文件（[ADR-0025](../adr/0025-image-freeze-scope.md)：冻结后宿主改动不得破坏客机接口）。以下每条都从仓库实现核对；行号会随宿主代码移动，**标识符与字段名才是契约**。协议细节以 [客机代理协议](guest-agent.md) 为准，视频与文件共享的背景见 [ADR-0023](../adr/0023-guest-codec2-vsock-host-decode.md)、[ADR-0024](../adr/0024-ffmpeg-video-backend.md)、[ADR-0013](../adr/0013-file-sharing-vsock.md)、[ADR-0014](../adr/0014-ime-guest-side.md)、[ADR-0022](../adr/0022-per-app-window-frame-transport.md)。

路径缩写：`bridge.rs`/`video.rs`/`video_ffmpeg.rs`/`mod.rs`/`console.rs`/`display.rs` = `crates/launcher/src/vm/` 下同名文件；`agent/` = `guest/agent/src/org/openwsa/agent/`；`codec2/` = `guest/codec2/`；`guest-agent.md` = `docs/design/guest-agent.md`；`whp.py` = `image/prepare-whp.py`；`aosp17.sh` = `image/aosp17.sh`；`BoardConfig.mk`、`openwsa_x86_64.mk` = `image/device/openwsa_x86_64/` 下同名文件。

## 1. vsock 通道

通用：客机 CID 固定 **3**（`mod.rs:563-566` `--vsock cid=3`），连接宿主 CID **2**（`agent/Vsock.java:11-13`）；连接一律客机发起，宿主在 `openwsa run` 内建 `\\.\pipe\<host-guid>\vsock-{5000,5001,5002}` 服务端（`bridge.rs:34-35,1963-1967`；`video.rs:23-24`）。协议为 UTF-8 NDJSON 一行一条、`\n` 结尾（`docs/design/guest-agent.md:16-24`）；未知 op 回 `unknown_op:<op>`/`unknown_data_op:<op>`（`bridge.rs:1546-1550,1768-1773`；`video.rs:1239-1245`）；断线退避重连 500 ms→5 s（`agent/ControlClient.java:16,53-71`）。线协议版本只在 `PING.protocol`（当前 **`openwsa-vsock-v1`**，`bridge.rs:1223-1225`）；加通道/加字段不升版本，删字段或改语义必须升。以上全部**冻结**。

### 5000 控制（NDJSON 请求/应答）

| `op`（客机→宿主） | 关键字段 | 应答 |
|---|---|---|
| `PING` | — | `protocol`,`channels:["control","data"]` |
| `FOCUS_GET` / `IME_POLL` | — | `focused_scanout` / `events:[{seq,scanout_id,text}]`（宿主 IME 上屏，ADR-0014） |
| `CLIPBOARD_GET` / `CLIPBOARD_SET` | `text`（set） | `text` / `ok`；关闭时 `error:"clipboard_disabled"` |
| `PROXY_INFO` | — | `enabled`,`server`,`transport:"ethernet"`；默认 `enabled:false`，仅 `--host-proxy` 可为真 |
| `LOCALE_INFO` | — | `locale`(BCP-47),`timezone`(IANA)；宿主缺此 op 客机保留镜像默认（`agent/Provisioner.java:144-165`） |
| `DISPLAY0_ALERT` / `DISPLAY0_PENDING` / `DISPLAY0_DISMISS` | `package`,`title` / — / `id` | `id,focused_scanout,needs_fallback` / `alerts[]` / `removed` |
| `CMD_POLL` / `CMD_RESULT` | `max` / `id,ok,error?,window_id?,display_id?,input_ok?` | `commands:[{id,op,…}]` / `{"ok":true}` |
| `EVENT_POLL` | `wait_ms`≤50 | 多窗口输入事件长轮询；**在控制通道**，不在 5001 |
| `APP_REPORT` / `APPS_CLEAR` | `package,label,activity,icon_png_b64` / — | 应用清单（即“REPORT_APPS”），先清后报 |
| `NOTIFY_POST` / `NOTIFY_REMOVE` | `id,package,title,text` / `id` | 客机通知转宿主通知 |
| `STATUS_REPORT` | 见下 | `{"ok":true}` |
| `EVENT_LOG` | `level,message` | 落宿主 `agent.log` |

轮询节奏是行为契约：`CMD_POLL` 250 ms、`IME_POLL` 100 ms、剪贴板 500 ms、`PROXY_INFO` 5 s、`STATUS_REPORT` 30 s（启动完成沿立即上报）、应用清单启动后一次并在包变更 1 s 后重报（`agent/AgentService.java:90-100,170-234`；`guest-agent.md:64-71`）。冻结。

宿主命令（`CMD_POLL` 下发）：`APP_LAUNCH`(`package,activity?,display_id?`)、`APP_STOP`、`APK_INSTALL`(`name,size`)、`FILE_RECEIVE`(`drop_id,name,size`)、`CAMERA_FRAME`(`drop_id,name,size,width,height`)、`CAMERA_STREAM_START/STOP`(`width,height,format,fps,source`)、`LOCATION_SET/CLEAR`、`DISPLAY0_FOCUS`、`WINDOW_CREATE/RESIZE/CLOSE`(`window_id,package,activity,width,height,dpi`)，以及 **b12 新增** `DISPLAY_DENSITY`(`density`，写 `Settings.Secure.DISPLAY_DENSITY_FORCED`，替代 `su 0 wm density`；`bridge.rs:378-380,429-431`，`agent/CommandRouter.java:136,225-243`）。op 名与字段冻结。

`STATUS_REPORT` 字段：`boot_completed`（**宿主以它判定开机**，不再依赖 ttyS0）、`ime_ready`、`accessibility`、`notification`、`display_count`、`native_bridge`（当前生效值，可为 `libberberis_arm64.so`、`libndk_translation.so` 或 `0`，由 bootconfig 决定）为**冻结**；`image_version`、`build_type`、`decoders`（`c2.openwsa.*` 清单）为 **b12 新增**，`agent_version`（代理 `versionCode`，宿主据此提示热更新）为 **1.1.0 新增**（`agent/AgentService.java:270-300`；宿主 `bridge.rs:1502-1538` 解析并写 `guest-status.json`，`openwsa status` 展示）。

### 5001 数据（NDJSON 头 + 可选裸载荷）

| `op` | 关键字段 | 应答与载荷 |
|---|---|---|
| `FS_ROOTS` / `FS_LIST` / `FS_STAT` | — / `path` / `path` | `roots:[alias…]` / `entries:[{name,is_dir,size}]` / `is_dir,size`；`<alias>/<相对路径>`，越权宿主拒绝 |
| `FS_READ` / `FS_WRITE` | `path,offset,len` / `path,offset,bytes` | `bytes:N`+N 字节 / `written`（`offset=0` 先截断） |
| `APK_INFO` / `APK_READ` | — / `offset,len` | `name,size` / `bytes`+载荷 |
| `DROP_READ` | `drop_id,offset,len` | 拖放文件分块读取（`drop_id` 来自 `FILE_RECEIVE`） |
| `CAMERA_PULL` | `seq,wait_ms` | 有新帧 `{ok,seq,bytes}`+一整帧（`yuyv` 恰好 `width×height×2` 字节；`mjpg` 不超过 4 MiB，按 SOI/EOI 切帧）；无新帧 `{ok,true,bytes:0}`；流未启动回 `{ok:false,error:"camera_not_started"}`、采集结束回 `摄像头采集中断: …`，客机计数 50 次后停流（`agent/CameraStream.java:128-190`；宿主 `bridge.rs` 的 `CAMERA_PULL` 分支，2026-12-06 实现） |
| `FRAME_POLL` | `window_id,seq,width,height,stride,rect:[x,y,w,h],bytes` | 请求带 RGBA 载荷，应答 `accepted:bool`；非法/无窗口为 false，客机丢帧不重发 |

分块与上限：客机 `CHUNK=1 MiB`（`agent/DataClient.java:14`），宿主单块 ≤**4 MiB**（`bridge.rs:40`），单帧 ≤**16 MiB**，超限帧也要把载荷读掉再回 `accepted:false`，否则整条数据通道错位（`bridge.rs:1747-1766`）。`FRAME_POLL` 像素为 `RGBA_8888`，`seq` 单调，首帧/缩放后首帧为整帧、之后只发脏区（ADR-0022）。冻结（多窗口首发默认关闭）。

### 5002 视频（一个 Codec2 实例一条连接）

| `op` | 关键字段 | 应答/载荷 |
|---|---|---|
| `VIDEO_CONFIGURE` | `codec`,`width?`,`height?`（320×240 视为默认忽略）,`backend?`,`hwaccel?` | `ok,codec,hardware,backend`；失败则组件回 `C2_NOT_FOUND` 落系统软解 |
| `VIDEO_SUBMIT` | `size,pts_us,key`+载荷；**b12 新增** `width,height` | `{"ok":true}`；队列满 `error:"busy"`，组件重送同一帧、不跳帧 |
| `VIDEO_POLL` | `wait_ms`≤200 | 有帧 `{bytes,pts_us,width,height,stride,format:"nv12"}`+载荷，`N=stride×ceil(height/2)×2`；无帧 `bytes:0`，不重发旧帧 |
| `VIDEO_FLUSH/DRAIN/CLOSE/STATS` | — | `{"ok":true}`（STATS 另带 `hardware,backend,width,height,dropped`） |

`avc`/`hevc` 为 Annex-B；`vp9`/`av1` 客机仍发原始访问单元、宿主内部按 IVF 封装，AV1 的 `av1C` CSD 剥 4 字节头后附首帧（`video_ffmpeg.rs:137-290`）。背压：客机最多 2 个输入在飞，宿主帧队列 12、超限丢最旧；访问单元 ≤32 MiB、帧 ≤64 MiB（`video.rs:27-30`）。编码集合：b11 及更早镜像只注册 `avc|hevc`；**b12 新增**扩为 `avc|hevc|vp9|av1` 四组件 `c2.openwsa.{avc,hevc,vp9,av1}.decoder`（只声明 8 位 profile、`rank=512`、APEX `com.android.media.swcodec`；ADR-0025，`image/patches/frameworks/av/0001-*.patch`，`aosp17.sh:917-946`）——客机四组件（`codec2/`）、宿主四编码与 `VIDEO_SUBMIT.width/height` 均已在工作区合入，随 b12 镜像生效，验收以 b12 产物为准（`codec2/OpenWsaVideoChannel.cpp:362-364`）。后端可替换（auto→ffmpeg，否则 MF；MF 只支持 avc/hevc），**不得改变本协议**（ADR-0023/0024）。冻结。

## 2. 串口与 hvc 编号

| 通道 | 宿主参数 | 客机节点 | 约束 |
|---|---|---|---|
| 8250 | `--serial hardware=serial,num=1,type=namedpipe,path=<run>\console`；`-p` 追加 `console=ttyS0` | `ttyS0` | bootconfig 固定 `androidboot.console=ttyS0`、`serialconsole=1`（`whp.py:304-312`）。**userdebug** 才有 console shell；**user** 下 `ro.debuggable=0`，无 console、无 `su`，串口 shell 不可用（ADR-0025；`console.rs:1-7,137-147`）。宿主不得把串口当 user 镜像能力。冻结 |
| logcat / 调试 shell | `num=3` / `--debug-shell` 时 `num=6` | `/dev/hvc2` / `/dev/hvc5` | hvc2 为 `0660 system logd`；`--debug-shell` 需客机内 `su 0 sh -c 'exec sh </dev/hvc5 >/dev/hvc5 2>&1'`，仅 userdebug 可用（AGENTS.md） |
| 其余 virtio-console | `num=1..20`，未用者 `type=sink` | `/dev/hvc0..hvc19` | 编号 `num=N ↔ hvc(N-1)`，不可塌缩/重排（Cuttlefish HAL 依赖；`mod.rs:620-647`） |

8250 输入无流控（连续两行会丢后一行），串口命名管道只服务一个客户端（AGENTS.md）。冻结。

## 3. PCI 与设备拓扑

镜像 bootconfig 的 `androidboot.boot_devices` 写死两块盘（`whp.py:302-312`）：`os.cdisk` = **00:01.0**（宿主作为第一个不加地址的 `--block` 传入，`mod.rs:603-604`；不能在前面插块设备），`persistent.cdisk` = **00:14.0**（显式 `pci-address=00:14.0`，`mod.rs:615-618`、`normalize_block_spec` `mod.rs:360-378`；承载 userdata/metadata/frp，缺失无法首次启动）。开发用探针盘 00:15.0 只属开发流程（`image/README.md:159-171`），非冻结要求。其余 `--gpu`、`--vsock`、balloon、input、console、snd **不写死地址，由 crosvm 分配**，宿主不得假设。冻结的只有与 `boot_devices` 对应的两块块设备。

## 4. 内核命令行与 bootconfig

`BoardConfig.mk:44-61` 与 `whp.py:334-349` 双向写入、`aosp17.sh:826-845` 预检：`intel_pstate=disable cpuidle.off=1 cpufreq.default_governor=performance v4l2loopback.exclusive_caps=1 v4l2loopback.video_nr=10`。前三条为 ADR-0011 冻结契约（不调频、空闲只走 HLT）；后两条为摄像头桥冻结契约（固定 `/dev/video10`、有生产者才枚举为采集设备）。**禁止** `v4l2loopback.card_label`（模块 0.12.7 无此参数）与 `dummy-cpufreq.ko`（假频率污染 capacity）。`no_timer_check` 是历史绕法，crosvm 的 WHP 合成定时器/Doorbell 补丁（`0021`/`0022`）落地后已移除（ADR-0020）；**不得加回**，宿主 crosvm 也不得丢这两个补丁。bootconfig 另固定 `boot_devices`、`slot_suffix=_a`、`force_normal_boot=1`、`hypervisor.version=openwsa-crosvm-whp`；宿主构造 `-p` 只剥离/追加 `console=`/`earlycon=`/`loglevel=`，不得丢上一句五项内核参数（`mod.rs:380-404`）。

## 5. 客机图形栈与 gfxstream 兼容边界

- 客机：AOSP `android-17.0.0_r1`，按 `assemble_cvd --gpu_mode=gfxstream_guest_angle` 组装；Vulkan 走 gfxstream `vulkan.ranchu.so`（`ro.hardware.vulkan=ranchu`、`ro.hardware.egl=angle`、`ro.opengles.version=196609`，`docs/status/2026-12-02-m2-cloud-build.md:150`）。`com.google.cf.vulkan` APEX 另带 SwiftShader `vulkan.pastel.so`，仅在宿主 `--gpu 2d` 时由启动器改写 bootconfig `androidboot.hardware.vulkan=pastel` 使用，镜像不动（`docs/status/2026-12-04-2d-swiftshader-vulkan.md:7-41`）。客机 gfxstream 库随镜像冻结（ADR-0025）。
- 宿主：crosvm 固定提交 `573d0db04bf77a7ed439d03b2c5619004bffd1c4` + `vmm/crosvm` 补丁，特性含 `gfxstream,gfxstream_display`（`vmm/crosvm/README.md:6-21`）；gfxstream 后端由 `.artifacts/crosvm-src/gfxstream`（`b8537e6d`）构建，`gfxstream_backend.dll` 必须与 crosvm 导入库匹配并进 `PATH`（`docs/status/2026-12-02-m2-cloud-build.md:104-112`；不匹配会 `0xC0000135`，`docs/status/2026-11-26-m1-vmm.md:18`）。
- 边界：契约是 **virtio-gpu 协议 + gfxstream 渲染命令集**，宿主升级须继续接受本镜像的上下文/资源类型（`gfxstream-vulkan:gfxstream-composer`、`vulkan=true,wsi=vulkan,surfaceless=true`，`display.rs:74-86`）；单窗口（Display 0）直上屏必须保持可用；多窗口不经 gfxstream（ADR-0022）。冻结。

## 6. 代理身份、权限与 SELinux

| 项 | 冻结值 | 依据 |
|---|---|---|
| 包名/安装位置 | `org.openwsa.agent`，无 `sharedUserId`；`/system/priv-app/OpenWSAAgent/OpenWSAAgent.apk` + `/system/etc/permissions/privapp-permissions-openwsa-agent.xml` | `guest/agent/AndroidManifest.xml:2-5`；`guest/agent/integration/Android.bp.in:7-26`；`openwsa_x86_64.mk:175-181` |
| 签名 | **平台签名**（`certificate:"platform"`，镜像 test-keys 重签）；`ro.build.tags=test-keys` | `Android.bp.in:10`；ADR-0025:17 |
| SELinux | 域 `openwsa_agent`（coredomain）；vsock socket、`app_api_service`/`display_service`/`input_service` 查找、`video_device:chr_file rw` | `guest/agent/integration/sepolicy/openwsa_agent.te:23-74` |
| 进程/数据标签 | `user=_app isPrivApp=true seinfo=platform name=org.openwsa.agent domain=openwsa_agent type=app_data_file levelFrom=none`（进程与 `/dev/video10` 同为 `s0`，MLS 写约束成立） | `guest/agent/integration/sepolicy/seapp_contexts:1` |
| 特权白名单 | `WRITE_SECURE_SETTINGS`、`WRITE_SETTINGS`、`INSTALL_PACKAGES`、`INTERACT_ACROSS_USERS`、`MANAGE_DOCUMENTS`、`FORCE_STOP_PACKAGES`、`SET_TIME_ZONE`、`CHANGE_CONFIGURATION`、`ADD_TRUSTED_DISPLAY`、`INJECT_EVENTS`；默认授予 `CAMERA`/定位 | `guest/agent/integration/privapp-permissions-openwsa-agent.xml:4-13`；`guest/agent/integration/default-permissions-openwsa-agent.xml:8-13` |
| 对外组件 | `AgentService`（前台 specialUse）、`AgentReceiver`（BOOT/LOCKED_BOOT/MY_PACKAGE_REPLACED）、IME `ImeService`、通知监听 `NotificationBridge`、无障碍 `PopupWatcher`、SAF authority `org.openwsa.agent.documents`、测试广播 `org.openwsa.agent.CAMERA_STREAM`（`DUMP` 保护） | `AndroidManifest.xml:51-131`；`guest/agent/integration/openwsa-agent-prebuilts.mk:7-8`（`ro.openwsa.agent=1` 允许首启启用） |

摄像头节点固定 `/dev/video10` = `0666 system camera`（`image/patches/device/google/cuttlefish/0001-openwsa-camera-video-device.patch:18-34`；`aosp17.sh:876-884`）。代理是平台签名 priv-app，冻结后可作系统应用更新；宿主不得依赖其 `versionName`，只依赖本文件协议与 `STATUS_REPORT`。冻结。

共享目录守护进程 `openwsa_sharefs` 独立于代理：域 `openwsa_sharefs`（`coredomain`），`system_ext/bin/openwsa_sharefs` + `system_ext/etc/init/openwsa_sharefs.rc`，以 `root:media_rw` 挂 `/mnt/openwsa` 并 bind 到 `/data/media/0/OpenWSA`，复用 5001 的 `FS_*` 协议；只有宿主 `--share` 授权根非空时才暴露（ADR-0013）。

## 7. 版本与身份

| 项 | 值/规则 | 依据 |
|---|---|---|
| 镜像版本 | `ro.openwsa.image.version=1.1.0`（两变体相同） | `openwsa_x86_64.mk:132`；`aosp17.sh:1164,1380` |
| 构建变体 | `ro.build.type=user` 或 `userdebug`，同源码两套镜像，只差变体 | ADR-0025:18 |
| 指纹 | 形状 `OpenWSA/openwsa_x86_64/openwsa_x86_64:17/<id>/<inc>:<user\|userdebug>/test-keys`；宿主**只用于展示/日志**，不得据此判定兼容性 | 产品变量+AOSP 规则；b12 验收 `docs/status/2026-12-05-image-freeze-b12.md:57` |
| ARM 翻译 | `ro.dalvik.vm.native.bridge` 不再静态写入：`openwsa.rc` 在 early-init 按 `ro.boot.openwsa.native_bridge` 写入 `libberberis_arm64.so`（默认）、`libndk_translation.so`（用户自备、经本地重打包注入）或 `0`；`binfmt_misc` 由同一文件在 early-init 无条件挂载，保证直接执行 ARM64 ELF 可用 | ADR-0004；`openwsa.rc`；`prepare-whp.py --native-bridge` |
| 共享目录 | 宿主 `--share` 的授权根经 5001 的 `FS_ROOTS` 暴露；`openwsa_sharefs` 挂 `/mnt/openwsa` 并 bind 到 `/data/media/0/OpenWSA`，SAF 路径保持可用 | ADR-0013；`guest/sharefs/` |

宿主据此做什么：开机以 `STATUS_REPORT.boot_completed` 为准；`openwsa status` 展示 `image_version/build_type/decoders` 并写 `<run_dir>/guest-status.json`；功能开关按**字段/op 是否存在**判断，不按版本号猜；新镜像版本号更高且 `PING.protocol` 不变即应继续兼容。

## 8. 不变式：破坏即不兼容

1. **通道**：vsock 5000/5001/5002、客机 CID 3→宿主 CID 2、`\\.\pipe\<host-guid>\vsock-<port>`、连接一律客机发起、宿主只能应答（不能反向推送帧）。
2. **行协议**：UTF-8 NDJSON、一行一条、`\n`；字段名/字符串值一致；未知字段只能忽略。
3. **二进制**：`bytes`/`size` 后恰好 N 字节裸载荷，无额外头；超限帧必须整段读掉再回错误。
4. **op 语义**：`CMD_POLL`↔`CMD_RESULT` 的 id 对应；`FRAME_POLL`/`CAMERA_PULL` 由客机带载荷请求、宿主只回接收/背压；`VIDEO_POLL` 不重发旧帧；`VIDEO_SUBMIT.key` 保留（宿主未用也不得删）。
5. **摄像头**：`/dev/video10`、`0666 system camera`、`video_nr=10`、`exclusive_caps=1`、无 `card_label`。
6. **拖放落点**：`MediaStore.Downloads`、`RELATIVE_PATH=DIRECTORY_DOWNLOADS`（`/sdcard/Download`）、净化后的原文件名（`agent/CommandRouter.java:247-273`）。
7. **代理身份**：包名、平台签名、`/system/priv-app/OpenWSAAgent`、域 `openwsa_agent`、`seapp_contexts` 的 `levelFrom=none`、特权白名单；改动都要重编镜像并重做摄像头/多窗口验收。
8. **串口/hvc**：`ttyS0` 与 `/dev/hvc0..hvc19` 的映射固定；user 变体没有串口 shell 与 `su`。
9. **PCI/命令行**：`boot_devices` 两块盘地址、第 4 节五项内核参数、`no_timer_check` 不得回加、合成定时器/Doorbell 补丁不得丢。
10. **图形**：virtio-gpu + gfxstream 上下文/资源兼容；单窗口直上屏可用；`--gpu 2d` 只改宿主 bootconfig。
11. **版本策略**：只允许加字段/加 op/加通道；不删字段、不改语义、不改变“客机发起/宿主应答”的进程模型。破坏性变更必须改 `PING.protocol`，镜像能力变化用 `ro.openwsa.image.version` 表达。

## 9. b12/1.1.0 新增项（写作时核对）

| 项 | 状态 | 位置 |
|---|---|---|
| `STATUS_REPORT` 的 `image_version/build_type/decoders/agent_version` | **b12 新增**前三项，**1.1.0 新增** `agent_version`；客机+宿主已在工作区合入 | `agent/AgentService.java:270-300`；`bridge.rs:1502-1538` |
| `DISPLAY_DENSITY` | **b12 新增**，客机+宿主已在工作区合入 | `bridge.rs:378-380,429-431`；`agent/CommandRouter.java:136,225-243` |
| 四编码组件、`VIDEO_CONFIGURE` 扩 `vp9\|av1`、`VIDEO_SUBMIT` 加 `width/height` | **b12 新增**：客机四组件、宿主四编码、协议文档、镜像预检/patch 均已在工作区合入，随 b12 镜像生效 | `codec2/Android.bp`；`codec2/OpenWsaVideoChannel.cpp:362-364`；`video.rs:1112-1120`；`video_ffmpeg.rs:137-290`；`aosp17.sh:917-946` |
| `CAMERA_PULL` 宿主实现与镜像侧闭环 | **2026-12-06 宿主实现，1.1.0 镜像闭环**：`openwsa camera stream` 启动 ffmpeg dshow 采集（缩放到客机要的尺寸），`--format yuyv` 走 rawvideo、`--format mjpg` 走 MJPEG 并按 SOI/EOI 切帧（**Camera2 可见的只有 MJPEG**：镜像里的 V4L2 外接摄像头 HAL 只接受 `V4L2_PIX_FMT_MJPEG`/Z16）；数据通道 `CAMERA_PULL` 按 `seq` 交付最新帧；`openwsa camera stop` 同时停宿主采集与客机流。1.1.0 镜像侧四项已落地：bootconfig 固定 `.v4l2` APEX 变体（`prepare-whp.py`/`BoardConfig.mk`）、代理写完首帧置 `sys.openwsa.camera.stream=1` 并由 `openwsa.rc` 重启 `vendor.camera.provider-ext`、`nativeOpen` 在 `VIDIOC_S_FMT` 后 mmap loopback buffer、产品默认 `mjpg` 并安装 `external_camera_config.xml`。见[客机 Camera2 看见宿主摄像头的两个硬条件](../status/2026-12-06-camera-provider-mjpeg.md) | `camera.rs`、`bridge.rs`、`commands.rs`；`agent/CameraStream.java:128-190`；`agentbridge.c` |
| user 变体无串口、开机/DPI 走代理 | **b12 新增**（ADR-0025 要求，启动器+代理工作区） | ADR-0025:25-32；`console.rs:1-7` |
