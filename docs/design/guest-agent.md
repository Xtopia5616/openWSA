# 客机桌面集成代理（OpenWSA Agent）协议与组件设计

本文规定 M3/M4 客机侧桌面集成代理的传输协议、组件职责、权限模型与构建/部署方式。
宿主侧（`crates/launcher/src/vm/bridge.rs`）与客机侧（`guest/agent/`）必须同时满足本文。

代理是一个系统应用（`org.openwsa.agent`），以 vsock 双通道与宿主通信：

- **控制通道**：客机 vsock CID 2，端口 `5000`，NDJSON 请求/应答，用于窗口与输入、剪贴板、
  通知、命令轮询、应用清单等小消息。
- **数据通道**：客机 vsock CID 2，端口 `5001`，NDJSON 头加可选二进制载荷，用于文件分块读写与
  APK 传输，避免大块传输阻塞控制信令（[ADR-0013](../adr/0013-file-sharing-vsock.md)）。

两条连接都由**客机主动发起**：客机连上 `\\.\pipe\<host-guid>\vsock-5000` / `vsock-5001`
（crosvm 侧把这些命名管道当作连接目标），宿主在 `openwsa run` 内以管道服务端监听。

## 1. 传输层

- vsock 客户端在 NDK 里实现（`guest/agent/jni/agentbridge.c`），只暴露
  `nativeConnect(cid, port) -> fd` 与 `nativeClose(fd)`；Java 侧用 `ParcelFileDescriptor.adoptFd(fd)`
  包装成 `FileInputStream` / `FileOutputStream`。
- 一行一条 UTF-8 JSON，`\n` 结尾。请求行不超过 64 KiB；数据通道单块载荷不超过 4 MiB。
- 连接断开后由客机侧自动重连（退避 500 ms 起，上限 5 s），断开期间请求排队或失败返回。
- 所有字段名与字符串值直接沿用宿主 `bridge.rs` 的写法，字符串转义遵循 JSON。

## 2. 控制通道操作（客机 → 宿主请求，宿主 → 客机应答）

| `op` | 请求字段 | 应答 |
|---|---|---|
| `PING` | — | `{"ok":true,"protocol":"openwsa-vsock-v1","channels":["control","data"]}` |
| `IME_POLL` | — | `{"ok":true,"events":[{"seq":N,"scanout_id":N,"text":"…"}]}` |
| `FOCUS_GET` | — | `{"ok":true,"focused_scanout":N}` |
| `CLIPBOARD_GET` | — | `{"ok":true,"text":"…"}`；宿主禁用剪贴板时 `{"ok":false,"error":"clipboard_disabled"}` |
| `CLIPBOARD_SET` | `text` | `{"ok":bool}` |
| `PROXY_INFO` | — | `{"ok":true,"enabled":bool,"server":"…","transport":"ethernet"}`。宿主默认不同步代理，只有 `openwsa run --host-proxy` 才可能回 `enabled:true`；客机只经 slirp 的 `10.0.2.2` 到达宿主，代理不可达时全局 `http_proxy` 会让联机探测全部失败 |
| `DISPLAY0_ALERT` | `package`,`title` | `{"ok":true,"id":N,"focused_scanout":N,"needs_fallback":bool}` |
| `DISPLAY0_PENDING` | — | `{"ok":true,"alerts":[{"id":N,"package":"…","title":"…","timestamp_ms":N}]}` |
| `DISPLAY0_DISMISS` | `id` | `{"ok":true,"removed":bool}` |
| `CMD_POLL` | `max`（可选） | `{"ok":true,"commands":[{"id":N,"op":"…"}]}` |
| `CMD_RESULT` | `id`,`ok`,`error`（可选）,`window_id`/`display_id`（多窗口结果） | `{"ok":true}` |
| `EVENT_POLL` | `wait_ms`（上限 50） | `{"ok":true,"events":[…]}`；详见 3.1 |
| `APP_REPORT` | `package`,`label`,`activity`,`icon_png_b64` | `{"ok":true}` |
| `APPS_CLEAR` | — | `{"ok":true}` |
| `NOTIFY_POST` | `id`,`package`,`title`,`text` | `{"ok":true}` |
| `NOTIFY_REMOVE` | `id` | `{"ok":true}` |
| `STATUS_REPORT` | `boot_completed`,`ime_ready`,`accessibility`,`notification`,`display_count`,`native_bridge`,`image_version`（`ro.openwsa.image.version`，缺失为空串）,`build_type`（`ro.build.type`）,`decoders`（`c2.openwsa.*` 解码组件名数组） | `{"ok":true}` |
| `EVENT_LOG` | `level`,`message` | `{"ok":true}` |

