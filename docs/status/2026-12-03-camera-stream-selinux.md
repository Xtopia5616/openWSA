# 摄像头视频流的 SELinux 方案：沿用 AOSP 的 neverallow 豁免

第四批验收清单第 10 项（客机侧摄像头视频流）在 2026-12-03 的构建里失败：代理对 `/dev/video10` 的写规则被 `system/sepolicy/private/app.te` 的 neverallow 拒绝。本文记录在本地核对 AOSP 17 策略源码后确定的方案，以及为什么不用另外两条路。

## 事实

`android-17.0.0_r1` 的 `system/sepolicy/private/app.te` 第 836–839 行：

```te
# Block video device access for all apps except the DeviceAsWebcam Service which
# needs access to /dev/video* for interfacing with the host
neverallow {
    appdomain
    -device_as_webcam
} video_device:chr_file { read write };
```

同一文件里另有一条覆盖 `audio_device`、`camera_device`、`dm_device`、`radio_device`、`rpmsg_device` 的 neverallow，没有豁免。`device_as_webcam` 自身是普通的 app 域（`type device_as_webcam, domain, coredomain, mlstrustedsubject;` 加 `app_domain()`），它被允许：

```te
allow device_as_webcam video_device:dir r_dir_perms;
allow device_as_webcam video_device:chr_file rw_file_perms;
```

也就是说，AOSP 自己就为“可信的、平台内的摄像头写入方”留了口子，只是用类型名写死。OpenWSA 的代理与它同类：平台签名、特权应用、单一用途。方案就是给代理做同样的豁免，而不是绕道一个辅助进程。

## 方案

两条补丁加一条设备策略：

1. `image/patches/system/sepolicy/0001-openwsa-agent-video-device.patch`
   - 在 `system/sepolicy/public/attributes` 增加 `attribute openwsa_camera_writer_domain;`。放在 public 是因为代理的策略目录是 `SYSTEM_EXT_PRIVATE_SEPOLICY_DIRS`，private 策略里看不到它，只有 public 属性对两边都可见。
   - 在 `private/app.te` 的 neverallow 类型集里加 `-openwsa_camera_writer_domain`，与 `-device_as_webcam` 并列。
2. `guest/agent/integration/sepolicy/openwsa_agent.te`
   - `typeattribute openwsa_agent openwsa_camera_writer_domain;`
   - 恢复 `allow openwsa_agent video_device:chr_file rw_file_perms;`

补丁已用 `android-17.0.0_r1` 的原始 `attributes` 与 `app.te` 生成并在临时仓库里 `git apply --check`、实际应用通过；`image/tests` 增加了属性名与规则一致性的断言。

## 为什么不用另外两条路

- **fd 传递（辅助进程只负责 open）**：SELinux 的 `read`/`write` 检查在每次 I/O 时用当前进程的 SID 与文件的 SID 比较，`fd use` 只是接收时的附加门，不能把 `video_device:chr_file write` 转给代理。代理拿到 fd 后写帧仍会被 neverallow 拦下。
- **给 `/dev/video10` 换私有 `dev_type` 标签**：`appdomain` 对 `video_device` 与 `camera_device` 的 neverallow 可以绕开，但换标签后外接摄像头 provider（`hal_camera`/`cameraserver` 一侧）要能看到新类型，而类型定义与 provider 分属 system_ext 与 vendor 两个策略分区，得再往 `system/sepolicy/public` 加类型并给 provider 放行；同时 ueventd 对动态节点的标签要实测。改动面更大、失败点更多。

## 安全边界

豁免只对 `openwsa_agent` 一个域生效，该域由 `seapp_contexts` 绑定到 `org.openwsa.agent`，而该应用是平台签名、`system/priv-app`、拥有 `CAMERA` 与定位默认授权。DAC 上 `/dev/video10` 仍是 `0660 system:camera`，代理靠 `CAMERA` 带来的 `camera` 组才能打开。除这一条外没有放松任何 neverallow。

> 更正：这段 DAC 假设后来被第五批实测推翻，节点改为 `0666`；allow 之外还缺一条 MLS 豁免。见下文“选定方案 3”与“第九批补正”。

## 验收实测（2026-12-03，第四、五批镜像）

