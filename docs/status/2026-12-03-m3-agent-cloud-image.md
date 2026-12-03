# M3 客机代理镜像云端构建与三个启动阻塞

本文记录把客机桌面代理（`org.openwsa.agent`）打进 `openwsa_x86_64` 镜像后的云端构建、三次启动失败定位与最终 WHP 验收。构建机为 `i-6wefrbu40sgfbfoxhtga`（ap-northeast-1c，16 vCPU，`PayByTraffic`，带宽保持 30 Mbps），源码树 `/data/builder/openwsa-aosp17`，全程增量构建与 ccache。

## 产物

| 事项 | 值 |
|---|---|
| dist | 最终验收用 `.artifacts/agent-dist7`（构建目录 `out/m2-dist.*`，晚于 `IAIACE` 的一次增量构建，取代前几轮） |
| `openwsa_x86_64-img-builder.zip` | 1,104,532,978 B，SHA-256 `66b72c3a53be51edbb0378c5254381476010aba3be0aa0042ce755d1dfabb1c2` |
| `source-manifest.xml` | SHA-256 `6b2a9f92…`，与历次构建一致 |
| 代理 APK | 41,574 B，预编译包 SHA-256 `19679cea71355b4bc639c136ac9551f66c79c96459419ddc5169c0182b9d151d` |
| 镜像内路径 | `system/priv-app/OpenWSAAgent/OpenWSAAgent.apk`（平台密钥重签）与 `system/etc/permissions/privapp-permissions-openwsa-agent.xml` |

下载到 `.artifacts/agent-dist7/` 后 SHA-256 复核一致（本地复算 `66b72c3a…abb1c2`）；实例在产物落盘并校验后停机。

## 三个阻塞

代理是平台签名的 priv-app，接入镜像先后踩到三个互相独立的坑，每个都表现为开机失败或代理不工作。

### 1. 白名单没装进镜像 → `system_server` 直接崩

首版镜像（代理 APK 已进 `system/priv-app`，但 `Android.bp` 只声明了 `android_app_import`、产品 mk 没把 `privapp_permissions_org.openwsa.agent` 加进 `PRODUCT_PACKAGES`）启动到约 45 秒时崩溃：

```
java.lang.IllegalStateException: Signature|privileged permissions not in
privileged permission allowlist: {org.openwsa.agent (/system/priv-app/OpenWSAAgent/OpenWSAAgent.apk)}
    at com.android.server.pm.PackageManagerService.systemReady(...)
```

`system_server` 在 `systemReady` 抛异常 → `zygote` 反复退出 → `apexd` 尝试回滚。修法是把白名单模块显式装进产品：

```bp
android_app_import {
    name: "OpenWSAAgent",
    ...
    required: ["privapp_permissions_org.openwsa.agent"],
}
```

```make
PRODUCT_PACKAGES += \
    OpenWSAAgent \
    privapp_permissions_org.openwsa.agent
```

修复后 `sys.boot_completed` 在 40.94 秒达成（同一镜像、同一导出流程）。

### 2. `seapp_contexts` 用错 user → 代理落在 `platform_app`，vsock 被拒

修好白名单后系统能启动，但代理进程的 SELinux 上下文是 `u:r:platform_app_36:s0`，日志里出现 `avc: denied { create }`（`syscall=41`，socket）——vsock 连接建立不了，宿主收不到 `STATUS_REPORT`。

原因是映射规则写成了 `user=system`，而代理没有设 `sharedUserId`，进程实际以 `_app` uid 运行（10037），规则不匹配，落到平台的 `platform_app` 兜底规则。改为：

```
user=_app isPrivApp=true seinfo=platform name=org.openwsa.agent domain=openwsa_agent type=app_data_file levelFrom=all
```

匹配按选择器特异性排序，`name=` + `isPrivApp` + `seinfo` 的组合优先于兜底规则。修复后代理进入 `u:r:openwsa_agent:s0`。

### 3. 自定义域缺 `app_api_service` 查找授权 → `ActivityThread.attach` NPE

进入正确域后代理仍然起不来，10 秒内被杀：

```
java.lang.NullPointerException: Attempt to invoke interface method
'void android.app.IActivityManager.attachApplication(...)'
    at android.app.ActivityThread.attach(ActivityThread.java:9288)
```

根因是 `app_domain()` 只给了 binder 传递，`service_manager` 的 `find` 是逐个服务类型授予的：平台只把 `app_api_service` 的查找权给 `priv_app_all`、`platform_app_all`、`gmscore_app` 等具体域，自定义域要自己声明。补一行：

```
allow openwsa_agent app_api_service:service_manager find;
```

## WHP 验收（2026-12-03 03:11）