未知 `op` 返回 `{"ok":false,"error":"unknown_op:<op>"}`。

### 2.1 宿主命令（`CMD_POLL` 下发）

宿主命令带自增 `id`，客机执行后必须用 `CMD_RESULT` 回报，宿主据此判定安装/启动结果。

| 命令 `op` | 字段 | 语义 |
|---|---|---|
| `APP_LAUNCH` | `package`,`activity`（可空）,`display_id`（可空） | 在指定显示上启动应用主 Activity |
| `APP_STOP` | `package` | `force-stop` 该应用 |
| `APK_INSTALL` | `name`,`size` | 通过数据通道读取宿主暂存的 APK 并静默安装 |
| `DISPLAY0_FOCUS` | — | 把 `Display 0` 的窗口前置（弹窗兜底） |
| `DISPLAY_SIZE` | `width`/`height`（200..8192） | 动态改主屏分辨率：反射 `IWindowManager.setForcedDisplaySize(0, width, height)`（等价 `wm size`，只改当前会话、不写持久化设置）。**`--display-follow` 不再调用它**：窗口跟随只走 virtio-gpu 热插拔（crosvm `gpu resize-display`），两套机制叠加会把客机拉回 forced size。命令本身保留，供手工调试 |
| `DISPLAY_DENSITY` | `density`（>0） | 动态设置主屏密度：先把 `Settings.Secure.DISPLAY_DENSITY_FORCED` 写入持久化，再反射 `IWindowManager.setForcedDisplayDensityForUser(0, density)` 立即生效（等价 `wm density`，`user` 变体没有 `su`/串口 shell 时宿主用它）；反射失败时报 `display_density:…:saved_until_reboot` |
| `CAMERA_FRAME` | `drop_id`,`name`,`size`,`width`,`height` | 单帧静态图经数据通道取回，落 `MediaStore` 的 `Pictures/OpenWSA`；不写视频节点 |
| `CAMERA_STREAM_START` | `width`,`height`,`format`（`yuyv`\|`mjpg`，默认 `mjpg`）,`fps`（默认 30，上限 60）,`source`（`host`\|`test`，默认 `host`） | 打开 `/dev/video10` 并 `VIDIOC_S_FMT`，mmap loopback 的共享 buffer（HAL 首次 `DQBUF` 要求 `V4L2_BUF_FLAG_MAPPED`），之后持续写帧；已在运行则按新参数重启。写完首帧置 `sys.openwsa.camera.stream=1`，`openwsa.rc` 据此重启 `vendor.camera.provider-ext` 让它枚举设备；停流置 0。`test` 源只支持 `yuyv`，由客机自己生成滚动色条；`host` 源的帧由宿主数据通道 `CAMERA_PULL` 提供，宿主 `openwsa camera stream` 支持 `yuyv` 与 `mjpg` 两种输出 |
| `CAMERA_STREAM_STOP` | — | 停止视频流并关闭节点；宿主同时停止摄像头采集 |

### 2.2 客机侧轮询节奏

- `CMD_POLL`：250 ms
- `IME_POLL`：100 ms
- 剪贴板双向同步：500 ms
- `PROXY_INFO`：5 s（仅变化时写设置）
- `STATUS_REPORT`：启动完成后一次，之后每 30 s 一次
- 应用清单：启动完成后一次，收到 `PACKAGE_ADDED/REMOVED/CHANGED/REPLACED` 后延迟 1 s 重报

## 3. 数据通道操作

沿用宿主 `bridge.rs` 的 `FS_*` 语义，另加 APK 传输：

