# 客机 Camera2 看见宿主摄像头：provider 侧的两个硬条件（2026-12-06）

[上一份记录](2026-12-06-camera-camera-pull-host.md) 的结论是"宿主帧已经进了 `/dev/video10`，只差下一轮镜像把 v4l2 外部摄像头 provider 放进 vendor"。这次沿着那条线查到底，结论要改三处：**provider 本来就在 vendor 里（是 APEX 的另一个变体，被 multi-install 选择属性挡掉）；把它激活还不够——这个 provider 只认 MJPEG，而且必须在有生产者之后重新枚举。** 宿主侧因此补了 MJPEG 输出（`camera stream --format mjpg`），b13 冻结镜像上已经枚举出 `device@1.1/external/110` 并由 `com.android.camera2` 打开（`CameraService::connect … camera ID 110`）。

## 一、证据链（b13，WHP，`--gpu 2d`）

### 1.1 APEX：不是"缺文件"，是 multi-install 选择属性选错了变体

`/vendor/apex` 里同时有 `com.google.emulated.camera.provider.hal.apex`（内置模拟）与 `com.google.emulated.camera.provider.hal.v4l2.apex`（V4L2 外接）。两者**包名相同**，由 bootconfig 的 APEX-select 属性二选一：

```text
androidboot.vendor.apex.com.google.emulated.camera.provider.hal = com.google.emulated.camera.provider.hal
```

`ApexFileRepository::StorePreInstalledApex`（`apex_file_repository.cpp:81-123`）拿这个值比文件名，`.v4l2.apex` 不匹配就跳过——这就是 `apexd-bootstrap: Skipping APEX … does not match expected multi-install APEX properties`。把值改成 `com.google.emulated.camera.provider.hal.v4l2` 后：

```text
apexd: Found "/apex/com.google.emulated.camera.provider.hal@1" backed by file /vendor/apex/com.google.emulated.camera.provider.hal.v4l2.apex
init : starting service 'vendor.camera.provider-ext'...
```

代价：同一包名只能选一个，内置模拟 provider（camera id 0/1/2）随之消失。

### 1.2 枚举时机：provider 只启动时扫一次，`exclusive_caps=1` 让它扫不到

provider 起来时（开机约 10 s）节点还没有生产者，`VIDIOC_QUERYCAP` 不报 `V4L2_CAP_VIDEO_CAPTURE`：

```text
ExtCamPrvdr: deviceAdded device /dev/video10 does not support VIDEO_CAPTURE
CameraProviderManager: Camera provider …/external/0 ready with 0 camera devices
```

它只在 `/dev` 的 inotify `IN_CREATE|IN_DELETE` 时重扫（`ExternalCameraProviderImpl_2_7.cpp` 的 `HotplugThread`）；节点在模块加载时就已存在，之后开流不会再触发事件。所以**先开流、再重启该服务**才会重新扫描：

```text
su 0 setprop ctl.restart vendor.camera.provider-ext
```

（服务名不是常见的 `vendor.camera-provider-2-7-ext`：Google 这一版 APEX 的 rc 里叫 `vendor.camera.provider-ext`，AIDL 接口。）

### 1.3 格式：provider 只接受 MJPEG（和 Z16），YUYV 会被整份过滤掉

`ExternalCameraDevice.cpp` 的 `kSupportedFourCCs = {V4L2_PIX_FMT_MJPEG, V4L2_PIX_FMT_Z16}`。节点是 YUYV 时能过 QUERYCAP，但格式列表为空：

```text
ExtCamDev: trimSupportedFormats: input format list is empty!
ExtCamDev: initSupportedFormatsLocked: cannot find suitable cropping type!
ExtCamPrvdr: deviceAdded: Attempt to init camera device /dev/video10 failed!
```

宿主改成 MJPEG 后同一路径直接通过，`/dev/video10` 成为 `device@1.1/external/110`（cameraIdOffset 默认 100 + video 号 10）：

