# 多窗口最小闭环：代码落地与本地验证（2026-12-04）

本文记录会话 3 里“多窗口最小闭环”这一项的代码落点、协议取舍与本地验证结果。目标仍是
[ADR-0022](../adr/0022-per-app-window-frame-transport.md) 定下的最小范围：单窗口模式一行不改，
多窗口模式只做一个额外应用窗口。本文之后，下一轮实例时间只用于 stage、preflight、全量构建与
开机验收，不再承担写代码的时间。

## 1. 代码落点

| 层 | 文件 | 内容 |
|---|---|---|
| 宿主窗口 | `crates/launcher/src/vm/window.rs`（新增） | Win32 窗口线程、DIBSection 贴图、输入事件队列、缩放去抖、建显 20 s / 首帧 30 s 回退 |
| 宿主桥接 | `crates/launcher/src/vm/bridge.rs` | `BridgeEnv.windows`、`EVENT_POLL`、数据通道 `FRAME_POLL`、`CMD_RESULT` 里的 `window_id`/`display_id`、`WINDOW_*` 命令 |
| 命令入口 | `crates/launcher/src/vm/commands.rs` | `APP_LAUNCH` 带 `window:true` 时建宿主窗口并排 `WINDOW_CREATE` |
| CLI | `crates/launcher/src/cli.rs`、`vm/apps.rs`、`vm/mod.rs` | `run --window-mode single\|multi`、`launch --window` |
| 客机会话 | `guest/agent/src/org/openwsa/agent/WindowHost.java`（新增） | 会话表、`WINDOW_*` 执行、`EVENT_POLL` 分发 |
| 客机显示 | `guest/agent/src/org/openwsa/agent/WindowSession.java`（新增） | 可信虚拟显示、`ImageReader`、脏区合并、帧泵线程 |
| 客机输入 | `guest/agent/src/org/openwsa/agent/InputInjector.java`（新增） | 反射调用 `injectInputEvent` 与 `setDisplayId` |
| 客机接线 | `AgentService.java`、`CommandRouter.java`、`DataClient.java`、`Agent.java` | 事件长轮询线程、`CMD_RESULT` 回带窗口字段、`FRAME_POLL` 请求 |
| 权限 | `AndroidManifest.xml`、`integration/privapp-permissions-openwsa-agent.xml` | `ADD_TRUSTED_DISPLAY`、`INJECT_EVENTS` |
| SELinux | `integration/sepolicy/openwsa_agent.te` | `display_service`／`input_service` 查找与 `gpu_device` 的显式规则及说明 |

协议正文同步到了[客机代理协议 3.1](../design/guest-agent.md)，实现以那一节为准。

顺带修正了一处与单窗口语义相反的行为：`openwsa launch <包名>` 不带 `--window`/`--display` 时，
现在落在 `Display 0` 的主窗口。此前 `APP_LAUNCH` 走 `resolve_display` 自动热插一路 scanout，
正是第五批“黑窗 + 两条状态栏”的那条路径，也与“单窗口模式打开主窗口”的验收条目冲突。自动
add-display 的逻辑随 `resolve_display` 一起删除；`openwsa display add` 仍作为兼容入口保留。

## 2. 协议取舍

### 2.1 帧由客机推，头与载荷放在 `FRAME_POLL` 请求里

数据通道的连接方向是客机发起，宿主不能反向发请求。因此帧不能做成“宿主索要、客机在应答里给”；
实现把帧头与载荷直接放进 `FRAME_POLL` 请求，宿主只回 `{"ok":true,"accepted":bool}`。这与
`FS_WRITE` 的“头 + 载荷 → 应答”形状相同，也复用了数据通道现有的读帧逻辑。

早先协议表把 `FRAME_POLL` 的应答写成带 `bytes` 与载荷，方向上是矛盾的；本次按可实现的方向改写。
背压由 `accepted:false` 表达：窗口不存在、参数非法或宿主未接收时，客机丢掉这一帧、等下一帧，
不重发旧帧。`seq` 仍单调递增，宿主丢掉序号不增的帧。

### 2.2 虚拟显示用私有 + 可信 + 独占内容