上面的 DAC 假设不成立。[镜像验收](2026-12-03-image-batch-5-acceptance.md)实测：`/dev/video10` 为 `crw-rw---- system camera`，`CAMERA` 在代理包里是 `granted=true, flags=[ GRANTED_BY_DEFAULT]`，但代理进程的补充组是

```text
Groups: 1079 3003 9997 20039 50039
```

没有 `camera`（1006）。Android 9 之后相机设备由 HAL 侧持有，`CAMERA` 权限不再给进程加 `camera` 组，所以 `CAMERA_STREAM` 的 `open("/dev/video10")` 直接返回 `errno=13`（EACCES），`logcat` 里 `avc: denied` 为 0——失败在 DAC，不在 SELinux。

也就是说，只加 neverallow 豁免还不够。要打通客机侧视频流，三选一：

1. 给代理进程补上 `camera` 组（应用进程的补充组来自框架的权限→AID 映射，需要改框架或 `seapp_contexts`，改动面大）；
2. 让一个属于 `camera` 组的厂商辅助进程持有写端，代理把帧交给它（第四批记录里预留的退路）；
3. 把 `/dev/video10` 的属组改成代理已有的组（`ueventd.rc` 一行，但会扩大能写视频节点的进程集合）。

方案 2 与第四批记录的判断一致，传感器/HAL 一侧也有现成位置；方案 3 最省事，代价是 DAC 边界变宽。选定方案前不要只改 SELinux 就重编镜像，否则第 10 项仍会以 `errno=13` 失败。

## 选定方案 3，并随下一次构建生效

下一批镜像先走方案 3，把写入门留给 SELinux：

- `image/device/openwsa_x86_64/ueventd.rc`：`/dev/video10 0666 system camera`。覆盖顺序是查过的：`/system/etc/ueventd.rc` 末尾 `import /vendor/etc/ueventd.rc`，而 `DeviceHandler::GetDevicePermissions()`（`system/core/init/devices.cpp`）**倒序**扫描规则、取第一条匹配的，所以最后解析的 vendor 规则覆盖 AOSP 的 `/dev/video* 0660 system camera`。
- `openwsa_x86_64.mk` 把它 `PRODUCT_COPY_FILES` 到 `$(TARGET_COPY_OUT_VENDOR)/etc/ueventd.rc`。

为什么先选它：只改一处镜像数据、不碰框架、不引入新 IPC，回退就是删两行；写 `video_device` 仍然只对 `openwsa_agent` 一个域开放（neverallow 豁免），0666 只是解开 DAC 那一层。代价是任何进程都能 `open()` 这个节点，能写到什么程度仍由 SELinux 决定。

留待方案 2 的场合：要做到“代理根本没有节点写权限”，需要那个属于 `camera` 组的厂商辅助进程持写端、代理只把帧交给它；这是新增组件与协议，按独立改动做，不在这一批。

构建时的第一个风险是目的地冲突：Cuttlefish 的 vendor 若已经带 `ueventd.rc`，`PRODUCT_COPY_FILES` 会在 Soong 里报重复目标，`preflight --soong` 几分钟内就能看到；真冲突时改成合并进现有文件而不是覆盖。

开机验收比第四批第 10 项多两步：

```bash
ls -l /dev/video10        # 期望 crw-rw-rw- 1 system camera
# 再发 CAMERA_STREAM，logcat -s OpenWSA 应有 camera stream started
```

`ls` 仍是 `crw-rw----` 说明 vendor 规则没生效（目的地冲突或解析顺序），此时先看 `/vendor/etc/ueventd.rc` 是否被装进镜像，再查 `dmesg`/`logcat` 里 `ueventd` 的告警。

## 构建与验收

下一次云端构建前先跑失败快的策略编译：

```bash
cd /data/builder/openwsa-aosp17
source build/envsetup.sh && lunch openwsa_x86_64-aosp_current-userdebug
m system_ext_sepolicy.cil
```

通过后再开全量。开机验收按第四批第 10 项：发 `CAMERA_STREAM`（`source test`），`logcat -s OpenWSA` 应有 `camera stream started`，`dumpsys media.camera` 应列出外部摄像头，Camera 应用应看到滚动色条。

运行期还有两个与 SELinux 无关、验收时要留意的点：

