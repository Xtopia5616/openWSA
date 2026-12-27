# binfmt_misc 未挂载：直接执行 ARM64 ELF 失败（2026-12-11）

状态：修复已进仓库（`openwsa.rc` + preflight/构建前断言 + 单元测试），**尚未随镜像发布**；下一次双变体构建后按末节判据验收。

## 结论

镜像里的 `binfmt_misc` 从来没有被挂载。APK 的 ARM64 JNI 库由 zygote 通过 NativeBridge 进程内加载，不受影响；受影响的只有在客机里**直接 exec ARM64 ELF** 的路径（`/system/bin/arm64/linker64`、`app_process64`、自带 ARM64 可执行文件并 exec 的应用、Berberis 的 program runner）。原因是 NativeBridge 解耦把 `ro.enable.native.bridge.exec` 的写入从 `build.prop` 挪进了 `openwsa.rc` 的 early-init，而 Digitalis `berberis.rc` 的挂载动作以该属性为条件，按解析顺序在它之前评估，于是被永久跳过。

## 现象

每次开机 `dmesg`/串口都有两条失败：

```
init: Command 'copy /system/etc/binfmt_misc/arm64_exe /proc/sys/fs/binfmt_misc/register'
      ... failed: Could not write to output file '/proc/sys/fs/binfmt_misc/register':
      open() failed: No such file or directory
init: Command 'copy /system/etc/binfmt_misc/arm64_dyn /proc/sys/fs/binfmt_misc/register'
      ... 同上
```

`/proc/sys/fs/binfmt_misc` 目录存在但为空，`register` 不存在的唯一原因是文件系统没挂。

## 实机验证：内核与 runner 都正常，只差挂载

测试对象是本机已安装实例（镜像 `1.1.0`，userdebug），启动后经 `--console-script` 在客机里执行：

| 检查 | 结果 |
|---|---|
| `cat /proc/filesystems` | 含 `nodev binfmt_misc`，内核支持该文件系统 |
| `ls -ld /proc/sys/fs/binfmt_misc` | `dr-xr-xr-x 2 root root 0 ...`，挂载点存在 |
| `setenforce 0; mount -t binfmt_misc binfmt_misc /proc/sys/fs/binfmt_misc` | `MOUNT_RC=0` |
| 写入 `arm64_exe` / `arm64_dyn` 到 `register` | `REG1_RC=0` / `REG2_RC=0` |
| 直接执行 `/system/bin/arm64/linker64` | 打印 `Usage: /system/bin/arm64/linker64 ...`，`LINKER_RC=0` |

日志：`.artifacts/binfmt-diag/run-18f0326a99f2e77c0000cd40/console-input.log`（被 `.gitignore` 忽略，不在仓库里）。

这一步同时证明 Berberis 的 binfmt runner、`arm64_dyn`/`arm64_exe` 注册串和 ARM64 guest 世界都是好的；缺的只是挂载。手动验证是在 `setenforce 0` 下做的，Enforcing 下的最终确认要等新镜像（见末节）。

## 根因：early-init 的动作顺序

Digitalis 的 `berberis.rc`（`frameworks/libs/binary_translation/prebuilt/system/etc/init/berberis.rc`，钉在 `5d66dd11`）写的是：

```
on early-init && property:ro.enable.native.bridge.exec=1
    mount binfmt_misc binfmt_misc /proc/sys/fs/binfmt_misc
```

解耦之后，`ro.enable.native.bridge.exec=1` 由 `image/device/openwsa_x86_64/openwsa.rc` 在 early-init 写入：

```
on early-init && property:ro.boot.openwsa.native_bridge=berberis
    setprop ro.dalvik.vm.native.bridge libberberis_arm64.so
    setprop ro.enable.native.bridge.exec 1
```

同一次启动的时间线（`console-input.log`）：

```
 9.668s  Parsing file /system/etc/init/berberis.rc
10.024s  Parsing file /system_ext/etc/init/openwsa.rc
15.604s  processing action (ro.boot.openwsa.native_bridge=berberis && early-init)
         from (/system_ext/etc/init/openwsa.rc:6)        ← 这里才写 exec=1
16.568s  Unable to set property 'ro.enable.native.bridge.exec' ...
         Read-only property was already set              ← 兜底 on init 的第二次写入
39.601s  copy ... arm64_exe ... register failed: No such file or directory
```

early-init 的动作按解析顺序执行：`/system/etc/init` 先于 `/system_ext/etc/init`，所以 `berberis.rc` 的挂载动作在 `openwsa.rc` 写属性之前就评估了，条件不成立、动作被跳过。`on early-init && property:...` 里的 `property:` 只是事件触发时检查的条件，不是触发器；属性后来变成 1 不会让这个动作重跑。两个 `copy` 是纯 `on property:...` 动作，属性变化会把它们排进队列（所以到 39.6 s 才执行），但此时仍然没有挂载点，于是 `open()` 返回 `ENOENT`。

解耦之前 `ro.enable.native.bridge.exec=1` 静态写在 `build.prop` 里，early-init 开始前就已经是 1，挂载动作正常执行，所以这条路径此前没有暴露。

## 修复

`openwsa.rc` 自己无条件挂载，不依赖 `berberis.rc` 的条件与顺序：

```diff
+on early-init
+    mount binfmt_misc binfmt_misc /proc/sys/fs/binfmt_misc
+
 on early-init && property:ro.boot.openwsa.native_bridge=berberis
```

挂载与三态无关，`off` 模式下也只是挂一个没有 handler 的空文件系统，不影响 `ro.enable.native.bridge.exec=0` 的语义。同一处改动已加进两条静态检查，避免下次改设备树时又丢掉：

- `image/aosp17.sh preflight`：Digitalis 存在时要求暂存的 `openwsa.rc` 含这条 mount；
- `tools/cloud/final-build.sh`：开跑前的文件断言同上；
- `image/tests/test_image_scripts.py`：断言 `on early-init` 下无条件 mount，且 `aosp17.sh` 保留这条 preflight。

## 新镜像的验收判据

两个变体各开机一次，Enforcing 下完成：

1. `cat /proc/mounts | grep binfmt_misc` 有输出；
2. `/proc/sys/fs/binfmt_misc/` 下有 `register`、`status`、`arm64_exe`、`arm64_dyn`；
3. 串口/`dmesg` 里没有 `binfmt_misc/register` 的 `copy ... failed`；
4. `su 0 sh -c '/system/bin/arm64/linker64'` 打印 usage（直接 exec 成功），`getprop ro.enable.native.bridge.exec` 为 `1`；
5. 既有 APK 路径不回归：`arm64probe.apk` 仍能安装、`primaryCpuAbi=arm64-v8a`、`/proc/<pid>/maps` 有 `memfd_exec`。

在跑过第 1–4 项之前，不把这条修复记成“已验收”。