`VirtualDisplayConfig` 的标志取 `TRUSTED | SUPPORTS_TOUCH | OWN_CONTENT_ONLY | OWN_FOCUS |
STEAL_TOP_FOCUS_DISABLED`（`1<<10 | 1<<6 | 1<<3 | 1<<14 | 1<<16`），不设 `PUBLIC`。原因是 `PUBLIC`
会在 `DisplayManagerService.createVirtualDisplayInternal` 里被改写成 `AUTO_MIRROR`，随后要求
`CAPTURE_VIDEO_OUTPUT` 或 MediaProjection token；`OWN_CONTENT_ONLY` 正好避开镜像分支，也让显示
只显示起在上面的应用。`OWN_FOCUS` 让这块屏在触摸主屏时仍保留自己的焦点与触摸模式，
`STEAL_TOP_FOCUS_DISABLED` 让它只接收带 `display_id` 的定向事件、不抢主屏的 top focus；两者都
要求 `TRUSTED`，在 `VirtualDisplayAdapter` 里会写进 `DisplayDeviceInfo`。

显示因此是私有的，owner 是代理 uid。`ActivityTaskSupervisor.isCallerAllowedToLaunchOnDisplay` 对私有
显示先看 `INTERNAL_SYSTEM_WINDOW`，代理清单里已有该权限，所以 `ActivityOptions.setLaunchDisplayId`
不会被拒绝；这条路径不依赖 `canHostTasks`。

### 2.3 两项权限与隐藏 API

`INJECT_EVENTS` 的保护级是 `signature`，`ADD_TRUSTED_DISPLAY` 是 `signature|role`，平台签名的代理
直接满足签名条件；privapp 白名单仍列出两者，把依赖写进产物。`InputManager.injectInputEvent` 与
`InputEvent.setDisplayId` 不在公开 SDK 里，用反射调用；平台签名应用在
`ApplicationInfo.isAllowedToUseHiddenApis()` 里被放行，所以不受非 SDK 接口限制。这两点只在镜像里
的平台签名包上成立，本地 debug 签名 APK 不能用来验证多窗口。

### 2.4 输入走 `EVENT_POLL`，没有单独的 `WINDOW_INPUT` 命令

ADR-0022 的影响面里列过 `WINDOW_INPUT`；[客机代理协议 3.1](../design/guest-agent.md) 把它落成了
客机发起的 `EVENT_POLL` 长轮询。宿主命令走 `CMD_POLL` 的 250 ms 节奏，输入要等一个轮询周期才能
到客机，鼠标拖动会明显发涩；`EVENT_POLL` 由客机在独立控制连接上等 20 ms，宿主一有事件立即应答，
既有“客机发起连接”的传输模型不变。`WINDOW_CREATE` / `WINDOW_RESIZE` / `WINDOW_CLOSE` 仍是宿主
命令，`WINDOW_INPUT` 不再单独实现。

### 2.5 回退判据：建显 20 s、首帧 30 s（从启动成功起算）

静态画面本来就不产帧，5 s 无帧会把“应用启动慢”和“帧流坏了”混在一起。实现只在“`APP_LAUNCH`
成功之后一直没有收到过首帧”时回退，容忍 30 s；收到过首帧的窗口不再因空闲被回退。另有两条有界
兜底：建显命令 20 s 没有任何回结果（客机代理没起来或回包丢了）、显示建好但启动命令 60 s 没有
回结果。回退动作是先停应用、再关宿主窗口，把应用起回 `Display 0`，并写 `windows.log`。

### 2.6 审查后修掉的四处（本地已完成，待镜像验）

多窗口代码提交后按 ADR-0022 做了一遍独立审查，改了四处会在开机验收里直接暴露的问题：

1. **建显失败与 resize 失败分开**：`WINDOW_RESIZE` 的失败结果也带 `window_id`，此前一律按建显
   失败处理，拖动窗口失败一次就会关窗并把应用踢回 `Display 0`。现在只有建显尚未成功时才回退。
2. **关窗顺序**：改成先 `APP_STOP` 再 `WINDOW_CLOSE`；反过来的话显示一移除，任务先被系统挪回
   `Display 0`，主窗口会闪一下那个应用再被 force-stop。
3. **超限帧不再断连接**：`FRAME_POLL` 的 `bytes` 超过上限时，此前直接结束数据连接（相机拉流与
   文件传输一起断），现在把载荷读掉并回 `accepted:false`，与背压同一条路径。
4. **滚轮先发 hover**：`InputDispatcher` 把滚轮投给光标下的窗口，这块显示上没有 hover 位置时会
   丢弃 `ACTION_SCROLL`；`InputInjector.wheel` 先发一条 `ACTION_HOVER_MOVE`（工具类型鼠标）再发
   滚轮。另外 `WINDOW_CREATE` 的结果带 `input_ok`，注入不可用时宿主在 `windows.log` 记一行。