| `op` | 请求字段 | 应答 |
|---|---|---|
| `FS_ROOTS` | — | `{"ok":true,"roots":["alias",…]}` |
| `FS_LIST` | `path` | `{"ok":true,"entries":[{"name":"…","is_dir":bool,"size":N}]}` |
| `FS_STAT` | `path` | `{"ok":true,"is_dir":bool,"size":N}` |
| `FS_READ` | `path`,`offset`,`len` | `{"ok":true,"bytes":N}` + 紧随其后的 N 字节载荷 |
| `FS_WRITE` | `path`,`offset`,`bytes` | 先发头行，再发 `bytes` 字节载荷；应答 `{"ok":true,"written":N}` |
| `APK_INFO` | — | `{"ok":true,"name":"…","size":N}`；宿主没有暂存 APK 时 `{"ok":false,"error":"no_apk"}` |
| `APK_READ` | `offset`,`len` | `{"ok":true,"bytes":N}` + 载荷 |
| `CAMERA_PULL` | `seq`（客机已写入的最新序号）,`wait_ms`（最长等待，宿主上限 1 s） | 有比 `seq` 新的帧：`{"ok":true,"seq":S,"bytes":N}` + 一整帧（`yuyv` 必须恰好 `width×height×2` 字节，`mjpg` 不超过 4 MiB，大小不符的帧被丢弃）；没有新帧：`{"ok":true,"bytes":0}`；流未启动：`{"ok":false,"error":"camera_not_started"}`；采集已结束：`{"ok":false,"error":"摄像头采集中断: …"}`，客机计数 50 次失败后停流 |

`CAMERA_PULL` 由客机在视频流线程里循环发起，每次最多阻塞 `wait_ms`，期间数据通道上的其他请求（文件、APK）要排队等待，所以宿主应尽快返回。宿主实现（2026-12-06）：`openwsa camera stream` 用 ffmpeg dshow 采集摄像头并缩放到客机要的尺寸——`--format yuyv` 走 rawvideo（帧长恒为 `width×height×2`），`--format mjpg` 走 MJPEG（JPEG SOI/EOI 切帧，单帧上限 4 MiB）；帧是"取走"的——同一个帧不会交付两次，客机慢时直接跳到最新帧；`CAMERA_STREAM_STOP`/`openwsa camera stop` 停止采集并让后续 `CAMERA_PULL` 回 `camera_not_started`。Camera2 只接受 MJPEG，所以这是默认格式。

路径语义：`<alias>/<相对路径>`；`alias` 必须是宿主 `--share` 明确授权的根，越权由宿主拒绝
（`{"ok":false,"error":"…"}`），客机侧只做展示，不做信任判断。

## 3.1 多窗口会话与帧流（[ADR-0022](../adr/0022-per-app-window-frame-transport.md)）

多窗口模式（`openwsa run --window-mode multi`）下，每个应用窗口是一个宿主 Win32 窗口加客机一块**可信虚拟显示**。单窗口模式不涉及本节，帧仍走 gfxstream 直上屏。实现位于宿主 `crates/launcher/src/vm/window.rs` 与客机 `WindowHost.java`／`WindowSession.java`／`InputInjector.java`。

宿主 → 客机的即时事件沿用“客机发起”的既有模型：控制通道新增长轮询 `EVENT_POLL`，宿主一有事件立刻应答，避免 250 ms 的 `CMD_POLL` 节奏拖慢输入。数据通道同样由客机发起，宿主不能反向索要帧，因此**帧头与载荷都放在 `FRAME_POLL` 请求里**，宿主的应答只表示接收或背压；这与 `FS_WRITE` 的“头 + 载荷 → 应答”形状一致。

| `op` | 通道 | 方向 | 字段 | 应答 |
|---|---|---|---|---|
| `WINDOW_CREATE` | 控制 | 宿主命令 | `window_id`,`package`,`activity`（可空）,`width`,`height`,`dpi` | 客机 `CMD_RESULT` 带 `window_id`、`display_id`；失败 `error=trusted_display_denied` 等，宿主据此把应用起回 `Display 0` |
| `WINDOW_RESIZE` | 控制 | 宿主命令 | `window_id`,`width`,`height`,`dpi` | `VirtualDisplay.resize` 并重建 `ImageReader` 后 `CMD_RESULT`（带 `window_id`） |
| `WINDOW_CLOSE` | 控制 | 宿主命令 | `window_id` | 释放虚拟显示、`ImageReader` 与帧队列后 `CMD_RESULT`（带 `window_id`） |
| `EVENT_POLL` | 控制 | 客机请求 | `wait_ms`（上限 50） | `{"ok":true,"events":[{"window_id":N,"kind":"pointer\|key\|wheel","…":…}]}`；无事件时等满 `wait_ms` 返回空数组；没有窗口且未启用单窗口 `Display 0` 输入时立即返回 |
| `FRAME_POLL` | 数据 | 客机请求 | `window_id`,`seq`,`width`,`height`,`stride`,`rect`,`bytes` + `bytes` 字节载荷 | `{"ok":true,"accepted":bool}`；窗口不存在或帧参数非法时 `accepted=false` |

