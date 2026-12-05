# 宿主侧摄像头连续帧（`CAMERA_PULL`）实现与验收（2026-12-06）

[M6 记录](../../docs/roadmap.md)里挂了很久的一项：客机连续视频流（`source=host`）的帧源一直由客机侧拉、宿主侧没实现——数据通道收到 `CAMERA_PULL` 只回 `unknown_data_op`，客机据此结束流。[镜像接口](../design/image-interface.md) 的"未实现项"表里也记着这一条。这次把宿主侧补完并用 b13 冻结镜像做了端到端验收。

## 一、实现

| 位置 | 内容 |
|---|---|
| `crates/launcher/src/vm/camera.rs` | 连续帧源 `CameraStreamHandle`：`start_camera_stream()` 起 `ffmpeg -f dshow -i video=<设备> -vf scale=W:H -pix_fmt yuyv422 -f rawvideo pipe:1`，后台线程按 `W*H*2` 切帧、只保留最新一帧；`pull(after_seq, wait_ms)` 取"比客机 seq 新"的帧（取走式，不重发、不补帧）；`wait_first_frame(3s)` 给 CLI 做启动校验；采集结束错误带 ffmpeg stderr 尾巴 |
| `crates/launcher/src/vm/bridge.rs` | `BridgeEnv` 增加 `camera_stream: Mutex<Option<CameraStreamHandle>>`；数据通道新增 `CAMERA_PULL` 分支（`{ok,bytes,seq}` + YUYV 载荷 / `bytes:0` / `camera_not_started` / 采集中断）；`HostCommand` 新增 `CAMERA_STREAM_START`/`CAMERA_STREAM_STOP` 并序列化 |
| `crates/launcher/src/vm/commands.rs` | 命令管道新增 `CAMERA_STREAM_START/STOP`：先启动/停止宿主采集（拿到首帧才回 ok），再把 `CAMERA_STREAM_START/STOP` 入队给客机代理 |
| `crates/launcher/src/vm/mod.rs`、`cli.rs` | `openwsa camera stream [--device 名字] [--size WxH] [--fps N] [--format yuyv] [--source host|test]` 与 `openwsa camera stop`，经 `--log-dir` 找到运行中实例的命令管道 |

协议语义（与客机冻结的 `CameraStream.java:128-173` 对齐）：

- `CAMERA_PULL` 的 `seq` 是客机已写入的最新序号；宿主只交付更新的帧，帧被取走后同一帧不会再发。客机慢时直接跳到最新帧，不补帧。
- `yuyv` 载荷长度恒为 `width*height*2`（`scale` 滤镜保证输出尺寸，与 dshow 原生分辨率无关）；`host` 源目前只产出 YUYV，请求 `mjpg` 会明确报 `host_source_requires_yuyv`。
- `source=test` 不启动宿主采集，只把命令转发给客机（客机自己生成色条）。
- `CAMERA_STREAM_STOP` / `openwsa camera stop` 停采集与客机流；之后 `CAMERA_PULL` 回 `camera_not_started`。
- `<run_dir>/data.log` 只在首条和每 300 次拉流/每 150 帧记一行（`camera pulls=…` / `camera frames=… bytes=614400`），热路径不刷日志。

## 二、本地验证

- `vm::camera`：假帧源验证"只交付比 seq 新的帧、慢消费者跳到最新帧、采集端断开报错带 stderr"；真实摄像头用例（本机 `Integrated Camera`）采集 320×240 YUYV 并校验帧长。
- `vm::commands`：`source=test` 只入队不启动采集；`mjpg`/非法 source 在入队前报错；`CAMERA_STREAM_STOP` 可重复调用。
- `cli`：`camera stream` 的 `--device/--size/--fps/--format/--source` 解析与默认值（1280×720@30、yuyv、host）。
- `cargo test` **127 项通过**，`cargo clippy --all-targets -D warnings`、`cargo fmt --check` 全绿。

## 三、WHP 端到端验收（b13 冻结镜像）

脚本：`.work/verify-camera/60-run-camera-e2e.ps1 -Tag camera-host2`。流程：启动 b13（`--no-boot-probe`，串口让给 `console.py`）→ 代理起来后 `openwsa camera stream --size 640x480 --fps 15` → `openwsa launch com.android.camera2` → 流运行期间串口做 `ls -l /dev/video10` 与 `dumpsys media.camera` → `openwsa camera stop`。

结果（`.artifacts/accept-camera-host2`）：

| 判据 | 结果 |
|---|---|
| 客机流启动/停止 | **通过**。`agent.log`：`camera stream started 640x480@15 yuyv source=host` / `camera stream stopped` |
| 宿主交付帧 | **通过**。`data.log` 每 150 帧一行：`camera frames=1200 seq=1216 bytes=614400`，614400 = 640×480×2；拉流期间 `seq` 持续递增，说明客机确实在写帧（写失败会抛异常、拉流线程退出） |
| 客机节点 | **通过**。`/dev/video10` = `crw-rw-rw- system camera`（b13 镜像的 DAC 修复生效） |
| 采集失败计数 | **0**。`data.log` 无 `camera_not_started`/采集中断；客机日志无 `camera pull failing` |

## 四、还剩镜像侧一件事：Camera2 应用看不到 `/dev/video10`

验收同时暴露了一个**与宿主无关的镜像缺口**：b13 启动时 `apexd-bootstrap` 跳过了外接摄像头 provider 的 APEX：

```text
apexd-bootstrap: Found pre-installed APEX /vendor/apex/com.google.emulated.camera.provider.hal.v4l2.apex
apexd-bootstrap: Skipping APEX at path .../com.google.emulated.camera.provider.hal.v4l2.apex
                 because it does not match expected multi-install APEX properties
```

因此只有 Cuttlefish 的内置 emulated provider 在跑（camera id 0/1/2），`dumpsys media.camera` 里没有 `video10`/`external` 条目；`com.android.camera2` 打开的是内置模拟摄像头，看不到我们写进 loopback 节点的帧。同一个 multi-install 机制还跳过了 gatekeeper/hwcomposer/keymint 的几个 `*_cf_*` APEX——这是这套 WHP 桌面产品没有触发 multi-install 激活的共性问题。

宿主侧能力已完整（帧确实进了 `/dev/video10`，见上表）。要在 Camera2 应用里真正看到画面，需要下一轮镜像：

1. 让 `com.google.emulated.camera.provider.hal.v4l2.apex` 作为 multi-install APEX 被激活（对照 Cuttlefish 的 `multi_install` 产品配置/属性），或把 v4l2 外部摄像头 provider 直接放进 vendor；
2. 激活后重跑同一脚本：`dumpsys media.camera` 应列出 external/video10，`com.android.camera2` 应能切到外接摄像头看到宿主摄像头画面（协议与宿主侧不用再动）。

## 五、复现与产物

```powershell
cargo build --offline --release
pwsh .work/verify-camera/60-run-camera-e2e.ps1 -Tag camera-host2
# 手工交互式：openwsa run --keep-running ... 后
openwsa camera stream --size 1280x720 --fps 15 --log-dir <run 根目录>
openwsa camera stop --log-dir <run 根目录>
```

证据目录：`.artifacts/accept-camera-host2/`（`agent.log`、`data.log`、`logcat.log`、`console.log`）；脚本不入库（`.work/`）。
