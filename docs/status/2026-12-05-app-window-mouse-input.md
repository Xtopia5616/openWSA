# 窗口鼠标输入：应用窗口与单窗口主显示（2026-12-05）

多窗口模式的应用窗口此前只把左键当触摸、滚轮当竖向滚动，右键/中键完全没有接。这一轮把
`EVENT_POLL` 的 `pointer`/`wheel` 事件补齐，让宿主窗口能把左/右/中/侧键、竖向/横向滚动与
悬停位置按 Android 的输入语义送进客机；单窗口的 `Display 0` 则走 crosvm 窗口 → 客机代理的
绝对坐标注入，保留原有 virtio 触摸。

## 1. 原来的问题

| 现象 | 根因 |
|---|---|
| 右键没有反应 | `window.rs` 只处理 `WM_LBUTTONDOWN/UP` 与 `WM_MOUSEWHEEL`；`WM_RBUTTON*` 落到 `DefWindowProc`，代理端的 `InputInjector` 也把所有按键都当触摸 |
| 滚轮方向相反 | `InputInjector.wheel` 把 Windows 的 delta 取反后写进 `AXIS_VSCROLL`；Windows 正 delta 是向上，Android 的 `AXIS_VSCROLL` 正方向也是向上 |
| 高精度滚轮丢步、横向滚轮无效 | 宿主直接下发原始 delta，没有按 120 累计；`WM_MOUSEHWHEEL` 没处理 |
| 右键/滚轮落点可能是旧位置 | 未按键的鼠标移动没有同步给客机，`InputDispatcher` 的 hover 窗口停在最后一次点击处 |

## 2. 改动

- 宿主 `crates/launcher/src/vm/window.rs`
  - 按键状态改成一个 `BUTTON_*` 位掩码，处理左/右/中/侧键（`WM_XBUTTON*` 映射到后退/前进），
    任一键按下时 `SetCapture`、全部松开才 `ReleaseCapture`。
  - 未按键的 `WM_MOUSEMOVE` 下发 `hover`（8 ms 合并，只保留最新位置）；有键按住时下发
    `move`，由 `buttons` 区分触摸拖动与鼠标拖动。
  - `WM_MOUSEWHEEL` / `WM_MOUSEHWHEEL` 按 120 一格累计，高精度滚轮的小增量不再丢失；
    `wheel` 事件带 `axis`（`y`/`x`）。
- 客机 `guest/agent/src/org/openwsa/agent/InputInjector.java`
  - 左键仍走 `SOURCE_TOUCHSCREEN`；右键/中键/侧键走 `SOURCE_MOUSE`，顺序与 scrcpy 一致：
    第一个键按下先发 `ACTION_DOWN`，每个按下发 `ACTION_BUTTON_PRESS`，每个松开发
    `ACTION_BUTTON_RELEASE`，最后一个键松开再发 `ACTION_UP`；`actionButton` 用反射
    `MotionEvent.setActionButton` 写入。
  - 滚轮不再取反，按 `AXIS_VSCROLL` / `AXIS_HSCROLL` 注入，先补一条 hover 把光标放到滚动位置。
- 协议 `docs/design/guest-agent.md` 3.1 节补充 `hover`、`button`/`buttons`、`axis` 与右键语义。

## 3. 单窗口 `Display 0`：crosvm 窗口 → 客机代理的绝对坐标注入

默认 `openwsa run` 的主显示属于 crosvm，窗口只挂了 virtio multi-touch。这一轮走“绝对坐标注入”，
不切 crosvm 的相对鼠标模式，也不捕获宿主光标：

- crosvm（`0030-windows-gpu-display-mouse-bridge.patch`）在 `gpu_display_win` 的
  `MouseInputManager` 里记录最近一次客户区坐标；右键/中键按下与滚轮用现有的
  `to_guest_point()` 换成客机像素坐标，写成 JSON 行发到 `OPENWSA_MOUSE_PIPE`。
  只在 `MouseMode::Touchscreen` 且设置了该环境变量时发送；左键不转发，继续走 virtio 触摸。
- 启动器（`mod.rs` / `bridge.rs`）只在单窗口模式创建 `\\.\pipe\openwsa-mouse-<run_id>`，
  把它作为 `OPENWSA_MOUSE_PIPE` 传给 crosvm；管道读取线程把 `mouse_button`/`mouse_wheel`
  转成 `window_id=0` 的 `EVENT_POLL` 事件，存进 `BridgeState` 的 `display0_events`。
  `EVENT_POLL` 在 `display0_input` 打开时与窗口事件一起下发，并保持 20 ms 长轮询。
