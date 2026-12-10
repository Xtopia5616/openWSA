# 相机自动开启与鼠标桥：改动与验证进度（2026-12-09）

对应 12-09 的定位记录
[2026-12-09-camera-auto-and-mouse-pipe.md](2026-12-09-camera-auto-and-mouse-pipe.md)。
本轮按那份记录的点位落地，没有重新设计。宿主侧编译全部通过，起 VM 的验收要用户执行（沙箱里
crosvm 的块设备子进程打不开代理进程创建的文件，代理自己起不来 VM）。

## 1. 相机自动开启（方案 A）

### 改了哪些文件

记录里写的是 `crates/launcher/src/config.rs`，但仓库里没有这个文件：`RunConfig` 一直在
`crates/launcher/src/vm/mod.rs`（记录表格里给的就是这个落点），按表格执行。

| 文件 | 改动 |
|---|---|
| `crates/launcher/src/vm/mod.rs` | `RunConfig` 加 `camera_auto: bool`（与 `mic_capture` 并列，默认 `false`）；`run_inner` 在启动探测、DPI 下发之后调用 `auto_start_camera_stream()`；不带开关时打印一行提示 |
| `crates/launcher/src/cli.rs` | `run` 解析 `--camera-auto` / `--no-camera-auto`；帮助文本补一条，写明默认关闭、会让物理摄像头指示灯常亮 |
| `crates/launcher/src/vm/mod.rs` | 新增 `auto_start_camera_stream()`：向 `command_pipe` 写 `{"op":"CAMERA_STREAM_START","width":1280,"height":720,"fps":30,"format":"mjpg","source":"host"}` |
| `crates/launcher/src/gui/pages.rs` | 设置页「功能与性能开关」加「启动时自动开启摄像头」开关，并加一行说明；「摄像头桥接」卡片加一行「没有外接镜头」时的提示 |
| `crates/launcher/src/vm/tray.rs` | `LauncherSettings` 加 `camera_auto`（默认 `false`）、load/save、`to_run_args()` 追加 `--camera-auto` |
| `crates/launcher/src/cli.rs` | 单测 `camera_auto_defaults_off_and_is_opt_in`：默认关、`--camera-auto` 开、后一个 `--no-camera-auto` 能覆盖 |

`vm/tray.rs` 不在记录的文件清单里，但 GUI 开关要落到「同一条配置字段」就必须经过
`LauncherSettings` → `to_run_args()`：图形化启动器启动实例走的是命令行参数，不补这一步开关
存下去也不会生效。这是清单外唯一的必要改动。

### 字段形状与时序

- 请求与 `openwsa camera stream` 写的那条（`vm/mod.rs` 原 1800 行附近）同形，只是不带
  `device`（走 ffmpeg dshow 默认设备）：
  `{"op":"CAMERA_STREAM_START","width":1280,"height":720,"fps":30,"format":"mjpg","source":"host"}`。
- `format` 固定 `mjpg`：镜像里的 V4L2 外接摄像头 HAL 只接受 `V4L2_PIX_FMT_MJPEG`/Z16。
- 时序：命令应答只代表客机代理打开了 `/dev/video10`、写帧线程起来了；代理写完**首帧**才置
  `sys.openwsa.camera.stream=1`，`openwsa.rc` 再 `restart vendor.camera.provider-ext`。所以
  代码先等 `CMD_RESULT`（20 s），再 `sleep 3 s` 才报「已自动开启」。失败分三段打日志，不静默：
  命令通道失败、宿主采集失败（应答里带 `camera_start:` 错误）、客机未确认（超时/错误结果）。

### 「没有流时给出可读提示」这一条

记录里的原话是「宿主侧检测到 Camera 进程启动前 `sys.openwsa.camera.stream != 1` 时提示」。
宿主没有读这个客机属性的通道：`STATUS` / `STATUS_REPORT` 不带该字段，要读得改客机代理，
而记录本身把「客机侧不崩、给提示」列为后续（需要新镜像）。本轮在宿主侧落成两处同口径提示：

- `run` 不带 `--camera-auto` 时，启动完成后打印
  `openwsa：宿主摄像头未提供（未开启 --camera-auto）；客机相机应用看不到外接镜头时，先在宿主执行 openwsa camera stream --format mjpg --size 640x480`；
- GUI「摄像头桥接」卡片常驻一行：「客机相机应用提示『没有外接镜头』时：宿主摄像头未提供，请先点『启动视频流』…」。

客机侧「相机应用打开前 `stream != 1` 不崩」仍未做，属镜像侧改动。

## 2. 鼠标桥：先纠正一条证据

记录里写「运行目录里的 `mouse.log` 是 0 字节，crosvm 从没往管道写过东西」。这条在现存的那次
运行（`.m2\launch2\run-18ef85f0586158b000013540`，crosvm 是 12-09 02:09 那次构建）上**不成立**：

```
wheel delta=-120 x=423 y=0
wheel delta=120 x=302 y=120
...（共 37 行，全部是 wheel）
button 行数：0
```

也就是说：**管道连上了、滚轮分支在触发**，断点不在「连不上」。同一份日志里右键一条都没有，
所以右键这一支还没跑到；另外所有 wheel 行的客机 `y` 都是 0（12-05 那次验收记的是
`x=432 y=800`），坐标可疑。

## 3. 这一轮的改动：crosvm 侧诊断日志（0030 补丁）

`vmm/crosvm/0030-windows-gpu-display-mouse-bridge.patch` 在 `gpu_display_win/mouse_input_manager.rs`
里补了一组 INFO 级诊断（补丁与 `.m0/crosvm` 工作树同步，重编时可复现）：

| 位置 | 日志 |
|---|---|
| `start_mouse_bridge_sender()` | 未设置 `OPENWSA_MOUSE_PIPE` 一条；目标管道名一条；连接成功一条；连接失败按「首次 + 每 100 次」一条；写失败一条（断开后下次重连） |
| `handle_mouse_message()` | 收到 `WM_RBUTTONDOWN/UP`、`WM_MBUTTONDOWN/UP` 各一条，带客户区坐标 |
| `forward_mouse_button()` | 非 Touchscreen 模式跳过、坐标转换失败、正常转发（客户区 → 客机像素）各一条 |
| `forward_mouse_wheel()` | 前 5 条记 `axis/delta`、客户区坐标、客机坐标、`viewport` 是否存在 |
| `set_viewport()` / `update_host_to_guest_transform()` | 各一条，确认 gfxstream 路径下 viewport 是否为 `None`、变换是多少 |

日志走 crosvm 自己的 syslog：启动参数是 `--log-level INFO run-mp --logs-directory <run_dir>`，
输出落在 `<run_dir>\main_syslog.log`。`crosvm.err.log` 只收极早期一行，别在那儿找。

重编与部署：

```powershell
pwsh tools/m0/build-crosvm.ps1 -GfxstreamLibDir .m1\gfxstream-clang21\host
```

