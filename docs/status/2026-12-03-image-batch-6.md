# 镜像第六批改动：摄像头视频流的两处补齐，以及构建前的失败快校验

本记录列出准备并入下一次 `openwsa_x86_64` 云端构建的改动、没有做的项和构建注意点。第五批的改动与验收见[上一份记录](2026-12-03-image-batch-5.md)与[验收记录](2026-12-03-image-batch-5-acceptance.md)。

## 改了什么

| 事项 | 位置 | 说明 |
|---|---|---|
| 摄像头 neverallow 豁免 | `image/patches/system/sepolicy/0001-openwsa-agent-video-device.patch`、`guest/agent/integration/sepolicy/openwsa_agent.te` | 照 AOSP 给 `device_as_webcam` 的做法，在 `public/attributes` 新增 `openwsa_camera_writer_domain`，在 `private/app.te` 的 `video_device` neverallow 里排除它，代理用 `typeattribute` 认领并恢复 `allow … video_device:chr_file rw_file_perms`。方案与取舍见[摄像头视频流的 SELinux 方案](2026-12-03-camera-stream-selinux.md) |
| 摄像头节点的 DAC 模式 | `image/device/openwsa_x86_64/ueventd.rc`、`openwsa_x86_64.mk` | `/dev/video10 0666 system camera`，经 `PRODUCT_COPY_FILES` 装到 `/vendor/etc/ueventd.rc`。Android 9 起 `CAMERA` 权限不再给进程加 `camera` 组，代理直接 `open()` 会拿到 `EACCES`（第五批验收第 10 项），这一层必须单独解 |
| 代理语言设置 | `guest/agent/AndroidManifest.xml`、`guest/agent/integration/privapp-permissions-openwsa-agent.xml`、`Provisioner.java` | 第 7、9 项：`setSystemLocales` 除了 `CHANGE_CONFIGURATION` 还要过 `enforceWriteSettingsPermission` 的 `WRITE_SETTINGS` app-op，代理只声明了 `WRITE_SECURE_SETTINGS`，于是被拒，表现为"时区对、语言不对"。清单补 `WRITE_SETTINGS`，白名单同名项一起加；已用平台密钥覆盖安装验证通过（界面变中文），下一次镜像构建带上 |
| 去掉死参数 | `image/device/openwsa_x86_64/BoardConfig.mk`、`image/prepare-whp.py`、`image/aosp17.sh` | `v4l2loopback.card_label` 在内核的 v4l2loopback 0.12.7 里不存在，传了被静默忽略，而 `preflight` 还强制要求它——一条无效断言。三处一并去掉，`preflight` 改成反向检查：带了就报错 |

前两项是同一功能的两半：只有 neverallow 豁免、没有节点模式，`open()` 仍然 `errno=13`；只有节点模式、没有豁免，`open()` 之后写入被 LSM 拦。两处都已进树，`image/tests` 各有一条断言。

## 没有做的项

- **厂商辅助进程持写端**：方案 2。要让"代理根本没有节点写权限"成立，需要一个属于 `camera` 组的辅助进程打开设备、代理只交帧。这是新增组件与 IPC 协议，按独立改动做。
- **第 17 项的可比结论**：空闲 CPU 与工作集要按同显示配置对照 `--no-microg` 构建，这一轮没有做。
- **运行期新增显示全黑**：单独立项，只读定位见[这份记录](2026-12-03-gfxstream-runtime-display-black.md)。

## 构建

构建前不用再手工跑 `m system_ext_sepolicy.cil` 与 `m services`：`image/aosp17.sh preflight --soong` 现在会先 `m nothing`、再编译这两个失败快目标，云上的 `run-aosp-build.sh` 与 `tools/cloud/build-image.sh` 走的都是 `--soong`。这一步对这批改动尤其要紧——neverallow 豁免只有策略编译才会暴露。

```bash
# 断点续跑前先确认没有 0 字节中间产物；续跑脚本会自己清
su - builder -c 'setsid nohup /data/builder/run-aosp-build.sh >/dev/null 2>&1 &'
```

构建时的第一个风险是目的地冲突：如果 Cuttlefish 的 vendor 已经带 `ueventd.rc`，`PRODUCT_COPY_FILES` 会在 Soong 里报重复目标，`preflight` 几分钟内就能看到；真冲突时把 `/dev/video10` 那一条合并进现有文件，而不是覆盖。

## 验收

接第五批清单之后，第 10 项这次要看到：

```bash
ls -l /dev/video10        # 期望 crw-rw-rw- 1 system camera
# 发 CAMERA_STREAM（source test），logcat -s OpenWSA 应有 camera stream started，
# dumpsys media.camera 应列出外部摄像头，Camera 应用看到滚动色条
```

`ls` 仍是 `crw-rw----` 说明 vendor 规则没生效，先确认 `/vendor/etc/ueventd.rc` 装进了镜像；`errno=13` 消失但写入失败（`avc: denied`）说明豁免没生效，回头查补丁是否应用在 `frameworks/base` 之外的那两个项目上。