- **像素格式**：`ImageReader` 的 `RGBA_8888`，内存字节序 R、G、B、A；宿主转成 32 位 DIB（B、G、R、A）直接 `StretchDIBits`。载荷只含 `rect` 覆盖的像素，行宽 `stride` 由客机给出（当前等于 `rect` 宽度 × 4）。
- **首帧与脏区**：新建或 `WINDOW_RESIZE` 之后第一帧必为整帧；之后按帧累积损坏矩形，能合并成一个包围盒就合并，面积超过整屏 60% 直接发整帧。全静态画面没有新帧，空载不占带宽，也不发“空轮询”。
- **背压**：宿主窗口不存在或参数非法时回 `accepted:false`，客机丢掉这一帧、等下一帧，不重发旧帧；`seq` 单调递增，宿主丢掉序号不增的旧帧。
- **输入**：坐标是虚拟显示像素空间（当前 1:1 映射窗口客户区）。`kind=pointer` 带 `action`（`hover`/`down`/`move`/`up`）、`x`、`y`、`button` 与 `buttons`：
  - `button` 是本条事件涉及的键（`down`/`up` 有效，0 表示无），`buttons` 是事件处理后的按键掩码。取值用 Android `MotionEvent.BUTTON_*`：1 左键、2 右键、4 中键、8 后退、16 前进。
  - 左键仍走触摸源（`SOURCE_TOUCHSCREEN`），兼容把点击当触摸的应用；右键、中键、侧键走鼠标源（`SOURCE_MOUSE`）。未按键的 `hover` 在宿主按 8 ms 合并后下发，`move` 只在有键按住时下发；代理据此区分悬停、触摸拖动与鼠标拖动。
  - 右键的注入顺序与 scrcpy 一致：第一条按键按下产生 `ACTION_DOWN`，每个按下再发 `ACTION_BUTTON_PRESS`，每个松开发 `ACTION_BUTTON_RELEASE`，最后一个键松开后再发 `ACTION_UP`；`actionButton` 通过反射 `MotionEvent.setActionButton` 写入。缺了这一步 Chrome 等应用的右键菜单不工作。
  - `kind=wheel` 带 `x`、`y`、Windows 滚轮 `delta` 与 `axis`（`y` 竖向 / `x` 横向）。宿主按 120 为一格累计，高精度滚轮/触摸板的小增量不会丢；代理用 `AXIS_VSCROLL`/`AXIS_HSCROLL` 注入，Windows 的正 delta 对应 Android 的向上/向右，不取反。
  - 右键是否有可见效果取决于应用本身：Android 以触摸为主，只有实现了上下文菜单的应用（Chrome、部分文本编辑器等）会处理 `BUTTON_SECONDARY`/`ACTION_BUTTON_PRESS`；系统设置这类应用右键没有动作属于正常，不是注入失败。
  - 代理用 `INJECT_EVENTS` + `InputEvent.setDisplayId` 注入；这些都是系统 API，平台签名的代理可反射调用（`ApplicationInfo.isAllowedToUseHiddenApis()` 对平台签名放行）。
- **单窗口 `Display 0`**：默认 `openwsa run` 的主显示不属于上面的窗口会话，左键仍由 crosvm 的 virtio multi-touch 处理；crosvm 把窗口里的右键/中键/滚轮映射成客机像素坐标后写入 `OPENWSA_MOUSE_PIPE`（单窗口模式才设置），启动器把它转成 `window_id=0` 的 `EVENT_POLL` 事件：
  - `kind=pointer` 的 `action` 只有 `down`/`up`（右键/中键），`button`/`buttons` 含义与窗口事件一致；左键不重复转发，避免与 virtio 触摸各注入一次。
  - `kind=wheel` 的 `axis` 为 `y`，`delta` 以 120 为一格、正数向上；横向滚轮暂未从 crosvm 窗口转发。
  - 启动器在单窗口启动时先排一条 `{"window_id":0,"kind":"input_ready"}`，代理收到后把事件长轮询从 0 改为 20 ms；没有这条事件时仍按原来的 500 ms 空闲节奏（多窗口模式不受影响）。
  - 代理注入到 `Display 0`（`window_id=0` 没有 `WindowSession`）；注入失败与窗口路径共用同一套告警日志。