```text
CameraProviderManager: Enumerating new camera device: device@1.1/external/110
dumpsys media.camera: … external/0-1 … static info: 1 devices
CameraService::connect call (PID … "com.android.camera2", camera ID 110) and Camera API version 2
```

### 1.4 还差一步：v4l2loopback 要求 DQBUF 之前先 mmap

`com.android.camera2` 打开 camera 110 后，`configureStreams` 在 HAL 里失败：

```text
ExtCamDevSsn: configureV4l2StreamLocked: V4L2 buffer size is 1228800
ExtCamDevSsn: configureV4l2StreamLocked: V4L2 buffer size: 1228800, larger than maximum size: 921600, clamping to 921600
ExtCamDevSsn: setV4l2FpsLocked: device does not support V4L2_CAP_TIMEPERFRAME
ExtCamDevSsn: configureV4l2StreamLocked: DQBUF fails: Invalid argument
ExtCamDevSsn: V4L configuration failed!, format:MJPG, w 640, h 480
Camera3-Device: Camera 110: configureStreamsLocked: Unable to configure streams with HAL: Function not implemented (-38)
```

HAL 的 `configureV4l2StreamLocked` 在 STREAMON 之后先丢一帧（`kBadFramesAfterStreamOn = 1`），直接 `VIDIOC_DQBUF`；而 v4l2loopback 0.12.7 的 `vidioc_dqbuf` 要求该 buffer 已被 mmap（`V4L2_BUF_FLAG_MAPPED` 由 `v4l2_loopback_mmap` 设），否则返回 `-EINVAL`（`dprintk` 在 `debug=0` 下不打印）。HAL 只在真正取到帧时才 `V4L2Frame::map()`，所以这个"丢首帧"的 DQBUF 必然失败；新版 v4l2loopback 0.13.1 也保留了这个检查。

这意味着**客机侧还要一次改动**：代理在 `VIDIOC_S_FMT` 之后把 loopback 的内部 buffer mmap 一遍（任何 fd 的 mmap 都会给共享 buffer 打上 MAPPED），或者改为 MMAP 方式写帧；做完这一步 HAL 的首次 DQBUF 才会成功。枚举与打开（camera 110）已经打通，剩下的就是这一个 mmap。

### 1.5 两个旁证

- `/vendor/etc/external_camera_config.xml` 缺文件**不致命**：`loadFromCfg` 打一行 E，然后沿用默认值（640×480@30、1280×720@7.5、1920×1080@5）。要改 fps 上限或忽略内置节点才需要这个文件。
- `com.android.camera2` 在 `getCameraIdList()` 为空时**直接崩**（`AndroidCameraAgentImpl$AndroidCameraDeviceInfo.getCharacteristics` → `ArrayIndexOutOfBoundsException: length=0; index=0`）。所以"provider 还没枚举出来就 launch"会看到闪退/桌面壁纸，不能当成镜像坏。全新 userdata 上还要先给 CAMERA 权限（`pm grant com.android.camera2 android.permission.CAMERA`），否则会先弹权限页。

## 二、宿主侧改动：`openwsa camera stream --format mjpg`

`crates/launcher/src/vm/camera.rs`：

- `CameraFormat { Yuyv, Mjpeg }`，`CameraStreamConfig` 带上格式；MJPEG 走 `ffmpeg … -pix_fmt yuvj420p -q:v 5 -f mjpeg pipe:1`；
- 切帧从"定长 `W*H*2`"扩成 `FrameSplitter::{Fixed, Jpeg}`：JPEG 按 SOI（`FF D8`）/ EOI（`FF D9`）切，SOI 跨读边界、SOI 前有垃圾字节都能处理，单帧超过 8 MB 报错（客机侧上限 4 MB）；
- `CAMERA_STREAM_START` 的 `format` 只认 `yuyv`/`mjpg`（`bad_format:<x>`），host 源两种都产出；`yuyv` 仍是默认值，`mjpg` 是 Camera2 可见的那条路。