`gfxstream_backend.lib` 在 `.m1\gfxstream-clang21\host\` 下，传上一级目录脚本会直接报
「缺少 gfxstream_backend.lib」（记录与 README 的写法差一级）。本次编了 2m10s，产物已拷进
`.artifacts\vmm`（= `target\release\runtime` 的 junction 目标），四个文件齐全：
`crosvm.exe`、`libslirp-0.dll`、`r8Brain.dll`、`gfxstream_backend.dll`；
`findstr OPENWSA_MOUSE_PIPE .artifacts\vmm\crosvm.exe` 命中。

启动器侧：`cargo build --release` 通过（`openwsa.exe` / `openwsa-gui.exe` 已更新）、
`cargo test --workspace` 155 通过、`cargo fmt --check` 无差异。

## 4. 验证到哪一步、还剩什么（第一轮时的计划，实际结果见 §5、§6）

已在宿主侧确认：两处改动编译通过、单测通过、crosvm 重编并部署、旧日志的证据核对完。
没做的都在 VM 里，需要用户执行下面三条命令。

### 4.1 相机枚举

```powershell
cd D:\Workspace\openWSA
.\target\release\openwsa.exe camera list
```

预期：输出宿主摄像头 JSON（`name`/`id`）。为空说明 dshow 没检测到设备，后面的自动开启必然失败。

### 4.2 默认行为不变 + 鼠标诊断（一次跑完）

```powershell
.\target\release\openwsa.exe run --log-dir D:\Workspace\openWSA\.m2\launch3
```

预期：

- 启动完成多一行「宿主摄像头未提供（未开启 --camera-auto）…」，不会占用摄像头；
- 客机里打开相机应用看到「没有外接镜头」，不崩；
- 在 crosvm 窗口里**右键点几下、滚轮上下滚几下**，然后正常关窗口退出。

跑完看 `<run_dir>\mouse.log` 与 `<run_dir>\main_syslog.log`：

```powershell
Select-String -Path .m2\launch3\run-*\main_syslog.log -Pattern 'openwsa mouse bridge'
Get-Content .m2\launch3\run-*\mouse.log
```

判读（对应记录里的两条分支）：

1. 日志里**没有**「收到 WM_RBUTTONDOWN」→ 右键消息根本没进鼠标管理器。当前怀疑点：
   gfxstream 在客户区上盖了一个 `WS_DISABLED|WS_VISIBLE|WS_CHILD` 子窗口
   （`gpu_display\src\vulkan\sys\windows.rs`），右键被它吃掉、而滚轮是发给焦点窗口所以能到。
   这种情况要改窗口/hit-test 收事件的位置。
2. 有「收到」但没有「按键 2 … 客机(x,y)」→ 转发分支被守卫挡住（模式或坐标），日志会直接写原因。
3. 有「按键 2 … 客机(x,y)」且 `mouse.log` 出现 `button=2 down=true` → crosvm → 启动器 →
   管道全通，问题在客机注入（`EVENT_POLL` / `InputInjector`），这一层要新镜像或临时装新代理。

滚轮 `y=0` 的问题看同一批日志里的 `viewport=` 与 `更新 host->guest 变换`：
gfxstream 路径下 `viewport` 应当是 `None`，坐标靠变换算；若 `viewport=Some` 且尺寸为 0，
`to_guest_point()` 会把 y 钳到 0。

### 4.3 自动开启摄像头

```powershell
.\target\release\openwsa.exe run --log-dir D:\Workspace\openWSA\.m2\launch3-auto --camera-auto
```

预期：

- 启动完成约 3 秒后打印「已自动开启宿主摄像头流（1280x720@30 mjpg），客机相机应用可直接使用」；
- `<run_dir>\commands.log` 有 `queue N CAMERA_STREAM_START 1280x720@30 mjpg source=host` 和
  `result N ok=true error=`；
- 客机里打开相机应用能看到画面（电脑的摄像头指示灯亮）。

失败时 `<run_dir>\commands.log` 与启动器 stderr 会给出原因（`camera_start:` 后面是
ffmpeg dshow 的错误，比如设备被别的程序占用）。

### 4.4 还没做的

- 右键弹出菜单、滚轮滚动列表的真实效果：要用户按 4.2 跑完看判读结果。
- 客机侧「相机没有流时给提示而不是崩」：镜像侧改动，本轮没动。
- 诊断日志本轮保留（只在右键/前 5 条滚轮/连接状态时打，量很小）；定位完可以删掉，保留也
  不影响性能。

## 5. 首轮实跑（2026-12-09 16:32 / 16:33）的结果

用户的两次 `run` 都跑起来了，日志给出了不少结论，也暴露了两个新问题。

### 5.1 相机枚举成立

```
.\target\release\openwsa.exe camera list
[{"index":0,"name":"Integrated Camera"},{"index":1,"name":"一加 15 Xtopia (Windows 虚拟摄像头)"}]
```

按名字取默认设备（不传 `--device`）能拿到 `Integrated Camera`，`--camera-auto` 的
`source=host` 走的就是它。

### 5.2 鼠标桥：crosvm → 启动器这一段全程通了

`.m2\launch3\run-18ef88609b6c5b8800011484\main_syslog.log`：

```
openwsa mouse bridge: 目标管道 \\.\pipe\openwsa-mouse-18ef88609b6c5b8800011484
openwsa mouse bridge: viewport x=0 y=0 720x1600
openwsa mouse bridge: 滚轮 axis=y delta=1 客户区=(503,882) 客机=(503,882) viewport=true
openwsa mouse bridge: 已连接 \\.\pipe\openwsa-mouse-...
```

`mouse.log` 六行 `wheel axis=y delta=120 x=503 y=120`。也就是说：

- 管道连接成功（“已连接”出现在第一条事件之后，说明是懒连接，正常）；
- 客机坐标 = 客户区坐标，`viewport` 是本轮窗口正好 720x1600 的完整视口，**没有 y 偏移问题**；
- 之前看到的 `y=0`、以及 `mouse.log` 没有 `axis` 字段，都来自 12-06 18:08 那个旧启动器
  二进制（`0ac03da`），不是当前缺陷。

这一轮没有右键数据（用户忘了点），所以「右键消息是否进鼠标管理器」仍未判定；滚轮是否在客机
里真的滚动也没人看。

### 5.3 新问题一：代理升级询问 `[y/N]` 卡住整个启动序列

第一次跑报「检测到新版客机代理 v2（客机当前 v0）」，第二次就**停在这个提示上**：
`main_stdout.log`、`commands.log`、`boot-metrics.txt` 都没有，`crosvm` 已经退出而
`openwsa.exe` 还活着——是卡在 `read_line`。两个原因叠在一起：

1. **v0 是假的**。两次开机都是「串口 getprop 回退」判定的启动完成，那一刻客机代理还没连上
   命令管道，`query_status()` 里 `agent_version=0`；代理随后连上来报的是 `agent_version=2`
   （`agent.log` 可证）。也就是说这是**没有任何版本信息**，不是「旧代理」。
2. **`[y/N]` 打不进去**。启动完成时焦点在客机窗口里，打字进了 Android；即使切回终端，提示
   也把后面的 DPI 下发和相机自动开启一起卡住了（第一次跑就同时看到
   「动态 DPI 下发失败：读取应答失败：管道的另一端上无任何进程」）。

修法（`vm/mod.rs`，三处小改）：

- `maybe_prompt_agent_upgrade()` 在 `guest_version == 0` 时直接打印一行
  「客机代理版本尚未上报，跳过升级询问」并返回，不再误报；
- 这次询问从「查询 STATUS 之后」挪到**相机自动开启之后**，即使真有人卡在提示上，DPI 和
  相机也已经执行完；
- 提示语补「直接回车跳过；请先把焦点切回本终端」。

### 5.4 新问题二：串口回退开机时命令管道还没就绪

第一次跑在启动完成时下发 DPI 就撞上 broken pipe。`--camera-auto` 走同一根命令管道，同样会
失败。`auto_start_camera_stream()` 因此加了重试：最多 10 次、每次间隔 2 秒（首条只打一行
「命令通道未就绪…等待客机代理连上」），超时才报失败。

### 5.5 改完的编译状态

`cargo build --release` 通过（`openwsa.exe` 16:39、`openwsa-gui.exe` 16:38），
`cargo fmt --check` 无差异。旧的那次 `run` 卡在提示上、还占着 `openwsa.exe` 导致第一次
重编报 `os error 5`；确认它是 16:32:50 起的残留实例（crosvm 早已退出）后已结束。

### 5.6 下一轮要跑的（替换 4.2 / 4.3）

```powershell
cd D:\Workspace\openWSA
.\target\release\openwsa.exe run --log-dir D:\Workspace\openWSA\.m2\launch4 --camera-auto
```

预期：不再出现 `[y/N]`（或出现时先按回车跳过），启动完成后先看到
「已自动开启宿主摄像头流（1280x720@30 mjpg）」，再进运行态。然后**在 crosvm 窗口里右键点几下、
滚轮滚几下**，再关窗口退出。

跑完看：

```powershell
Select-String -Path .m2\launch4\run-*\main_syslog.log -Pattern 'openwsa mouse bridge'
Get-Content .m2\launch4\run-*\mouse.log
Get-Content .m2\launch4\run-*\commands.log
```

- `mouse.log` 里出现 `button=2 down=true` → crosvm 侧右键通了，剩客机注入；
- 完全没有 `收到 WM_RBUTTONDOWN` → 右键被 gfxstream 的子窗口吃掉（下一轮改窗口/hit-test）；
- `commands.log` 里的 `result N ok=true` → 相机流起来了，客机相机应用应能看到画面。

## 6. 第二轮实跑（16:41，`--camera-auto`）：右键通了，滚轮的问题找到了

`.\target\release\openwsa.exe run --log-dir .m2\launch4 --camera-auto` 的结果：

- 启动完成 → `客机显示密度已设为 320 dpi` → `camera capture: ffmpeg … video=Integrated Camera … scale=1280:720 … -f mjpeg` →
  `openwsa：已自动开启宿主摄像头流（1280x720@30 mjpg）`。**自动开启链路本身是通的**：
  `commands.log` 里 `queue 2 CAMERA_STREAM_START 1280x720@30 mjpg source=host` +
  `result 2 ok=true`，`data.log` 里 `camera frames=1200`（每帧 27–34 KB），客机
  `agent.log` 有 `camera stream started 1280x720@30 mjpg source=host`。
- **右键可用**（客机弹出菜单）。`mouse.log` 是成对的 `button=2 down=true/false`，
  `main_syslog.log` 里 `收到 WM_RBUTTONDOWN，客户区=(370,855)` → `按键 2 … 客机=(370,855)`
  一一对应。也就是说 crosvm 的消息分支、管道、启动器转发、客机注入**整条链都是通的**。
- **滚轮仍不滚动**，日志给了原因：同一批 `wheel` 行的坐标是 `x=371 y=0`（向上滚时
  `y=0`、向下滚时 `y=120`），而同一时刻右键的坐标是 `(370,855)`。

### 6.1 根因：启动器按 `"y"` 找坐标时先命中了 `"axis":"y"`

crosvm 发的行是
`{"type":"mouse_wheel","axis":"y","delta":-120,"x":371,"y":917}`。
`bridge.rs` 的 `json_val_after_key()` 原先用 `line.find("\"y\"")` 找键，第一个命中点是
`"axis":"y"` 里那个 `"y"`——它是**值**。随后取到的“值”是 `"delta":-120` 的 `-120`
（`-` 不是数字，`extract_json_u64` 返回 `None`，`unwrap_or(0)` 得到 0）；delta 为正时
取到 `120`，于是 `y=120`。这就是 `y` 只可能是 0 或 120 的全部原因。

后果：客机 `InputInjector.wheel()` 用 `(371, 0)` 做 hover + `ACTION_SCROLL`，滚动落到屏幕
顶端（状态栏），列表当然不动。右键走的是 `pointer` 事件、坐标正常，所以右键没事。

修法（`crates/launcher/src/vm/bridge.rs`）：`json_val_after_key()` 改成只在**真正的对象键**
上命中——键与冒号之间只允许空白、键之前必须是 `{` 或 `,`；`extract_json_string` /
`extract_json_bool` 共用这一份。补回归测试
`wheel_axis_does_not_steal_the_y_coordinate`（含 `"axis":"y"` 的滚轮行必须解析出 `y=917`，
并保留带空格 JSON 的解析）。`cargo test` 157 通过。

### 6.2 相机：链路通了，但相机应用报“发生错误，未连接到相机”

宿主侧、命令通道、客机 `CAMERA_STREAM_START` 全部成功（见上），帧也在持续进
`/dev/video10`；`com.android.camera2` 确实起来了（`main_stdout.log` 里它为
`application:'com.android.camera2'` 建了 VkInstance），所以不是 §1.5 那种“枚举为空直接崩”。

按 12-06 记录推，最可能是**尺寸打架**：镜像里的 `external_camera_config.xml` 只写了
`FpsList`、没有 `SupportedSizes`，HAL 按默认 640×480@30 / 1280×720@7.5 / 1920×1080@5 上报，
AOSP Camera2 请求的是 **640x480**（记录里 configureStreams 就是 `format:MJPG, w 640, h 480`）。
生产者按 1280x720 写帧、HAL 却把节点 `VIDIOC_S_FMT` 成 640x480 时，buffer 尺寸对不上，
HAL 报 `V4L configuration failed!`，相机应用就显示这个错误。

因此把自动开启的档位改成 **640x480@30**（HAL 的默认档，也是客机请求的尺寸），
人工提示里的示例命令同步改成 `--size 640x480`。这条是推断，下一轮用 `--logcat` 取
`ExtCam*` / `CameraService` 行来确认：

```powershell
.\target\release\openwsa.exe run --log-dir D:\Workspace\openWSA\.m2\launch5 --camera-auto --logcat
```

跑完看：

```powershell
Select-String -Path .m2\launch5\run-*\logcat.log -Pattern 'ExtCam|CameraService|camera2|configureV4l2'
```

- 出现 `V4L configuration failed!, format:MJPG, w 640, h 480` → 仍是 HAL 的 DQBUF/mmap
  那条老问题（镜像侧 `nativeOpen` 的 mmap 未生效），要动客机代理；
- 出现 `device does not support V4L2_CAP_TIMEPERFRAME` 但没有 configure 失败 → 只是告警，
  相机应能出画面；
- 什么都没有且相机应用正常 → 尺寸就是根因。

### 6.3 当前二进制状态

`cargo build --release` 通过（`openwsa.exe` 16:51）、`cargo test` 157 通过、
`cargo clippy -D warnings` / `cargo fmt --check` 干净。crosvm 不需要再重编（这轮的修复都在
启动器侧），`.artifacts\vmm` 里仍是带诊断日志的那份，诊断日志先留着（每次右键两行、每次
会话前 5 条滚轮），确认滚轮修好后再删。

## 7. 第三轮实跑（16:57，`--camera-auto --logcat`）：滚轮修好，相机根因锁定

### 7.1 滚轮

`mouse.log`：

```
wheel axis=y delta=120  x=373 y=1197
wheel axis=y delta=120  x=373 y=1144
wheel axis=y delta=-120 x=436 y=1026
```

客机坐标终于是真实值（不再只可能是 0 或 120），和右键 `(370,855)` 同一量级。§6.1 的
`json_val_after_key` 修复生效，客机里列表可以滚了（下一轮请再确认一次手感）。

### 7.2 相机：外接摄像头枚举成功、相机应用连上了，卡在 `VIDIOC_REQBUFS`

`logcat.log` 的时间线把链路一段段钉住了：

| 时间 | 证据 | 含义 |
|---|---|---|
| 20.7s | `ExtCamPrvdr: deviceAdded device /dev/video10 does not support VIDEO_CAPTURE` | 开机时还没有生产者，`exclusive_caps=1` 下这是**预期**行为 |
| 40.3s | `CameraService: onDeviceStatusChanged: Unknown camera ID 110, a new camera is added` | 我们的 `CAMERA_STREAM_START` 写了首帧 → `sys.openwsa.camera.stream=1` → `openwsa.rc` 重启 provider → **摄像头 110 枚举成功** |
| 92.5s 起 | `CameraService::connect … camera ID 110`（多次） | 相机应用确实连上了外接镜头 |
| 93s 起 | 见下 | 每次连接都在配置流阶段失败 |

失败现场（每次 `configureStreams` 都一样）：

```
ExtCamDevSsn: configureV4l2StreamLocked: V4L2 buffer size is 1228800
ExtCamDevSsn: V4L2 buffer size: 1228800, larger than maximum size: 921600, clamping to 921600
ExtCamDevSsn: setV4l2FpsLocked: device does not support V4L2_CAP_TIMEPERFRAME
ExtCamDevSsn: VIDIOC_REQBUFS expected 4 buffers, got 2 instead
ExtCamDevSsn: V4L configuration failed!, format:MJPG, w 640, h 480
```

- 前三条只是告警（sizeimage 被钳到 1280x720，MJPEG 够用；`TIMEPERFRAME` 是 v4l2loopback
  不支持的老问题）。
- 致命的是第四条：HAL 按 `external_camera_config.xml` 的 `numVideoBuffers 4` 要 4 个 buffer，
  拿回 2 个就 `return -EINVAL`，相机应用于是显示“发生错误，未连接到相机”。
- 尺寸不是根因：改成 640x480 后 HAL 请求的仍是 640x480，错误一样。§6.2 的判断作废。

根因在 v4l2loopback 的模块参数。`v4l2loopback.ko` 里能读到：

```
parm=max_buffers:how many buffers should be allocated [DEFAULT: 2]
v4l2loopback: number of buffers is limited to: %d
```

默认 `max_buffers=2`，`VIDIOC_REQBUFS(4)` 被截成 2。代理侧 `agentbridge.c` 本来就请求 4
（`req.count = 4`），所以两边要的都是 4，只是驱动不许。

### 7.3 修法：内核命令行补 `v4l2loopback.max_buffers=4`

模块由 `dlkm_loader` 在开机时按内核命令行的 `module.param=value` 加载（logcat 里
`Loading module … with args 'exclusive_caps=1 video_nr=10'` 就是证据），所以补一个参数即可，
不用重打镜像、不用重编内核：

| 位置 | 改动 |
|---|---|
| `crates/launcher/src/vm/mod.rs` | `build_kernel_cmdline()` 在拼 `-p` 时确保有 `v4l2loopback.max_buffers=4`（已有则不重复），对已准备好的 media 立即生效。补测试 `kernel_cmdline_always_allows_four_loopback_buffers` |
| `image/device/openwsa_x86_64/BoardConfig.mk` | `BOARD_KERNEL_CMDLINE` 加同一项，写明 HAL 的 `numVideoBuffers 4` 与失败日志 |
| `image/prepare-whp.py` | 必需参数列表补同一项，重新导出的 media 自带它 |
| `image/aosp17.sh` | `preflight` 的三处同步检查里补同一项 |
| `image/tests/test_image_scripts.py` | 断言三处都带 `max_buffers=4`（新增 `test_loopback_buffer_count_matches_the_external_camera_hal`） |

`cargo test` 158 通过、`cargo clippy -D warnings` / `cargo fmt --check` 干净、
`python image/tests/test_image_scripts.py` 68 通过。`openwsa.exe` 17:10 重编。

### 7.4 当时的下一轮（已执行，结果见 §8）

```powershell
cd D:\Workspace\openWSA
.\target\release\openwsa.exe run --log-dir D:\Workspace\openWSA\.m2\launch6 --camera-auto --logcat
```

先确认参数进了命令行：

```powershell
Select-String -Path .m2\launch6\run-*\crosvm-args.txt -Pattern 'max_buffers'
```

预期出现 `v4l2loopback.max_buffers=4`。然后打开相机应用，应该能出画面；若仍失败：

```powershell
Select-String -Path .m2\launch6\run-*\logcat.log -Pattern 'REQBUFS|V4L configuration|ExtCamDevSsn: (start|stream)'
```

- 若 `VIDIOC_REQBUFS … got` 变成 4 但仍 `V4L configuration failed!` → 下一处是 `QBUF`/`DQBUF`
  或 `STREAMON`，那条要动客机代理的 mmap（镜像侧）；
- 若参数没进命令行 → 说明该媒体的 `cmdline.txt` 被启动器之外的路径覆盖了（`build_kernel_cmdline`
  是唯一拼 `-p` 的地方，理论上不会）。

## 8. 第四轮实跑（17:21，`max_buffers=4` 生效）：卡在驱动的 MAPPED 断言

`crosvm-args.txt` 与 logcat 的内核命令行都带上了 `v4l2loopback.max_buffers=4`，
`dlkm_loader` 也按 `args 'exclusive_caps=1 video_nr=10 max_buffers=4'` 加载了 0.12.7，
REQBUFS 不再退回 2（`expected 4 buffers, got 2` 消失，HAL 报的是 `v4lBufferCount 4`）。
下一行变成：

```
ExtCamDevSsn: configureV4l2StreamLocked: DQBUF fails: Invalid argument
ExtCamDevSsn: V4L configuration failed!, format:MJPG, w 640, h 480
```

### 8.1 为什么必然是 `-EINVAL`

对着 v4l2loopback 0.12.7 的源码（与镜像里的 `v4l2loopback driver version 0.12.7 loaded`
一致）逐条对：

1. `vidioc_dqbuf()` 的 capture 分支只有两条失败路径：`get_capture_buffer()` 返回负值
   （非阻塞时 `-EAGAIN`、未就绪时 `-EIO`），以及
   `if (!(dev->buffers[index].buffer.flags & V4L2_BUF_FLAG_MAPPED)) return -EINVAL;`。
   HAL 拿到的是 `Invalid argument`，所以只可能是 MAPPED 这一条。
2. `V4L2_BUF_FLAG_MAPPED` 只在 `v4l2_loopback_mmap()` 里置位；而
   `vidioc_reqbufs()` **无条件**先调 `init_buffers(dev)`，后者把每个 buffer 的
   `flags` 直接清零。HAL 每次 `configureStreams` 都会发一次 REQBUFS。
3. HAL 的 mmap 是懒的：`V4L2Frame::map()` 在真正保留一帧时才调用，而
   `configureV4l2StreamLocked()` 在 STREAMON 之后就先 DQBUF 一帧做健全性检查。
   所以 REQBUFS 清掉标志 → HAL 自己还没 mmap → DQBUF 命中 EINVAL。
4. 代理在 `nativeOpen` 之后做的 `nativeMapBuffers`（logcat 实测
   `v4l2 已映射 4 个共享 buffer (fd=119)`）也被 HAL 那次 REQBUFS 一并清掉，救不了。

代理侧原来的 mmap hack 只有在“HAL 不 REQBUFS”或“HAL 先 mmap”时才有效，两者都不成立；
用户态也没有办法在 `REQBUFS → DQBUF` 这几十微秒的窗口里抢先把标志补上（试过的时间窗
算下来不到 20 µs，且 HAL 的首个 DQBUF 立刻返回旧帧、根本不等待）。所以这必须改驱动。

### 8.2 修法：镜像补丁去掉这条断言

新增 `image/patches/external/v4l2loopback/0001-openwsa-dqbuf-allow-unmapped-buffers.patch`：
`vidioc_dqbuf()` 里保留 `dprintk("trying to return not mapped …")`，删掉
`return -EINVAL;`。缓冲区本来就由驱动自己分配（`dev->image`），未映射只是用户态暂时
拿不到地址，不影响取帧语义。

- 补丁按仓库既有的 per-project 机制生效：`image/patches/<AOSP 项目路径>/*.patch`，
  `preflight`/`build` 会先 `git apply --check`（不匹配就在编译前失败，不会白烧机时）。
- 已用上游 0.12.7 的 `v4l2loopback.c` 验证补丁能干净应用（`git apply --check` 0）。
- `image/tests/test_image_scripts.py` 加
  `test_loopback_dqbuf_no_longer_requires_a_userspace_mmap`；69 个测试通过。
- 选这条路而不是改 AOSP 外接摄像头 HAL（在 REQBUFS 后立即 mmap 所有 buffer）：
  驱动补丁只动 5 行、不碰 HAL 的 APEX，回滚也更容易。

### 8.3 这一步需要一次镜像构建

补丁改的是 `external/v4l2loopback`（vendor_dlkm 里的 `v4l2loopback.ko`），只能随镜像
重编生效。构建机上的步骤（与既有封版流程一致）：

```bash
# 1) 把仓库同步到构建机（新增的 patch 文件必须在）
rsync -a --exclude target/ --exclude .artifacts/ --exclude .work/ \
      ./ builder@<build-host>:/data/builder/openwsa/
# 2) 增量构建（preflight 会先校验补丁）
sudo -u builder /data/builder/openwsa/tools/cloud/build-image.sh --variant userdebug
# 3) 回传产物
python tools/cloud/fetch-dist.py --log /data/builder/logs/build-userdebug.log \
       --dest .artifacts/image-userdebug
```

拿到新镜像后照常重新导出 media（`image/prepare-whp.py`，即 `.artifacts/whp-prepared`），
再跑：

```powershell
.\target\release\openwsa.exe run --log-dir D:\Workspace\openWSA\.m2\launch7 --camera-auto --logcat
```

预期 logcat：

```
ExtCamDevSsn: configureV4l2StreamLocked: set mMaxLagNs to … v4lBufferCount 4
（不再有 DQBUF fails / V4L configuration failed!）
CameraService: Camera 110: configureStreamsLocked
```

然后相机应用应能出画面。若还有问题，按这个顺序看：
`configureStreams` 之后的 `QBUF`/`STREAMON` 错误 → HAL 侧；`ExtCamPrvdr: deviceAdded …
does not support VIDEO_CAPTURE` 再次出现 → 生产者（`camera stream`）在 provider 重启前就停了。

### 8.4 现在能用与不能用的

- 相机**自动开启**：`--camera-auto` 已实测（ffmpeg 起来、`result ok=true`、
  客机代理 `camera stream started 640x480@30 mjpg source=host`、`v4l2 已映射 4 个共享
  buffer`），摄像头 110 也在 provider 重启后枚举成功。**只差上面这个驱动补丁**，
  相机应用才能真的出画面。
- 鼠标：右键可用（整条链通），滚轮坐标 bug 已修（`x=373 y=1197` 这种真实值），
  手感待用户再确认一次。
- 这一轮不需要再动 crosvm、也不需要重编启动器（本轮只加了一个镜像补丁和一个测试）。

## 9. 位置修正：v4l2loopback 不在 AOSP 树里，补丁落在内核补丁

§8.2 先把补丁放到 `image/patches/external/v4l2loopback/`，那是错的：构建机上
`/data/builder/openwsa-aosp17/external/v4l2loopback` 根本不存在（只有 `external/v4l2_codec2`），
`image/patches` 的项目子目录必须是 AOSP 里真实存在的 git 项目，否则 `preflight` 会
`die "Patch target is not a Git repository"`。

实际的来源是**内核树**：

```
/data/builder/kernel-src/common-modules/virtual-device/v4l2loopback/v4l2loopback.c
kernel-dist/modules.load:130:extra/common-modules/virtual-device/v4l2loopback.ko
kernel-dist/SHA256SUMS:149:…  v4l2loopback.ko
```

所以补丁改挂在 `image/kernel/virtual-device-openwsa-x86_64.patch`（`image/kernel.sh` 在
`openwsa` 变体里把它 apply 到 `common-modules/virtual-device`，然后编 `kernel-dist`）。
错误的 `image/patches/external/` 目录已删除，`image/tests/test_image_scripts.py` 的断言也改成
检查内核补丁。

补丁内容与 §8.2 相同（删掉 `return -EINVAL;`，保留 dprintk），但**上下文必须按构建机上那棵树
生成**：`v4l2loopback.h` 写的是 0.12.7，`.c` 却带了上游之后的修正（`do_div`、`list_lock`、
时间戳 dprintkrw），和 GitHub 上的 0.12.7 不一致——第一版按上游生成的补丁 `git apply` 报
`patch does not apply`。最终是在构建机上直接改文件、`git diff` 生成，`git apply --check` 通过。

### 9.1 构建（2026-12-09 17:45 起）

1. `bash image/kernel.sh build /data/builder/kernel-src openwsa` → 新 dist
   `/data/builder/kernel-src/out/kernel-openwsa.AMObUp`，
   `Kernel release 6.12.74-android16-6-g659b8287dd8a, 132 modules`，
   `v4l2loopback.ko` 从 109392 B / `c3756146…` 变成 109504 B / `c8478263…`（源码改动生效）。
2. 旧 dist 备份为 `/data/builder/kernel-dist.bak-1209`，新 dist 覆盖 `/data/builder/kernel-dist`，
   `sha256sum -c SHA256SUMS` 通过。
3. `OPENWSA_VARIANTS=user,userdebug` 跑 `tools/cloud/final-build.sh`（`--force-stage`
   会重跑 stage 与 preflight，`git apply --check` 在编译前校验补丁）。

## 10. 第五轮实跑（21:20，user 镜像 + 新驱动）：相机通了，分辨率改为可配

`user` 变体的镜像（`dist-user` 18:35，`target_files` 里 `V4L2loopback.ko` = `c8478263…`）
导出成 media 后，用户跑 `--camera-auto --logcat`，21:27 打开相机应用，结果：

```
ExtCamDevSsn: configureV4l2StreamLocked: V4L2 buffer size is 1228800
ExtCamDevSsn: configureV4l2StreamLocked: set mMaxLagNs to 266666666 ns, v4lBufferCount 4
ExtCamDevSsn: configureV4l2StreamLocked: start V4L2 streaming 640x480@30.000000fps
（75 次，0 次 DQBUF fails、0 次 V4L configuration failed）
```

用户实测**能出画面**，§8/§9 的驱动补丁确认生效。`1228800` 只是 `sizeimage`（生产者按
`w*h*4` 设）被 HAL 按 `kMaxBytesPerPixel=3` 钳到 `921600` 的告警，不影响取帧。

### 10.1 分辨率与比例：由生产者决定，不是 HAL 固定

对着源码把尺寸链路钉住：

1. `/dev/video10` 是 v4l2loopback。`vidioc_enum_framesizes()` 在格式**已协商**时返回
   `V4L2_FRMSIZE_TYPE_DISCRETE`，只有生产者 `VIDIOC_S_FMT` 的那一档；未协商时返回
   `CONTINUOUS`（stepwise）。
2. 外接摄像头 HAL 的 `getCandidateSupportedFormatsLocked()` **只处理 DISCRETE**，并且
   显式丢弃 `height > width` 的档位（`ExternalCameraDevice.cpp`）。`external_camera_config.xml`
   里没有 `SupportedSizes` 这种元素（解析器只认 `MaxJpegBufferSize`/`NumVideoBuffers`/
   `NumStillBuffers`/`FpsList`/`Depth16Supported`/`MinimumStreamSize`/`Orientation`）。
3. 于是客机相机应用能选的尺寸**就等于宿主 ffmpeg 推流尺寸**；§6.2 里“HAL 默认上报
   640×480/1280×720/1920×1080”的推断作废（那时没有 producer 协商格式，HAL 一档都没有）。
4. 竖屏（如 720x1280）不可行：HAL 在枚举阶段就把 `h > w` 丢掉，结果是一档都不报。

### 10.2 改动

| 文件 | 改动 |
|---|---|
| `crates/launcher/src/cli.rs` | `run` 新增 `--camera-auto-size WxH`（默认 `1280x720`）；`parse_camera_auto_size()` 校验横向（高 ≤ 宽）、偶数、160x120..4096x4096；帮助文本补一条 |
| `crates/launcher/src/vm/mod.rs` | `RunConfig.camera_auto_size: (u32, u32)`，默认 `(1280, 720)`；`auto_start_camera_stream()` 接收尺寸，注释改为“生产者尺寸 = 客机唯一可见尺寸”；未开 `--camera-auto` 的提示示例改成 `--size 1280x720` |
| `crates/launcher/src/vm/tray.rs` | `LauncherSettings.camera_auto_size`（默认 `"1280x720"`），load/save，`to_run_args()` 在 `--camera-auto` 后追加 `--camera-auto-size` |
| `crates/launcher/src/gui/pages.rs` | 「功能与性能开关」在勾选自动开启后显示「推流分辨率」下拉（640x480 / 1280x720 / 1920x1080）与一行说明 |
| `crates/launcher/src/cli.rs` | 测试 `camera_auto_size_defaults_to_720p_and_is_overridable`、`camera_auto_size_rejects_portrait_and_odd_sizes` |

`cargo test -p openwsa-launcher --lib` 164 通过、`cargo clippy --release --all-targets --
-D warnings` 干净、`cargo fmt --check` 无差异、`cargo build --release` 通过
（`openwsa.exe` 21:38）。

### 10.3 为什么默认 1280x720

- 宿主 `Integrated Camera` 原生就是 16:9，720p 不用 ffmpeg 缩放，画质与 CPU 都最省；
- 镜像 `external_camera_config.xml` 的 FpsList 给到 `1920x1080@30`，720p 与 1080p 都能跑 30fps；
- 客机屏是 720x1600（9:20），4:3 的 640x480 在预览里比例最别扭；16:9 加黑边的观感接近
  正常相机。想要更细可显式 `--camera-auto-size 1920x1080`，代价是客机 MJPEG 解码更重。

### 10.4 还剩什么

- 用户确认 1280x720 的实际观感，必要时再试 1920x1080；
- 滚轮手感复测（这一轮 `mouse.log` 只有两组右键 `button=2`，没有 wheel 事件，
  滚轮坐标修复仍待一次真实滚动确认）；
- `userdebug` 变体的封版构建仍在跑（21:39 时 `75% 40556/53528`），完成后按既有流程
  `fetch-dist.py` 回传，再用它重导一次 media 复验。

## 11. 第六轮：画面“变形拉伸”的根因是 ffmpeg 裸 scale

用户看到 640x480 那版画面是**拉伸变形**。查宿主采集链路，`camera.rs` 原来只有一条
`-vf scale=W:H`（无 `force_original_aspect_ratio`），是硬拉伸。而这台机器的
`Integrated Camera` 用 `ffmpeg -list_options true` 实测有六个档位：

```
800x800   1920x1080   1280x720   960x540   640x480   640x360   （全部 15..30fps，yuyv422/nv12）
```

dshow 不带 `-video_size` 时的默认档是 **800x800（1:1）**：

```
Stream #0:0: Video: rawvideo (YUY2), yuyv422, 800x800, 30 fps
```

于是 800x800 被 `scale=640:480` 压成 4:3——横向 ×0.8、纵向 ×0.6，人像整体被压扁，
就是客机里看到的变形。也解释了那一轮 `data.log` 每帧只有 ~7.9 KB。

### 11.1 修法（`crates/launcher/src/vm/camera.rs`）

1. `probe_capture_modes()`：开流前跑一次 `ffmpeg -list_options true -f dshow -i video=<设备>`，
   解析 `min s=WxH` 得到设备真实档位；
2. `pick_capture_mode()`：与目标尺寸**同宽高比**的档位里选最接近的，命中就用
   `-video_size` 采集（720p/1080p 在这台机器上都是原生档，完全不缩放）；没有同比例档位
   就不传 `-video_size`，退回驱动默认档；
3. 滤镜固定为
   `scale=W:H:force_original_aspect_ratio=decrease,pad=W:H:(ow-iw)/2:(oh-ih)/2:color=black`，
   任何输入模式都不会变形（比例不同时加黑边，而不是拉伸）。

宿主侧用同一条命令实跑 2 秒验证：输出 `mjpeg 1280x720`、1.2 MB / 2 s（约 40 KB 每帧）。

测试：`parse_capture_modes`、`capture_mode_follows_the_requested_aspect_ratio`（精确命中、
同比例最近档、方形目标命中 800x800、无同比例档返回 None）。`cargo test -p
openwsa-launcher --lib` **166 通过**、clippy/fmt 干净、`openwsa.exe` 21:49 重编。

### 11.2 还差一次客机实跑

`--camera-auto-size 1280x720` 跑一轮，确认画面不再变形；若观感上黑边太多，再试
`1920x1080`（同 16:9，只是更清晰）或 `960x960`（命中 800x800，画面在竖屏上更大）。

## 12. 提到 720p/1080p 就崩：外接摄像头 HAL 的两个毛病

720p 与 1080p 各跑两次都“崩”（相机应用连不上/立刻退出）。两份 logcat 给出了两个独立的
问题，都在 AOSP 外接摄像头 HAL 里，与驱动补丁无关。

### 12.1 720p：DQBUF 拿到未写入的 buffer，被 3 字节/像素的上限拦下

```
ExtCamDevSsn: V4L2 buffer size: 3686400, larger than maximum size: 2764800, clamping to 2764800
ExtCamDevSsn: dequeueV4l2FrameLocked: v4l2 buffer bytes used: 3686400 maximum 2764800
ExtCamDevSsn: processOneCaptureRequest: V4L2 deque frame failed!
Camera3-Device: Camera 110: sendRequestsBatch: Unable to submit capture request 0 ... (-38)
```

- v4l2loopback 对 MJPEG 的 `sizeimage = w*h*4`（`pix_format_set_size()` 用表里的 depth=32），
  HAL 的上限是 `kMaxBytesPerPixel(3) * w * h`，所以每次 `REQBUFS` 后 `init_buffers()`
  把 `bytesused` 置成 `sizeimage` 的那一批“还没被生产者写过”的 buffer，一旦被 DQBUF 出来
  就必然 `bytesused > max`，HAL 直接判失败并让整个 session 进入 error。
- 640x480 那几轮没撞上：每次 DQBUF 都拿到的是刚写过的帧；换到 720p 后第二次
  `configureStreams` 就撞上了。这解释了为什么 640x480 “能用”、720p 一起就崩。

### 12.2 1080p：HAL 每一帧都重配整条流

`grep configureV4l2StreamLocked` 在 16 秒里出现 **149 次**（640x480 那轮也有 75 次）。原因在
`setV4l2FpsLocked()`：v4l2loopback 的 `capture_param.capability` 没有
`V4L2_CAP_TIMEPERFRAME`（驱动 `init_capture_param()` 写死 `capability = 0`），函数返回
`-EINVAL` 却**没有记录 fps**，于是 `processCaptureRequest()` 里
`requestFpsMax != mV4l2StreamingFps`（30 != 0）对每个请求都成立，HAL 就
`STREAMOFF → S_FMT → REQBUFS → QBUF×4 → STREAMON` 重配一遍再取帧。1080p 单次重配更贵，
帧率掉到个位数，应用等不到帧就退出。

### 12.3 修法：补 AOSP HAL（不重编内核）

新增 `image/patches/hardware/interfaces/0001-camera-hal-producer-paced-fps-and-mjpeg-buffer.patch`
（`hardware/interfaces` 是真实 git 项目，`camera/device/default` 由
`camera.device-external-impl` 编进 `com.google.emulated.camera.provider.hal.v4l2` APEX）：

| 改动 | 效果 |
|---|---|
| `setV4l2FpsLocked()` 在不支持 TIMEPERFRAME 时仍 `mV4l2StreamingFps = fps` | 不再每帧重配流，REQBUFS 只在 configureStreams 时发生 |
| `kMaxBytesPerPixel` 3 → 4 | 未写入 buffer 的 `bytesused = sizeimage` 正好等于上限，不再被判失败 |

补丁在构建机 `/data/builder/openwsa-aosp17/hardware/interfaces` 上生成并
`git apply --check` 通过；`image/tests/test_image_scripts.py` 加
`test_camera_hal_stops_reconfiguring_the_stream_for_every_frame`（断言两条改动都在）。
`tools/cloud/build-image.sh` / `final-build.sh` 的 patched-projects 列表是从 patch 目录
推导的，`hardware/interfaces` 会被自动纳入复位列表，无需改脚本。

### 12.4 构建与下一步

2026-12-09 22:30 起 `build-image.sh --variant userdebug --kernel-dist /data/builder/kernel-dist`
（userdebug 的 `out/` 刚建过，增量只重编 HAL APEX 与镜像打包）。拿到新 dist 后
`prepare-whp.py` 重导 media，再跑：

```powershell
.\target\release\openwsa.exe run --log-dir D:\Workspace\openWSA\.m2\launch10 --camera-auto --logcat
```

判据：`configureV4l2StreamLocked` 每个 session 只出现一两次（不再每帧一次），无
`bytes used` / `deque frame failed`，`Camera 110` 持续出帧。

## 13. 夜间实跑（12-10 00:20–01:05）：HAL 补丁验证通过

userdebug 镜像（含 HAL 补丁，SHA256 `624da7b3…f4e9`）导出 media 后，夜里用管理员命令队列
自动跑了三轮（详见 `.m2\night-run.md`）：

| 尺寸 | start V4L2 streaming | configureV4l2StreamLocked | bytes used | deque frame failed | Camera 110 |
|---|---|---|---|---|---|
| 1280x720 | 1–2 | 3–6 | 0 | 0 | 10–15 行 |
| 1920x1080 | 2 | 6 | 0 | 0 | 19 行 |

对比 12-09 无补丁那两轮（640x480: 75 次；1920x1080: 149 次），两个毛病都消失；相机应用
`Ready for capture`、`updatePreviewTransform`、`onSurfaceTextureUpdated` 都出现了。
夜里房间没灯，宿主 MJPEG 帧只有 7.7 KB（720p）/15.8 KB（1080p），取景框是黑的，画质与
比例要白天确认。

### 13.1 夜间新发现的两个问题（待办）

1. **userdebug 下 `--camera-auto` 不执行**：`wait_for_boot()` 每 600 ms 往 ttyS0 写
   `getprop sys.boot_completed`，8250 输入无流控时写阻塞，启动后序列（DPI、相机、升级
   询问）全部停在原地。夜间用 `--no-boot-probe` + `openwsa camera stream` 绕过；正确修法
   是把 `send_boot_probe()` 改成非阻塞写（或只在串口 prompt 可读时写）。
2. **代理拉帧只有 15 fps**：`CameraStream.runHostPull` 的 `waitMs = max(20, 2000/fps)`，
   30fps 对应 66 ms。要真 30fps 得改成 `1000/fps`，并把新代理打进下一轮镜像。

### 13.2 截图方式修正

crosvm 由管理员进程启动后，普通进程既改不动 Z 序、CopyFromScreen 也只能拍到盖在上面的
窗口（前几轮截图全是 DSH 界面）。实测 `PrintWindow(hwnd, hdc, 2)` 能直接拿到客机画面且
不受遮挡；`tools\m2\capture-window.ps1` 已改为默认 PrintWindow、失败再回退抓屏。
`tools\m2\admin-queue.ps1` 是夜里用的管理员命令队列（用户开一个管理员 PowerShell 启动，
代理把 `*.queued` 脚本丢进去执行）。

## 14. 端到端确认（12-10 09:15，user 镜像）

最后一条带 `--camera-auto --logcat` 的实跑（`.m2\launch-app-check`）里：

- `Camera 110` 7 行、`start V4L2 streaming` **1** 次、`bytes used` / `deque frame failed` 均 **0**、
  无 `FATAL EXCEPTION` / `am_crash` / `Force finishing`；
- 窗口截图（`PrintWindow`）里是**真实取景画面**（09:15 的时钟 + 失焦的蓝色物体），
  用户当场确认“又好了”。

至此相机链路（宿主 ffmpeg → 管道 → 客机代理 → v4l2loopback → 外接摄像头 HAL → Camera2 →
应用预览）**端到端打通**。

### 14.1 仍待决定/待办

1. **默认分辨率**：720p（16:9，宿主原生档，约 15 fps）、1080p（更清晰，约 12 fps）、
   960x960（命中 800x800 档，竖屏观感更大）三选一，由用户看完实际画面定。
2. `userdebug` 镜像（`3c449da2…a500`）尚未回传；user 变体已带全部补丁。
3. 「相机应用点不开」的偶发现象（09:00 那次）：同一镜像 09:15 就正常，未复现出崩溃日志，
   暂记为偶发；下一次再遇到先抓 `logcat` 的 `ActivityManager: Start proc` 与 `am_crash`。
4. `openwsa camera stream --log-dir …` 这条 CLI 路径在 `--keep-running` 实例上会报
   「命令管道没有应答」（launcher 内部的 `--camera-auto` 路径正常）；待查桥接层是否只代理
   了部分 op。

## 15. 默认档位改为 960x960（12-10）

用户对比后选定 **960x960**：1:1 命中宿主摄像头的 800x800 原生档，在 9:20 竖屏上比 16:9
占的面积大（两侧黑边而不是上下黑边）。改动：

| 文件 | 改动 |
|---|---|
| `crates/launcher/src/vm/mod.rs` | `RunConfig::default().camera_auto_size = (960, 960)`，注释写明来由 |
| `crates/launcher/src/vm/tray.rs` | `LauncherSettings` 默认 `"960x960"` |
| `crates/launcher/src/gui/pages.rs` | 下拉选项改为 `960x960 / 1280x720 / 1920x1080 / 640x480`，空值兜底 960x960，说明文字重写 |
| `crates/launcher/src/cli.rs` | 帮助文本默认值；测试改名 `camera_auto_size_defaults_to_square_and_is_overridable` |

`cargo test -p openwsa-launcher --lib` 166 通过、clippy `-D warnings`、`fmt --check` 干净、
`openwsa.exe` 09:24 重编。

960x960 实跑（`--camera-auto-size 960x960`，user 镜像）：`start V4L2 streaming` 1 次、
`bytes used`/`deque frame failed` 0、`Camera 110` 枚举到，截图里是真实预览（人像与蓝色物体）。
宿主侧因 1:1 命中 800x800 档，ffmpeg 只做 800→960 的轻微放大。

### 15.1 userdebug 镜像回传

构建机上 `3c449da2…a500`（1,152,646,647 B）正在拉。cnjump 是 Tailscale DERP 中继，
连接 35–45 秒断一次、约 6 MB/min；`scp`/整块 `dd` 都会半路死。最终用「按字节续传」的小步
拉取（每轮 2 MiB，`dd iflag=skip_bytes,count_bytes`，断点从文件长度继续），稳定在
约 22 MB/min，预计 45–60 分钟。落盘 `.artifacts\image-userdebug-1210\`，完成后校验
`3c449da2…a500` 再导出 media。

## 14. 两处遗留问题的修复（12-10 01:30）

### 14.1 串口探测不再阻塞启动后序列

`crates/launcher/src/vm/console.rs`：`send_boot_probe()` 原来在 `wait_for_boot()` 的循环里
直接 `write_all()` 到 ttyS0 命名管道。8250 输入侧没有流控，客机忙时这条写会一直阻塞，
于是 `boot_metrics` 写不出来、DPI 与 `--camera-auto` 全都不执行（12-10 00:41 那轮）。

改成**独立写线程 + 长度 1 的队列**：`send_boot_probe()` 用 `try_send`，队列满（上一次探测
还没写出去）就丢掉这一轮、立即返回；写线程自己阻塞在 `write_all()` 上，与启动判定无关。
`join()` 里先 drop 发送端再等读线程。`clone_writer()`（`--console-script`）语义不变。

实测（userdebug 镜像、带 `--camera-auto`）：

```
boot_seconds=30.987 boot_source=serial      ← 确实走了串口回退
commands: queue 1 DISPLAY_DENSITY 320 / result 1 ok=true
commands: queue 2 CAMERA_STREAM_START 1280x720@30 mjpg source=host / result 2 ok=true
```

修复前同一路径 4 分钟都写不出 `boot-metrics.txt`。`cargo test -p openwsa-launcher --lib`
166 通过、clippy `-D warnings` 干净。

### 14.2 代理拉帧从 15 fps 提到目标帧率

`guest/agent/src/org/openwsa/agent/CameraStream.java`：`runHostPull()` 的
`waitMs = max(20, 2000/fps)` 让 30fps 只按 15Hz 拉帧（`data.log` 实测 720p 约 13fps、
1080p 约 12fps）。改成 `max(10, 1000/fps)`；`CAMERA_PULL` 的 `wait_ms` 只是最长等待，
有帧时立刻返回，1:1 拉不会空转。APK 重编（62054 B）并重新生成
`.artifacts/openwsa-agent-prebuilts`，已上传 `/data/builder/agent-prebuilts`
（`sha256sum -c` 通过）。

### 14.3 双变体封版

2026-12-10 01:36 起 `OPENWSA_VARIANTS=user,userdebug tools/cloud/final-build.sh`
（`--force-stage` 会重跑 stage/preflight，保证新 agent APK 与 HAL 补丁都进镜像）。
preflight 日志里 `Applied 1 patch(es) to hardware/interfaces`，即 HAL 补丁对两个变体都生效。

## 16. 默认档回到 1280x720；命令管道读加超时（12-10 中午）

### 16.1 960x960 的问题：相机应用反复重开会话

对比同一晚两轮干净运行：

| 镜像/尺寸 | Camera 110 打开 | closeCamera | cancelRequest | start V4L2 streaming |
|---|---|---|---|---|
| user 1280x720 | 2 | 2 | 0 | 1 |
| userdebug 960x960 | 11 | 45 | 5 | 7 |

logcat 的链路是「应用先 `disconnect`，再 `stopRepeating` → `clearStreamingRequest: Device
not initialized` → `-38`」——`-38` 是后果，真正在发生的是 1:1 的流让应用每秒重建一次预览
会话（`onCameraOpened` 16 次 / 50 秒）。用户决定默认回到 **1280x720**（16:9 铺满整宽），
960x960 保留为 `--camera-auto-size 960x960` 的可选项。

改动：`RunConfig::default()`、`LauncherSettings` 默认、GUI 下拉顺序与说明、`--camera-auto-size`
帮助文本、`openwsa camera stream` 自身默认尺寸，单测同步；`cargo test -p openwsa-launcher
--lib` 166 通过、clippy `-D warnings`、`fmt --check` 干净，`openwsa.exe` 12:43 重编。

### 16.2 真问题：`send_request` 的 `read_line` 没有超时

userdebug 上 `--camera-auto` 时好时坏：12:20 那轮 `commands.log` 有
`DISPLAY_DENSITY → CAMERA_STREAM_START → APP_LAUNCH`；12:34 那轮整段没有，
`boot-metrics.txt` 也不出现。原因在启动探测之后的 `query_status()`：`send_request()` 写完
`STATUS` 就 `read_line()`，而 Windows 命名管道的 `File::read` 是阻塞的、没有
`set_read_timeout`；客机代理还没接上命令管道时这里永久挂住，后面的 DPI 与相机都不执行。

修法（`crates/launcher/src/vm/commands.rs`）：写完后用 `PeekNamedPipe` 每 20 ms 轮询，
最多等 `COMMAND_REPLY_TIMEOUT = 10s`，超时返回错误；调用方本来都是「失败就跳过」。
`Cargo.toml` 为此加了 `Win32_System_Pipes` feature。

验证（userdebug，`--camera-auto`，默认档）：`commands.log` 三条全 ok
（`DISPLAY_DENSITY 320` / `CAMERA_STREAM_START 1280x720@30 mjpg source=host` / `APP_LAUNCH`），
`boot-metrics.txt` 正常出现；`Camera 110` 3 行、`start V4L2 streaming` 1 次、
`bytes used`/`deque frame failed` 0、`configureV4l2StreamLocked` 3 次，截图里是满宽预览。