## 3. 本地验证

| 项 | 结果 |
|---|---|
| `cargo test --workspace` | 85 passed（新增窗口/事件/帧头/命令路径/回退/失败 resize 单测） |
| `cargo clippy --workspace --all-targets -- -D warnings` | 通过 |
| `cargo fmt --all -- --check` | 通过 |
| `pwsh guest/agent/build-agent.ps1` | 通过，产物 `guest/agent/build/openwsa-agent.apk`（53,862 字节） |
| APK badging | `native-code: 'x86_64'`，含 `ADD_TRUSTED_DISPLAY`、`INJECT_EVENTS` |
| dex 字符串表 | 含 `WindowHost`、`WindowSession`、`InputInjector`、`EVENT_POLL`、`FRAME_POLL`、`WINDOW_CREATE`、`input_ok` |

本地不能验证的部分：可信虚拟显示是否真的建出来、`ADD_TRUSTED_DISPLAY`/`INJECT_EVENTS` 是否被
授予、隐藏 API 反射是否被放行、输入是否真的落到虚拟显示、`ImageReader` 是否持续产帧、与
gfxstream 主窗口是否互不干扰。这些都要在镜像里开机验证。

## 4. 下一轮验收步骤

1. **预检**：`image/aosp17.sh preflight --soong`，重点看 `m system_ext_sepolicy.cil` 是否接受
   `display_service`/`input_service`/`gpu_device` 三条规则，以及 privapp 白名单是否通过
   `ro.control_privapp_permissions` 校验。预检失败就地改，不要进全量。
2. **开机**：单窗口启动，确认 `STATUS_REPORT` 正常、`dmesg` 无 `avc: denied` 涉及
   `org.openwsa.agent` 的新条目。
3. **多窗口**：`openwsa run --window-mode multi --keep-running ...`，再
   `openwsa launch com.android.settings --window`。检查 `windows.log` 的
   `create` → `attached display=N` → `launch` 三行，`dumpsys display` 里能看到一块
   `FLAG_TRUSTED` 的私有虚拟显示，宿主出现一个显示 Settings 画面的窗口。
4. **输入**：在窗口里点设置项、滚动列表；用键盘在搜索框里试字母、回车、退格。若按键没有上屏，
   先看 `logcat` 里 `injectInputEvent returned false`，再查 `INJECT_EVENTS` 的实际授予。
5. **缩放与关闭**：拖动窗口边缘，确认 drag 过程中不重建显示、停手 150 ms 后出现
   `window N resize`，画面按新尺寸重绘；关窗后 `dumpsys display` 里该显示消失，应用回到
   `Display 0`。
6. **回退路径**：单测覆盖了“建显失败”与“关窗”；镜像里可以临时把 `ADD_TRUSTED_DISPLAY` 从白名单
   去掉重建一次，确认 `error=trusted_display_denied`、宿主关窗并把应用起回 `Display 0`。这一条
   只做一次，避免为单个行为重开一轮。
7. **单窗口回归**：`openwsa run`（默认）下 `openwsa launch <包名>` 仍走 gfxstream 主窗口，
   GPU 与空闲指标不受多窗口代码影响。

## 5. 已知限制

- 只按一个应用窗口验收；宿主支持多个窗口（上限由命令队列与窗口数决定），但没有并发实测。
- 应用窗口固定 480×800 @ 240 dpi，DPI 不随窗口或主屏联动；缩放只改分辨率。
- 帧路径是 `ImageReader` 读回 + 宿主 BGRA 转换，未走共享缓冲；与 M7 的
  `VK_KHR_external_memory_win32` + DXGI 评估合流是阶段二的事。
- 数据通道是单连接串行：相机拉流、文件传输与窗口帧共用一条连接，三者同时忙时帧时延会上升。
- 输入事件是 20 ms 长轮询，端到端比 gfxstream 直上屏多一跳；没有做事件合并。
- 只映射基础键（字母、数字、回车、退格、方向、翻页、Esc、Delete）。非文本键（方向、回车、
  退格）可直接用；字母数字是否进得了输入框取决于当前 IME 是否消费硬件键，文本输入仍走既有
  `IME_POLL` 路径，没有为多窗口做每窗口输入法。
- 应用被 `force-stop` 时宿主窗口不会自动关闭，需要用户关窗或 `openwsa kill`。
