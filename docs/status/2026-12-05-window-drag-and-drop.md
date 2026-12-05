# 2026-12-05 窗口拖放端到端验收

单窗口拖放链路已通：从 Windows 资源管理器把文件拖到 crosvm 窗口，客机在 `Download` 下收到同名文件；`.apk` 走安装分支。结论是**链路本身没有缺代码**，问题出在 2D 验收用的 crosvm 二进制比补丁旧：2026-12-02 构建的 `.artifacts/crosvm-build/release/crosvm.exe` 不含 `0026`，窗口没有注册 `DragAcceptFiles`，拖放根本没有入口。

## 链路

| 环节 | 实现 |
|---|---|
| 宿主窗口 | `gpu_display_win` 在 `Surface::new` 里 `DragAcceptFiles`，`WM_DROPFILES` 经 `DragQueryFileW`/`DragFinish` 取出路径，向 `OPENWSA_IME_PIPE` 写 `{"type":"file_drop","scanout_id":0,"paths":[…]}`（[`0026`](../../vmm/crosvm/0026-windows-gpu-display-drop-and-activate.patch)） |
| 启动器 | [`bridge.rs`](../../crates/launcher/src/vm/bridge.rs) 的 `handle_display_bridge_line` 解析事件，`canonicalize` 后过滤非文件：普通文件 `stage_drop` 并入队 `FileReceive`，`.apk` 存进 `staged_apk` 并入队 `ApkInstall` |
| 传输 | 控制连接 `vsock-5000` 下发命令，数据连接 `vsock-5001` 分块读 `DROP_READ`/`APK_READ`（[ADR-0013](../adr/0013-file-sharing-vsock.md)） |
| 客机 | [`CommandRouter`](../../guest/agent/src/org/openwsa/agent/CommandRouter.java) 的 `FILE_RECEIVE` 写入 MediaStore 的 `Downloads`，`APK_INSTALL` 走 `PackageInstaller` 会话 |

## 根因与重建

三个二进制的差别只有构建时间与补丁集，镜像和客机代理都不需要改：

| 二进制 | 构建时间 | 大小 | `DragAcceptFiles` / `file_drop` |
|---|---|---:|---|
| `.artifacts/crosvm-build/release/crosvm.exe`（旧） | 2026-12-02 13:25 | 9,412,608 | 无 |
| `.artifacts/crosvm-gfx/release/crosvm.exe` | 2026-12-03 03:34 | 9,460,736 | 有，但这是 gfxstream 构建 |
| `.artifacts/crosvm-build/release/crosvm.exe`（重建） | 2026-12-05 02:15 | 9,447,936 | 有 |

从 `.artifacts/crosvm-src/crosvm`（全套补丁已应用的检出）重建。仓库根的 `.cargo/config.toml` 会把 crates-io 换成 `vendor/`，而 crosvm 的依赖（`anyhow` 等）不在里面，构建期间要临时把它改名，结束后改回来：

```text
Rename-Item .cargo\config.toml config.toml.off
```

```bat
call "C:\Program Files\Microsoft Visual Studio\18\Community\VC\Auxiliary\Build\vcvars64.bat"
set PATH=D:\Workspace\openWSA\tools\m0\cache\protoc\bin;%PATH%
cd /d D:\Workspace\openWSA\.artifacts\crosvm-src\crosvm
cargo build --release --features all-msvc64,whpx,stats,composite-disk --target-dir D:\Workspace\openWSA\.artifacts\crosvm-build
```

```text
Rename-Item .cargo\config.toml.off config.toml
```

重建耗时 1 分 46 秒（依赖已编过），产物里能查到 `DragAcceptFiles`、`file_drop`、`ime_commit` 三个字符串。

## 验收

镜像为第十一批（`.artifacts/whp-batch11`），WHP、`--gpu 2d`、`--keep-running`，2026-12-05 02:17–02:29 连续三组。宿主侧判据取 run 目录下的 `commands.log`，客机侧取 `agent.log` 与串口里的 `ls -l /sdcard/Download`。

| 用例 | 输入 | 宿主日志 | 客机结果 |
|---|---|---|---|
| 普通文件 | `drop-hello-022052.txt`（60 B） | `drop_file 1 drop_id=1 scanout=0 drop-hello-022052.txt 60 bytes`、`dispatch 1 FILE_RECEIVE`、`result 1 ok=true error=` | `info received dropped file: drop-hello-022052.txt (60 bytes)`；`Download` 下 `-rwxrwx--- … 60 2026-12-05 02:21 drop-hello-022052.txt` |
| 中文与空格 | `带 空格 的图-022551.png`（64 B） | `drop_file 1 drop_id=1 scanout=0 带 空格 的图-022551.png 64 bytes`，`result ok=true` | `received dropped file: 带 空格 的图-022551.png (64 bytes)` |
| APK | `openwsa-videotest.apk`（98,769 B） | `drop_apk 1 scanout=0 openwsa-videotest.apk 98769 bytes`、`dispatch 1 APK_INSTALL`、`result 1 ok=true error=` | `openwsa apps` 里 `org.openwsa.videotest  OpenWSA Video Test`（该包在早前验收中装过，本次为覆盖安装） |

普通文件那组的串口输出：

```text
console:/ $ ls -l /sdcard/Download | tail -8; echo DROP_LS_DONE
total 4
-rwxrwx--- 1 u0_a94 media_rw 60 2026-12-05 02:21 drop-hello-022052.txt
DROP_LS_DONE
```

## 复现

```powershell
target\release\openwsa.exe run --media .artifacts\whp-batch11 `
  --crosvm .artifacts\crosvm-build\release\crosvm.exe --gpu 2d --keep-running --logcat `
  --log-dir .artifacts\drop-e2e

# 另一个终端：用真实鼠标把文件从资源管理器拖到 crosvm 窗口
pwsh -File .work\drag-to-vm.ps1 -File <文件> -OutDir .artifacts\drop-e2e\drag
```

`drag-to-vm.ps1` 用 UIA 找到资源管理器里的文件项，把两个窗口并排、都置顶，再发 `mouse_event` 完成拖拽；拖拽前会校验源点和落点下确实是目标窗口。做自动化时这一步必须做：2026-12-05 有一次任务管理器盖住了窗口中部，鼠标落在任务管理器上，拖拽没有发生，日志里自然什么都没有。手工验收时只要窗口可见就行。

## 没有覆盖

- **多窗口模式**（`--window-mode multi`）的每应用窗口原先没有 `DragAcceptFiles`；2026-12-05 已补：
  `crates/launcher/src/vm/window.rs` 注册拖放并在 `WM_DROPFILES` 里取路径，`WindowHost` 队列由
  `EVENT_POLL` 线程接入同一个 `FileReceive`/`ApkInstall` 流程，b12 上已实测
  `drop_file … window=1` 与客机 `received dropped file`（见[窗口鼠标输入记录](2026-12-05-app-window-mouse-input.md)）。
- **拖出**（客机 → 宿主）没有实现，`0026` 只处理宿主 → 客机。
- 拖入后只落 `Download`，没有通知或“用应用打开”；是否需要提示尚未定。
- 拖入文件夹会被忽略（`bridge.rs` 只接受 `is_file`）。