用 `agent-dist6` 组装的媒体目录（`kernel` / `initrd.img` / `os.cdisk` / `persistent.cdisk`）在参考机 WHP 上启动：

| 检查 | 结果 |
|---|---|
| 启动耗时 | `49.09 s`（同一镜像在并发基准测试期间测得；上一轮 seapp 修复版为 35.26 s，但代理未连上） |
| `openwsa status` | `boot_completed=true`、`accessibility=true`、`display_count=1`、`native_bridge=libberberis_arm64.so`、`apps=10` |
| `openwsa apps` | 返回 10 个客机应用（Settings、Files、Camera、Contacts、Calendar、Clock、Gallery、Search、AOSP 键盘、WebView Shell） |
| 代理进程 | `AgentService` 以 `ForegroundService` 启动，SELinux 域 `openwsa_agent` |
| 代理相关 AVC | 0 条（全镜像仅 2 条 `init`/`tracefs` 的无关拒绝） |

## 本地补充验收（2026-12-03 11:30，dist7）

用 `agent-dist7` 导出的媒体目录在参考机 WHP 上重跑，补上此前缺的输入法与文件共享两项：

| 检查 | 结果 |
|---|---|
| 启动耗时 | `19.2 s`（`--display compact`；`phone` 预设下为 `20.3 s`） |
| `openwsa status` | `boot_completed=true`、`ime_ready=true`、`accessibility=true`、`notification=true`、`native_bridge=libberberis_arm64.so` |
| IME 激活 | 客机探针的 `EditText` 获焦后 `ImeService` 进入激活态；宿主 `openwsa ime "OpenWSA中文上屏测试"` 的 13 个字符在客机侧收到（logcat `PROBE_TEXT:OpenWSA中文上屏测试`） |
| SAF 共享根 | DocumentsUI 的 provider 列表出现 `org.openwsa.agent.documents` 的 `OpenWSA share` 根 |
| SAF 读 | 平台签名探针直接调用 provider：`SAF_READ_OK:openwsa share probe` |
| SAF 写 | `SAF_WRITE_OK`，宿主共享目录 `hello.txt` 内容变为 `OPENWSA_SAF_WRITE 1796268598723`（32 B） |
| 定位 | `openwsa location 31.2304,121.4737` → `location updated: 31.230400,121.473700 (acc=5.0m)` |
| 摄像头 | `openwsa camera push` → `camera frame received: openwsa_camera_probe.bmp (1280x720, 9270 bytes)` |
| 运行时权限 | 探针读取代理包：`POST_NOTIFICATIONS`、`WRITE_SECURE_SETTINGS`、`MANAGE_DOCUMENTS`、`INSTALL_PACKAGES` 等已授予；`CAMERA` 与定位权限未授予，`mock_location` app-op 为 `MODE_ALLOWED` |

命令行点不中文件选择器时，用 [`tools/dev/saf-probe`](../../tools/dev/saf-probe/) 的平台签名探针绕过 UI 直接验证 provider 读写；探针 APK 用 AOSP 测试平台密钥签名，与镜像的平台签名一致。

## 未完成项

- 扩展屏任务托管（`Display.canHostTasks`）：已定位到镜像级开关。AOSP 17 的 `SecondaryDisplayPolicy` 在“内部显示不支持桌面模式”时把 `Settings.Secure.MIRROR_BUILT_IN_DISPLAY` 强制设为 1，`DisplayManagerService` 据此令扩展显示 `canHostTasks=false`；探针实测写入 0 后立即被 `Force enable mirroring` 改回 1。修法是给镜像加资源覆盖（`config_canInternalDisplayHostDesktops` / `config_isDesktopModeSupported`，见 `image/device/openwsa_x86_64/overlay/`），随下一次构建生效；已有 userdata 需把该 secure 设置重置为 0。
- 代理没有拿到 `CAMERA`、`ACCESS_FINE_LOCATION`、`ACCESS_COARSE_LOCATION` 三项运行时授权（平台签名探针实测 `granted` 列表不含它们，`mock_location` app-op 为 `MODE_ALLOWED`）。当前定位注入与摄像头帧落库不走这两类权限，功能正常；若后续要让代理直接访问摄像头或真实定位，需要在镜像里预置 `default-permissions` 或在运行时授权。

## 成本

增量构建共四轮（`v4u082` → `FnwX04` → `IAIACE` → dist7），前三轮分别对应白名单与 seapp 修复，最终以 dist7 下载并验收；dist7 相对 IAIACE 的具体改动没有单独留档，验收以 dist7 的字节为准。构建期间实例被外部停机两次，均按源目录续跑，未重建。带宽全程 30 Mbps 未改，产物下载校验完成后停机。