- 启动时先排一条 `{"window_id":0,"kind":"input_ready"}`；客机代理收到后把事件线程从
  500 ms 空闲节奏切到 20 ms 长轮询，`window_id=0` 的事件直接注入 `Display 0`，不查
  `WindowSession`。
- 已知边界：横向滚轮暂未从 crosvm 窗口转发；右键是否有可见效果仍取决于应用；单窗口模式才启用
  这条路径（多窗口应用窗口仍走各自的虚拟显示注入）。

## 4. 多窗口补齐项

- **拖放（已补）**：应用窗口创建后调用 `DragAcceptFiles`，`WM_DROPFILES` 在窗口线程里用
  `DragQueryFileW`/`DragFinish` 取出路径，排进 `WindowHost` 的 drops 队列；控制通道的
  `EVENT_POLL` 线程取走并复用主窗口那条链路（`.apk` 走 `ApkInstall`，其余 `FileReceive`
  写入客机 `Download`）。b12 镜像上实测：向应用窗口投递 `drop-test.txt` 后
  `commands.log` 出现 `drop_file 4 drop_id=1 window=1 …`，客机 `agent.log` 出现
  `received dropped file: drop-test.txt`。
- **输入法（仍是缺口）**：应用窗口没有处理 `WM_IME_COMPOSITION`/`WM_IME_CHAR`，宿主输入法
  最终上屏串还没有接到 `IME_POLL`；更麻烦的是 Android 的 IME 默认绑在主显示，虚拟显示要
  单独启用本地 IME（`DisplayImePolicy.LOCAL` 之类），这需要改 `WindowSession` 的虚拟显示
  配置并在镜像里验证，不能像按键那样直接注入。
- **光标**：应用窗口的 `hover` 已按 8 ms 合并持续下发，宿主 Windows 光标本身就在窗口上，
  位置可见；客机虚拟显示不额外绘制指针，但点击/滚动/右键的落点是准的。
- **焦点**：点击应用窗口会把触摸事件定向到该虚拟显示，Android 在显示内聚焦被点的窗口；
  按键/滚轮都带 `display_id`，不需要额外的“窗口激活”命令。真要做跨显示的前台切换，得先
  在客机侧补 `WINDOW_FOCUS` 语义。
- **捕获丢失（已补）**：`WM_CAPTURECHANGED` 时把仍按住的键逐个补 `up`，避免 Alt+Tab 抢走
  捕获后客机停在“键一直按着”的状态。

## 5. 验证与边界

- `cargo test --workspace`：116 通过（`Display 0` 鼠标事件、crosvm 标记探测、应用窗口拖放暂存）。
- `cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check` 通过。
- `pwsh guest/agent/build-agent.ps1` 通过，产物 `guest/agent/build/openwsa-agent.apk`。
- crosvm 已按 `0030` 重新构建（见 `vmm/crosvm/README.md` 的重建要求）；只有带该补丁的
  `crosvm.exe` 才会写鼠标管道。启动器按二进制里的 `OPENWSA_MOUSE_PIPE` 标记判断支持与否，
  旧二进制不会让客机白白以 20 ms 节奏长轮询，只打印一行提示。
- 宿主侧在参考机上用 b12 镜像实跑过一次单窗口：在 crosvm 窗口里右键与滚动后，
  `run-*/mouse.log` 出现 `button=2 down=true x=432 y=800` 与 `wheel delta=120 x=432 y=800`，
  坐标是客机像素、滚轮向上为正，说明 crosvm → 启动器这一段通了。
- 多窗口拖放也在 b12 上实测通过（`--window-mode multi` + `launch com.android.settings --window`）：
  向应用窗口投递一个 23 字节的 `drop-test.txt`，宿主 `commands.log` 记
  `drop_file … window=1`，客机 `agent.log` 记 `received dropped file`。
- 端到端注入仍未验：代理 APK 是镜像的一部分，b12 里仍是旧代理（它没有 `window_id=0` 的注入
  分支，也不认识 `input_ready`），所以 b12 上右键/滚动仍不会有画面效果；要等下一批镜像
  （或把平台签名的新代理临时装进客机）才能实测 `ACTION_BUTTON_PRESS` 菜单与滚动方向。