- **DPI 与缩放**：宿主窗口缩放后由 `WM_TIMER` 去抖 150 ms 再发 `WINDOW_RESIZE`；拖动过程中只改窗口，不重建虚拟显示。DPI 目前随窗口尺寸保持创建时的值。
- **虚拟显示标志**：`VIRTUAL_DISPLAY_FLAG_TRUSTED | SUPPORTS_TOUCH | OWN_CONTENT_ONLY | OWN_FOCUS | STEAL_TOP_FOCUS_DISABLED`，不设 `PUBLIC`（避免 `AUTO_MIRROR` 触发 `CAPTURE_VIDEO_OUTPUT`，也避免镜像主屏）。`OWN_FOCUS` 让虚拟显示保持自己的焦点与触摸模式，主屏被触摸时不会把这里的输入焦点清掉；`STEAL_TOP_FOCUS_DISABLED` 让它只接收带 `display_id` 的定向事件，不抢主屏的 top focus。显示是私有的、owner 为代理 uid；代理持有 `INTERNAL_SYSTEM_WINDOW`，`ActivityTaskSupervisor.isCallerAllowedToLaunchOnDisplay` 因此允许把应用起在上面。
- **输入可用性**：`WINDOW_CREATE` 的 `CMD_RESULT` 带 `input_ok`。为 `false` 时窗口仍有画面但事件注入不可用（`INJECT_EVENTS` 未授予或隐藏 API 反射失败），宿主在 `windows.log` 记一行，避免只能翻客机 `logcat` 才知道“点不动”的原因。
- **关闭与回退**：用户关闭宿主窗口时，宿主先发 `APP_STOP` 再发 `WINDOW_CLOSE`，避免虚拟显示先移除、任务被系统挪回 `Display 0` 闪一下；建显命令 20 s 没有回结果、或 `APP_LAUNCH` 成功后 30 s 内一直没有首帧时，宿主关闭该窗口并把应用重新起回 `Display 0`（现有 `DISPLAY0_ALERT` 机制不变）。`WINDOW_RESIZE` / `WINDOW_CLOSE` 的失败结果也带 `window_id`，但只在建显尚未成功时才触发回退。

### 3.2 视频解码通道（[ADR-0023](../adr/0023-guest-codec2-vsock-host-decode.md)）

客机自建的 Codec2 组件（`c2.openwsa.avc.decoder`、`c2.openwsa.hevc.decoder`、`c2.openwsa.vp9.decoder`、`c2.openwsa.av1.decoder`，只声明 8 位 profile）在初始化时连宿主 vsock **5002**（命名管道 `\\.\pipe\<host-guid>\vsock-5002`），一个组件实例一条连接。通道是"客机请求、宿主应答"，帧由客机用 `VIDEO_POLL` 主动取，宿主不能反向推送。实现位于宿主 `crates/launcher/src/vm/video.rs`，客机组件见 `guest/codec2/`（通用 `OpenWsaVideoDecoder`、四个 codec 的 factory 与 `OpenWsaVideoChannel.cpp`）。

| `op` | 字段 | 应答 |
|---|---|---|
| `VIDEO_CONFIGURE` | `codec`（`avc`\|`hevc`\|`vp9`\|`av1`）,`width`,`height`（可选，提示用；320×240 视为组件默认值、忽略）,`backend`（`auto`\|`mf`\|`ffmpeg`，可选）,`hwaccel`（`auto`\|`qsv`\|`d3d11va`\|`none`，可选） | `{"ok":true,"codec":"avc","hardware":bool,"backend":"ffmpeg(d3d11va)"}`；宿主建不出解码器时 `{"ok":false,"error":"…"}`，组件应返回 `C2_NOT_FOUND` 让应用落到系统软解（Media Foundation 只支持 avc/hevc，vp9/av1 固定走 ffmpeg） |
| `VIDEO_SUBMIT` | `width`,`height`（客机在客户端 configure 后给出的真实 picture-size，未知为 0；vp9/av1 必需）,`size`,`pts_us`,`key`（0/1） + `size` 字节载荷 | `{"ok":true}` 表示已接收；`{"ok":false,"error":"busy"}` 表示宿主输入队列满，组件等一下再送同一帧，不能跳帧 |
| `VIDEO_POLL` | `wait_ms`（上限 200） | 有帧：`{"ok":true,"bytes":N,"pts_us":…,"width":…,"height":…,"stride":…,"format":"nv12"}` + `N` 字节载荷；无帧：`{"ok":true,"bytes":0}`。`N = stride × ceil(height/2) × 2`，亮度平面在前、半平面 UV 在后 |
| `VIDEO_FLUSH` | — | `{"ok":true}`；丢弃未解出的码流与已解码帧（Codec2 `flush`） |
| `VIDEO_DRAIN` | — | `{"ok":true}`；送 EOS，让解码器吐出缓存帧（Codec2 `drain`）；之后仍用 `VIDEO_POLL` 取 |
| `VIDEO_CLOSE` | — | `{"ok":true}`，宿主释放解码器并断开 |
| `VIDEO_STATS` | — | `{"ok":true,"hardware":bool,"backend":…,"width":…,"height":…,"dropped":N}`，调试用 |

