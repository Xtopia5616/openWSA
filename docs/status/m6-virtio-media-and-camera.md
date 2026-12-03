# M6 评估与实现记录：摄像头、Location 与 `virtio-media` 硬解分析

## 1. 摄像头转发（Windows Media Foundation -> Guest）

- **宿主枚举与帧桥接**（[camera.rs](../../crates/launcher/src/vm/camera.rs)）：启动器动态加载 `ole32.dll`、`mfplat.dll` 与 `mf.dll`，通过 `MFEnumDeviceSources`（`MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID`）枚举 Windows 物理/虚拟视频捕获设备，并在命令管道提供 `openwsa camera list` 与 `openwsa camera push [图片]`，复用 5001 vsock 数据通道（`CAMERA_FRAME` + `DROP_READ`）向客机传输图像帧。
- **客机接收**（[CameraBridge.java](../../guest/agent/src/org/openwsa/agent/CameraBridge.java)）：收到 `CAMERA_FRAME` 后经 `DataClient.dropRead` 拉取载荷，写入 `MediaStore.Images`（`Pictures/OpenWSA`）供测试与抓图取证。静态图不是 V4L2 帧，不再写进视频节点；连续视频由 `CameraStream` 负责（2026-12-03 起）：先对 `/dev/video10` 做 `VIDIOC_S_FMT`，再整帧写入，帧来自数据通道的 `CAMERA_PULL`（宿主侧待实现）或客机自带的 `test` 色条，见 [镜像第四批记录](2026-12-03-image-batch-4.md)。

## 2. 位置转发（Windows Location API -> Guest）

- **宿主采集与下发**（[location.rs](../../crates/launcher/src/vm/location.rs)）：支持 `openwsa location host`（调用 `Windows.Devices.Geolocation.Geolocator` 读取本机定位；定位权限关闭时显式报错，不伪造坐标）、`openwsa location <lat>,<lon>[,<alt>]` 以及 `clear`、`openwsa run --location ...`。
- **客机注入**（[LocationBridge.java](../../guest/agent/src/org/openwsa/agent/LocationBridge.java)）：在允许 `android:mock_location` app-op 后，通过 `LocationManager.addTestProvider(GPS_PROVIDER, ...)` 与 `setTestProviderLocation` 将实时坐标注入系统位置服务。

## 3. 硬件视频解码评估：`virtio-media` 与 6.12 内核配合

针对 M6“评估 `virtio-media` 与 6.12 内核驱动配合，实现 H.264/HEVC/AV1 硬解”的核查结果：

1. **crosvm 上游现状**：在 `crosvm` 源码树中，`devices/src/virtio/media/decoder_adapter.rs` 与 `src/crosvm/cmdline.rs` 将 `media` 与 `video-decoder` 特性严格限定在 `#[cfg(unix)]` 下编译；协议层依赖 `std::os::fd::BorrowedFd`、`virtio_media::v4l2r`（Linux V4L2 ioctl），且内置后端仅支持 `ffmpeg`（软解）、`libvda`（ChromeOS）和 `vaapi`（Linux），**没有 Windows Media Foundation / D3D11VA / DXVA2 硬解后端**。
2. **Android 6.12 内核现状**：核查本次构建产物（`.artifacts/kernel-dist-Gtevbi.tar.gz` 中的 `kernel.config` 与模块列表），内核已启用 `CONFIG_MEDIA_CAMERA_SUPPORT=y`、`CONFIG_VIDEO_V4L2_SUBDEV_API=y`、`CONFIG_V4L2_MEM2MEM_DEV=y`、`CONFIG_USB_F_UVC=y`，并产出 `v4l2loopback.ko`、`vivid.ko`、`virtio_dma_buf.ko` 等模块；但 GKI 6.12 默认配置中**不包含 `CONFIG_VIRTIO_MEDIA` 树内驱动**。
3. **结论与演进路线**：
   - 在 Windows + WHP 平台上，直接启用上游 `virtio-media` 无法复用 D3D11/Intel QuickSync 硬解。
   - 若要实现零拷贝 H.264/HEVC/AV1 硬件解码，最优工程路线不是移植 Unix `v4l2r`，而是沿 **Guest MediaCodec Codec2 -> virtio-vsock/shmem -> Host Media Foundation Transform (IMFTransform / D3D11VA)** 或在 crosvm `devices/src/virtio/video` 新增 `mf_dxva` Windows 后端，结合 GKI `v4l2loopback.ko` 承担摄像头场景。