- `v4l2loopback.exclusive_caps=1` 下，外接摄像头 provider 在代理打开写端后才把它当成采集设备；如果 Camera 应用看不到，先确认 `CAMERA_STREAM` 已启动、再重启相机 provider 或调整 provider 的枚举时机。
- 代理的 `CAMERA` 默认授权来自 `default-permissions-openwsa-agent.xml`（第四批改动），全新 userdata 才会生效。

## 第九批补正（2026-12-04）：allow 与 DAC 都通了，还差 MLS 豁免

[第九批验收](2026-12-04-image-batch-9-acceptance.md)把 DAC 这一层修好之后，Enforcing 下写节点仍然失败：

```text
Broadcast completed: result=0, data="v4l2_open:v4l2 open /dev/video10 640x480 failed errno=13"
avc: denied { write } for comm="g.openwsa.agent" name="video10" ...
  scontext=u:r:openwsa_agent:s0:c39,c256,c512,c768 tcontext=u:object_r:video_device:s0
  tclass=chr_file permissive=0
```

镜像里的 `allow openwsa_agent video_device:chr_file rw_file_perms;` 与 neverallow 豁免都在，挡住它的是平台 MLS 对 `chr_file` 写的约束：`(mlsconstrain (chr_file (write ...)) (or ... (eq l1 l2) ... (eq t1 mlstrustedsubject) ...))`。代理是应用进程，级别带 app 类别（`s0:c39,c256,c512,c768`），`/dev/video10` 是 `s0`，`eq l1 l2` 不成立。

修法照 AOSP 给 `device_as_webcam` 的先例：域声明加 `mlstrustedsubject`，并把被它减掉的 app 数据目录权限补回。

```text
type openwsa_agent, domain, coredomain, mlstrustedsubject;
allow openwsa_agent system_app_data_file:dir create_dir_perms;
allow openwsa_agent system_app_data_file:file create_file_perms;
```

`system/sepolicy/private/app.te` 把 `mlstrustedsubject` 的域从 appdomain 的 `app_data_file` 通用规则里减掉了，不补这两行代理就写不了自己的 SharedPreferences；`device_as_webcam` 对 `system_app_data_file` 也是同样的补法。这一改只放松 MLS 级别检查，能碰到哪些类型仍由 allow 规则决定；`image/aosp17.sh preflight` 新增断言，暂存的 `openwsa_agent.te` 缺 `mlstrustedsubject` 或写 allow 时直接失败，`image/tests` 也加了对应用例。开机判据：`setenforce 1` 下 `CAMERA_STREAM … --es source test` 返回 `ok`，且 `dmesg` 无 `avc: denied … video10`。

### 补正（2026-12-04，第十批预检与两次构建）

第一版照 `device_as_webcam` 申请 MLS 豁免（域加 `mlstrustedsubject`，并把被减掉的 app 数据目录创建权限补回）。预检的 `m system_ext_sepolicy.cil` 直接撞上三条 neverallow：`private/mlstrustedsubject.te` 禁止任何带该属性的域访问 `app_data_file`（目录读查、目录写、文件创建各一条），allow 再多也压不过 neverallow。

第二版改用 `device_as_webcam` 的数据类型 `system_app_data_file`。构建跑到 51% 被 `checkseapp` 拦下：`neverallow user=((?!system).)* type=system_app_data_file`——这个类型只允许 `user=system`（uid 1000）使用，代理是 `_app` uid，不满足。

最终改法不申请豁免，而是让级别相等：`seapp_contexts` 把代理的 `levelFrom` 设成 `none`，进程与数据目录都在 `s0`，`/dev/video10` 也是 `s0`，`chr_file` 写的 `eq l1 l2` 自然成立。域属性与数据目录类型都回到普通 app（`type=app_data_file`，不要再写 `mlstrustedsubject`，也不要 `system_app_data_file`）。代价是代理不再带 app 类别：它读不到别的应用的数据（那些仍是 `s0:c…`），自己的数据目录仍由 DAC `0700` 与类型规则保护。`image/aosp17.sh` 预检现在要求暂存的 `openwsa_agent.te` 没有 `mlstrustedsubject`、`seapp_contexts` 是 `levelFrom=none`，`b10-build.sh` 与 `image/tests` 同步。