- **载荷格式**：`avc`/`hevc` 是 Annex-B 访问单元，宿主直接喂 `-f h264|hevc`；`vp9`/`av1` 不是 Annex-B，宿主在内部按 IVF 封装（32 字节文件头 + 每帧 12 字节帧头）喂 `-f ivf`，客机侧仍只发原始访问单元。IVF 文件头的时间基是 30/1，帧头 timestamp 写的是该时间基下的**帧序号**（不是 `pts_us`）：写 µs 会让 ffmpeg 按 CFR 补出成百上千帧（实测 3 帧输入膨胀成近 10 万帧输出、管道阻塞）。显示时间戳由宿主按显示序分配，与 IVF 帧头无关。
- **非阻塞输入**：`VIDEO_SUBMIT` 只把访问单元放进宿主的有界输入队列（16 个），由独立的写线程往 ffmpeg 的 stdin 写，协议线程不会阻塞在写管道上。这样客机在喂满输入槽后仍能立刻 `VIDEO_POLL`，"输入不流动 → 不解码 → 不出帧 → 不还输入缓冲"的互等被解开（2026-12-05 的 HEVC 只出 8 帧就是它）。队列真满时回 `busy`，组件先 `VIDEO_POLL` 再重送同一个访问单元。
- **时间戳与显示序**：宿主按 `pts_us` 升序（显示序）给输出帧配时间戳，但 ffmpeg 的输出顺序是显示序，不等于提交（解码）序；带 B 帧的码流（HEVC/AVC 都可能）两者不同。因此组件必须**按 `pts_us` 把输出帧匹配回对应的工作项**并允许乱序 `finish()`，不能按提交顺序 FIFO 派发（那会把显示序的画面贴到解码序的时间戳上，客户端看到非单调的 pts）。宿主在拿不到提示时（`openwsa video probe`）会从 HEVC SPS 里解析尺寸。
- **帧率与背压**：客机最多 12 个输入槽在飞（组件报 `input.delay=8` 时框架给 8+4 个）；宿主读线程通道 8 帧，ffmpeg 的 stdout 被堵住时会反压到写线程，`submit` 以 `busy` 暴露给客机。`VIDEO_POLL` 取不到就返回空，**不重发旧帧**；时序以 `pts_us` 为准，丢帧不阻塞后续帧。
- **像素与裁剪**：宿主只回 NV12。解码器给出的高度可能按 16 对齐（1080p 为 1088），组件按 Codec2 的 `C2StreamPictureSizeInfo` 把多余的行裁掉，再按 `stride` 逐行拷进 `C2GraphicBlock`。
- **CSD 与输入归一化**：真实播放器经 MediaCodec 交付的是 avcC/hvcC 配置记录 + 长度前缀的 NAL，客机组件先把它们归一化成 Annex-B（参数集加起始码、每个 NAL 前加 `00 00 00 01`）再提交，所以宿主 `-f h264|hevc` 永远只看到 Annex-B；已经是 Annex-B 的输入原样通过。`avc`/`hevc` 把归一化后的 CSD 缓存后附到首个访问单元前；`vp9` 丢弃 CSD；`av1` 把 CSD 原样（通常是 av1C，首字节 `0x81`）附到首个访问单元前，宿主剥掉 4 字节 av1C 头、把其后的配置 OBU 与访问单元一起写进 IVF 帧。`VIDEO_CONFIGURE` 的 `csd_base64` 仍可选，两者都没有时宿主在第一个 `VIDEO_SUBMIT` 的载荷里自己找。
- **错误与回退**：连接失败、`VIDEO_CONFIGURE` 失败或连续 5 秒取不到帧时，组件把这一路标记为不可用并返回 `C2_NOT_FOUND`；宿主侧只影响这条连接，不重启 VM。宿主日志写 `<run_dir>/video.log`（`configure codec=avc hardware=… backend=…`）。
- **HEVC 默认不接**：冻结镜像的客机组件只拿到 4 个输入槽位，而宿主 ffmpeg 的 HEVC 解码器要 5 个访问单元才吐第一帧，组件收满 4 个后既不出帧也不报错（播放器会一直等）。所以宿主对 `hevc` 的 `VIDEO_CONFIGURE` 默认回 `{"ok":false,"error":"hevc declined: …"}`，组件在 init 时返回 `C2_NOT_FOUND`，应用立刻落到 `c2.android.hevc.decoder`；装了客机组件修好的镜像/APEX 之后用 `OPENWSA_VIDEO_HEVC=1` 打开。根因与验证见[HEVC 输入槽位](../status/2026-12-05-hevc-input-slots.md)。
- **后端**：`auto` 有 ffmpeg 就用 ffmpeg（可硬解），否则退 Media Foundation（[ADR-0024](../adr/0024-ffmpeg-video-backend.md)）。参考机上 MF 只有软解且软解在 EOS 前不出帧，所以**流式播放必须走 ffmpeg 后端**；`hardware:true` 表示 ffmpeg 用了 qsv/d3d11va。ffmpeg 的输出尺寸按显示尺寸（1080p 为 1080，不补 1088），时间戳按显示序从已提交的 `pts_us` 里取最小未配值。