验证：`cargo test --offline --release --lib -- camera` **13 项通过**（含真实摄像头的 YUYV 与 MJPEG 采集用例：MJPEG 帧以 `FF D8` 开头、`FF D9` 结尾）；`cargo test` 全量 **131 项通过**。

## 三、下一轮镜像要做的四件事

1. **选对 APEX 变体**：`prepare-whp.py` 把 bootconfig 的
   `androidboot.vendor.apex.com.google.emulated.camera.provider.hal` 固定成 `com.google.emulated.camera.provider.hal.v4l2`（现在的值来自 Cuttlefish 的 persistent bootconfig）。若要保留内置模拟摄像头，得让 v4l2 provider 用**另一个包名**发货（改 Cuttlefish 的 APEX 模块），否则二选一。
2. **让 provider 在生产者之后枚举**：客机代理在 `CAMERA_STREAM_START` 打开 sink、写完首帧后 `setprop vendor.openwsa.camera.stream 1`，设备树加一条
   `on property:vendor.openwsa.camera.stream=1` → `restart vendor.camera.provider-ext`；`CAMERA_STREAM_STOP` 清 0（可选：停流时重启让摄像头消失）。需要给这个属性新类型并在 sepolicy 里允许 `openwsa_agent` 设置。**这是唯一能绕开"inotify 只在节点增删时触发"的办法**；`exclusive_caps=0` 也解决不了——v4l2loopback 0.12.7 在生产者协商格式前 `ENUM_FMT` 直接回 `-EINVAL`，provider 照样初始化失败（`v4l2loopback.c: vidioc_enum_fmt_cap`）。
3. **代理 mmap loopback 的内部 buffer**：`agentbridge.c` 的 `nativeOpen` 在 `VIDIOC_S_FMT` 后用 `VIDIOC_QUERYBUF`/`mmap`（或直接按 `max_buffers` 的偏移 mmap）给共享 buffer 打上 `V4L2_BUF_FLAG_MAPPED`，否则 HAL 的首次 DQBUF 必失败（见 §1.4）。
4. **相机流默认走 MJPEG**：产品里 `camera stream` 直接默认 `mjpg`（客机 `CameraStream` 已支持，`agentbridge.c` 的 `V4L2_PIX_FMT_MJPEG` + `VIDIOC_S_PARM` 分支早就在）。可选：补 `/vendor/etc/external_camera_config.xml` 把 fps 上限与内置节点忽略列表写死。

验收脚本（`.work/verify-camera/`，不入库）：`66-run-camera-final.ps1`——启动 b13（bootconfig 已翻成 `.v4l2`）→ `camera stream --format mjpg` → 串口等 `v4l2loopback` 的 `format` 出现 `MJPG` 后 `ctl.restart vendor.camera.provider-ext` → `dumpsys media.camera` 出现 1 个设备 → `pm grant` 后启动 `com.android.camera2`。

## 四、复现

```powershell
# 1) 把 b13 的 bootconfig 选择改成 .v4l2（备份 initrd.img.orig）
python .work\verify-camera\10-patch-bootconfig.py
# 2) 宿主盖 MJPEG 的流
cargo build --offline --release
openwsa run --media .work\whp-b13 --gpu 2d --no-boot-probe --keep-running --log-dir .artifacts\accept-camera-shot
openwsa camera stream --size 640x480 --fps 15 --format mjpg --log-dir .artifacts\accept-camera-shot
# 3) 客机里（串口）：先开流再重启 provider
su 0 setprop ctl.restart vendor.camera.provider-ext
su 0 dumpsys media.camera | grep -E 'static info|device@'
su 0 pm grant com.android.camera2 android.permission.CAMERA
openwsa launch com.android.camera2 --log-dir .artifacts\accept-camera-shot
```