## 4. 客机组件

| 组件 | 文件 | 职责 |
|---|---|---|
| `AgentService` | `AgentService.java` | 前台服务；持有控制/数据通道客户端，驱动全部轮询循环 |
| `Vsock` | `Vsock.java` | JNI 包装：连接、关闭 |
| `ControlClient` | `ControlClient.java` | 控制通道连接与同步请求、自动重连、命令队列执行结果回报 |
| `DataClient` | `DataClient.java` | 数据通道连接与分块读写（`FS_*`、`APK_*`） |
| `ImeService` | `ImeService.java` | 辅助 `InputMethodService`；接收 `IME_POLL` 事件并 `commitText()`；无软键盘 |
| `ClipboardSync` | `ClipboardSync.java` | 双向剪贴板同步（默认输入法进程可后台访问剪贴板） |
| `AppCatalog` | `AppCatalog.java` | 枚举可启动应用并 `APPS_CLEAR` + `APP_REPORT` |
| `NotificationBridge` | `NotificationBridge.java` | `NotificationListenerService`，转发/撤回 Windows 通知 |
| `PopupWatcher` | `PopupWatcher.java` | `AccessibilityService`，检测 `Display 0` 系统弹窗并上报 |
| `CommandRouter` | `CommandRouter.java` | 执行宿主命令（启动/停止/安装/聚焦） |
| `ApkInstaller` | `ApkInstaller.java` | 通过数据通道拉取 APK 并用 `PackageInstaller` 静默安装 |
| `OpenWsaDocuments` | `OpenWsaDocuments.java` | SAF `DocumentsProvider`，把共享目录暴露给系统文件选择器 |
| `V4l2Sink` / `CameraStream` | `V4l2Sink.java`、`CameraStream.java`、`jni/agentbridge.c` | v4l2loopback 输出端：JNI 协商格式并整帧写入；`CameraStream` 驱动 `host` 拉流或 `test` 色条 |
| `CameraTestReceiver` | `CameraTestReceiver.java` | 在客机 shell 里启停视频流的广播入口，受 `android.permission.DUMP` 保护，用法见类注释 |
| `Provisioner` | `Provisioner.java` | 首次启动设置默认输入法、通知监听、无障碍、代理 |
| `WindowHost` | `WindowHost.java` | 多窗口会话表：`WINDOW_CREATE`／`RESIZE`／`CLOSE`、`EVENT_POLL` 分发（[ADR-0022](../adr/0022-per-app-window-frame-transport.md)） |
| `WindowSession` | `WindowSession.java` | 一块可信虚拟显示、`ImageReader` 取帧、脏区合并、帧泵线程 |
| `InputInjector` | `InputInjector.java` | 反射调用 `InputManager.injectInputEvent`，按 `display_id` 注入指针/滚轮/按键 |
| `AgentReceiver` | `AgentReceiver.java` | `BOOT_COMPLETED` / 包变更广播入口 |
| `Json` | `Json.java` | 基于 `org.json` 的收发辅助与转义 |

默认输入法即 `ImeService`，它让代理进程获得后台剪贴板访问能力（Android 10+ 的限制），
同时承接宿主输入法上屏提交（[ADR-0014](../adr/0014-ime-guest-side.md)）。

## 5. 权限与集成

- 清单权限：`RECEIVE_BOOT_COMPLETED`、`FOREGROUND_SERVICE`、`FOREGROUND_SERVICE_SPECIAL_USE`、
  `POST_NOTIFICATIONS`、`WRITE_SECURE_SETTINGS`、`WRITE_SETTINGS`、`BIND_NOTIFICATION_LISTENER_SERVICE`、
  `BIND_ACCESSIBILITY_SERVICE`、`BIND_INPUT_METHOD`、`MANAGE_DOCUMENTS`、`INSTALL_PACKAGES`、
  `QUERY_ALL_PACKAGES`、`INTERACT_ACROSS_USERS`、`REQUEST_INSTALL_PACKAGES`、
  `ADD_TRUSTED_DISPLAY`（多窗口，[ADR-0022](../adr/0022-per-app-window-frame-transport.md)）、
  `INJECT_EVENTS`（多窗口输入注入）。
  `WRITE_SETTINGS` 是 `setSystemLocales` 路径上 `enforceWriteSettingsPermission` 的 app-op 要求，
  缺它表现为"时区生效、语言不生效"（第五批验收第 7、9 项）。
- 系统应用安装到 `/system/priv-app/OpenWSAAgent/`，平台签名，`android:sharedUserId` 不设；
  privileged 权限由 `privapp-permissions` 白名单放行。多窗口的两项权限都按签名授予：`INJECT_EVENTS`
  是 `signature`，`ADD_TRUSTED_DISPLAY` 是 `signature|role`，平台签名直接满足；白名单条目用于把
  依赖写清楚。平台签名同时让代理豁免非 SDK 接口限制，`InputManager.injectInputEvent` 与
  `InputEvent.setDisplayId` 才能用反射调用。
- SELinux：集成时在设备树 `sepolicy/` 里为代理域开放 vsock socket 与剪贴板、设置写入所需的
  权限；开发期在镜像上 `setenforce 0` 验证功能。
- 调试期可用 `pm install` 安装普通 APK，此时 `WRITE_SECURE_SETTINGS` 等受限，需用控制台
  `settings put …` 预置默认输入法/通知监听/无障碍。

## 6. 构建与部署

```powershell
pwsh guest/agent/build-agent.ps1            # 产物 guest/agent/build/openwsa-agent.apk
pwsh guest/agent/make-agent-disk.ps1        # 产物 guest/agent/build/openwsa-agent.img
```

- 工具链与 `tools/dev/arm64-probe/` 相同：Android SDK `build-tools/37.0.0`、`platforms/android-37/android.jar`、
  Android Studio JBR、NDK `r28c`（`.artifacts/ndk/`）。
- 只编译 x86_64 原生库（`lib/x86_64/libopenwsa_agent.so`）。
- APK 用本地调试 keystore 签名；集成到镜像时由 AOSP 平台密钥重签（`--agent` 预编译包路径）。
- 开发期部署：把 `openwsa-agent.img` 作为只读盘挂到客机（`--block ...,pci-address=00:15.0`），
  在客机里 `head -c <size> /dev/block/vdc > /data/local/tmp/agent.apk && pm install -r`。

## 7. 验收点

1. 客机启动后代理自动运行，`STATUS_REPORT` 在宿主日志中可见，`PING` 协议名正确。
2. 宿主输入法输入中文，客机聚焦输入框收到 `commitText` 文本。
3. 宿主复制文本 → 客机剪贴板可粘贴；客机复制文本 → 宿主剪贴板可粘贴。
4. `openwsa apps` 能看到客机应用清单；`openwsa launch <包名>` 在单窗口模式下打开主窗口，多窗口模式下每应用一个宿主窗口（[ADR-0022](../adr/0022-per-app-window-frame-transport.md)）。
5. 客机通知出现在宿主 Windows 通知里。
6. 权限弹窗落在 `Display 0` 时宿主收到 `DISPLAY0_ALERT`（`needs_fallback`）。
7. 系统文件选择器能看到「OpenWSA 共享」，能浏览与读写 `--share` 授权的目录。
8. `openwsa install <apk>` 经数据通道完成静默安装。
9. 客机内 `settings get global http_proxy` 与宿主 `PROXY_INFO` 一致（宿主启用代理时）。
10. 多窗口模式下应用窗口能拖拽缩放、键鼠可交互、关闭后虚拟显示释放；建显命令没有回结果或启动后 30 s 内没有首帧时，宿主把应用起回 `Display 0` 并留下 `windows.log` 记录。
