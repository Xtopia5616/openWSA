# 本仓库的协作约定

本文件主要写给在 OpenWSA 仓库里接手工作的 AI 代理；其中构建机成本、构建前检查与中断处理几节对人工维护者同样适用。面向一般贡献者的流程见 [CONTRIBUTING.md](CONTRIBUTING.md)。

## 云构建机成本控制（强制）

OpenWSA 的 AOSP 构建跑在阿里云 ECS 上，`InternetChargeType=PayByTraffic`：**按实际流量收费，峰值带宽本身不计费**。这台机器上真正花钱的是两件事——实际跑起来的算力（按小时）和真正传出去的字节。

1. **带宽峰值不用反复调，设好就别动。** 既然是按流量计费，峰值高低不影响空闲时的费用，只影响传输耗时。保持当前档位（现为 30 Mbps）跑完同步、构建、回传与验收；不要再为省钱在 1 Mbps 和 50 Mbps 之间来回切，那既拖慢传输，也容易在切换中出错。
2. **带宽只由用户调整。** 带宽档位由用户在控制台决定，代理不要主动改写 `InternetMaxBandwidthOut`。需要更高带宽时先说明理由，由用户去改。仅在用户明确要求时才用 `tools/cloud/ecs-bandwidth.py` 操作。
3. **不要选固定带宽。** 固定带宽每小计费，编译数小时无流量也照收；这个实例已确认是按流量计费，保持不动。
4. **算力才是大头，停机必须用节能停机。** 构建完成后尽早 `ecs-bandwidth.py stop`；该命令显式传 `StoppedMode=StopCharging`（节能停机），不要用默认或 `KeepCharging`。停完用 `show` 确认 `Status=Stopped` 且 `StoppedMode=StopCharging`，看到 `KeepCharging` 要重新停。停机前先确认产物已下载并校验。实例停机后公网 IP 会变，脚本按实例 ID 操作，不依赖 IP。
5. 带宽与开关机工具是 `tools/cloud/ecs-bandwidth.py`；凭据来自环境变量（`ALIYUN_ACCESS_KEY_ID` / `ALIYUN_ACCESS_KEY_SECRET`）、`~/.aliyun/ak.json`，或实例 RAM 角色。本机已配置 `~/.aliyun/ak.json`（仅当前用户可读）。注意账户余额不足时调带宽会返回 `InvalidAccountStatus.NotEnoughBalance`，此时保持现状并告知用户。

## 构建机环境要求

新实例从零准备：先把仓库按文件 rsync 到 `/data/builder/openwsa`（脚本本身在仓库里），再 `sudo bash /data/builder/openwsa/tools/cloud/prep-build-host.sh --apply`：它写 sysctl、补依赖包、建 `builder` 账户与 `/data` 目录、配文件句柄与 inotify 限额，并把 root 的 authorized_keys 复制给 `builder`。不带 `--apply` 只检查。数据盘要 ≥600 GB 的独立 ext4 挂 `/data`（双变体封版轮会同时存在两套 `out/` 与两套 dist）；`/data` 不是独立挂载时脚本直接失败，不做格式化或挂载。

Ubuntu 24.04 默认 `kernel.apparmor_restrict_unprivileged_userns=1`，非 root 用户建不了 mount namespace。表现为每条编译都打印 `Build sandboxing disabled due to nsjail error`，并在 Trusty 目标（`trusty_security_vm_x86_64.elf`，直接调 nsjail、无降级路径）上以 `mount('/', '/', MS_REC|MS_PRIVATE): Permission denied` 失败。`prep-build-host.sh` 会写下面这份配置；手工修法相同：

```bash
printf 'kernel.apparmor_restrict_unprivileged_userns=0\nkernel.unprivileged_userns_clone=1\n' \
    > /etc/sysctl.d/99-openwsa-userns.conf
sysctl --system
```

设置后 `Build sandboxing disabled` 应归零，构建按正常沙箱执行。

## 全量编译前的 fail-fast 检查（强制）

框架或产品级改动会让 Soong 重新规划近十万步、跑一个半小时。下面两项各只要几分钟，现在由 `image/aosp17.sh preflight --soong` 自动执行（脚本里的 failfast 段），`tools/cloud/build-image.sh`（以及封版轮的 `final-build.sh`）走的都是 `--soong`，正常构建不必手工再跑一遍。只有在跳过了 preflight 的场合才需要单独执行——续跑时 `.staged-ok` / `.openwsa-staged` 存在会跳过 stage 与 preflight，或手工只跑了不带 `--soong` 的 preflight：

```bash
# 1. SELinux：video_device 之类的 neverallow 只有在策略编译时才暴露
cd /data/builder/openwsa-aosp17
source build/envsetup.sh && lunch openwsa_x86_64-aosp_current-userdebug
m system_ext_sepolicy.cil

# 2. microG：预签名 APK 的压缩 dex / JNI 库、以及补丁能否编译
#    （构建里会跑到 check_prebuilt_presigned_apk.py 与 services）
m services
```

2026-12-03 的构建在 19:41 跑到 99% 才被 `neverallow` 拦下，白烧约一个半小时。另外固定 `OPENWSA_BUILD_JOBS=4`：16 核 / 64 GB 上 8 并发的 r8 各占 4 GB，会 OOM 并让内核进入数分钟的内存停顿，只能强制重启。

## 构建中断的处理

实例被停机或断电会留下四类残留。`tools/cloud/build-image.sh` 在 `.openwsa-building` 标记存在时会把它们一次处理掉；手工续跑则按下面逐项检查：

1. **0 字节中间产物**：`out/` 下的 `.o`、`.a`、`.so` 被写成空文件，ninja 仍视为最新，随后在无关模块上以 `undefined symbol` 链接失败（实测先报 AIDL 的 `BnInterceptor`，再报 perfetto 符号）。`build-image.sh` 在构建前会自动删除这些空文件。
2. **截断的 zip/jar 中间件**：metalava 的 `stubs.jar`、`*-stubs.srcjar`、combined jar 等被写成半截文件，ninja 视为最新，构建在 `zip: not a valid zip file` 处失败。续跑脚本会逐块 `testzip` 掉上一轮时间戳之后的 zip 类产物。
3. **未完成的 stage / preflight**：`.openwsa-staged`（或按变体的 `.openwsa-staged.<variant>`）存在时跳过 stage 与 preflight；强制重跑前先删掉。
4. **未复位的 per-project 补丁**：`preflight`/`build` 在整轮期间给 `image/patches` 的项目（`system/sepolicy`、`device/google/cuttlefish`、`frameworks/av`、`packages/modules/Connectivity`、`build/make`）以及 microG 的 `frameworks/base`、`frameworks/libs/binary_translation`（NativeBridge 解耦）打补丁/改写，正常退出会复位；硬停后这些项目是脏的，下一次 `preflight` 在 `git apply --check` 处失败。`build-image.sh` 与 `tools/cloud/final-build.sh` 会 `git reset --hard` + `clean -fdq` 复位它们。

排查手法：`find out -type f \( -name '*.o' -o -name '*.a' -o -name '*.so' \) -size 0 | wc -l`，非 0 就先清理。

## 本地 WHP 验收

在参考机上启动镜像做验收时，客机命令通道是主要的瓶颈：

1. **ttyS0 的命名管道归启动器所有。** `openwsa run` 启动后会连上 8250 串口做启动探测，`tools/m0/console.py` 同一个管道连不进去。要在客机里跑命令，用 `openwsa run --console-script <文件>`：启动完成后把追加到该文件的行写进 ttyS0（每条间隔 1.2 秒），客机输出落在 `<run_dir>/console-input.log`。需要一条不走 8250 的可靠通道时加 `--debug-shell`（virtio-console num=6 / `/dev/hvc5`），客机里 `su 0 sh -c 'setsid sh -c "exec sh </dev/hvc5 >/dev/hvc5 2>&1"' </dev/null` 之后用 `console.py pipeshell`。`--no-boot-probe` 现在不占用串口。把串口让给 `console.py` 后，这个管道只服务一个客户端，而且要尽早连：闲置太久（实测 35 分钟）客机串口输出会把管道写满，`console.py` 的写入直接阻塞；启动后 20 秒内连上即正常。`netshell` 的引导命令先 `setenforce 0`，与 SELinux 相关的判据要在通道里 `setenforce 1` 复测一次。
2. **8250 输入侧没有流控。** 连续写两行（命令与结束标记）时后一行会整行丢；`console.py` 的 `run` 已改成把命令与结束标记合并成一行发送，并重发缺失的标记。
3. **一次启动里别堆太多命令。** 实测连续十几条 `dumpsys`/`settings`/`pm` 之后，客机串口会整体静默（读线程仍在读、客机不再输出，`system_server` 与代理仍正常），此时重启实例继续。验收时把命令拆成小批，先取结论性输出再取细节。
4. **窗口截图**：gfxstream 的窗口用 `CopyFromScreen`（先 `SetWindowPos(HWND_TOPMOST)`）比 `PrintWindow` 可靠；运行久了宿主侧抓图会超时，放在一次性进程里重试。

## 构建机信息

| 事项 | 值 |
|---|---|
| 实例 | 原 `i-6wefrbu40sgfbfoxhtga` 已于 2026-12-06 释放；新实例 ID 由 `OPENWSA_ECS_INSTANCE`（或 `--instance`）传给脚本，脚本不再有默认值 |
| 地域 | `ap-northeast-1`，可用 `OPENWSA_ECS_REGION` 覆盖 |
| 登录 | `ssh -i <key> root@<ip>`；密钥用 `OPENWSA_SSH_KEY` 传给 `fetch-dist.py`。公网 IP 每次停机再启动都会变，以控制台为准 |
| 计费 | 公网按使用流量计费，峰值带宽由用户设定后不再改动。**不要选固定带宽**：编译数小时无流量也按小时收费 |
| 实例类型 | 抢占式：2026-12-03 收到过 `PreemptibleInstanceInterruption` 事件并被硬停，续跑脚本按中断处理 |
| 实例内权限 | 无 AccessKey，依赖实例 RAM 角色；未挂角色时元数据 `ram/security-credentials/` 返回 404，此时无法调带宽或停机 |
| 建机 | 控制台：Ubuntu 24.04、64 GB 内存、数据盘 ≥600 GB、PayByTraffic。先把仓库 rsync 到 `/data/builder/openwsa`，再 `sudo bash /data/builder/openwsa/tools/cloud/prep-build-host.sh --apply`：建 `builder`、复制 root 的 SSH 授权、把仓库交给 builder |
| 同步源码 | `OPENWSA_DIGITALIS_SOURCE=1 OPENWSA_REPO_JOBS=4 bash image/aosp17.sh sync /data/builder/openwsa-aosp17`（约 119 GiB，30 Mbps 下 9–10 小时） |
| 上传 | 仓库按文件 rsync（排除 `target/`、`.artifacts/`、`.work/`，不要 `git clone`，未提交的新文件会丢）；先在本机 `pwsh guest/agent/build-agent.ps1` 生成预编译包，再传 `kernel-dist/`、`.artifacts/openwsa-agent-prebuilts/`（对端放成 `/data/builder/agent-prebuilts`）、`microg-cache/` 到 `/data/builder/`。仓库里不再提交代理预编译包 |
| 构建目录 | `/data/builder`（独立 ext4 数据盘挂在 `/data`） |
| AOSP 源码 | `/data/builder/openwsa-aosp17` |
| 内核产物 | `/data/builder/kernel-dist` |
| 日志 | `/data/builder/logs/`（`final-build.sh` 默认写 `build-final.log`，`fetch-dist.py` 盯的就是它） |
| 构建命令 | 封版双变体：`su - builder -c 'setsid nohup /data/builder/openwsa/tools/cloud/final-build.sh >/dev/null 2>&1 &'`；单轮增量用 `tools/cloud/build-image.sh` |
| 收尾 | `python tools/cloud/fetch-dist.py --log /data/builder/logs/build-final.log --dest .artifacts/image-final --seed-bundle .artifacts/image-final/seed-bundle.tar.gz --stop` |

没有云实例时走本机 WSL2：`tools/cloud/windows-build-host.ps1` 把 Windows 主机准备成 WSL2 构建机（OpenSSH/Tailscale、可选功能、Ubuntu、依赖与 `repo`），`tools/cloud/final-build-local.sh` 顺序跑两个变体——每个变体之间把 dist 移出 `out/` 并删树。默认输入路径：`~/openwsa-aosp17`、`~/openwsa-kernel-dist`、`~/openwsa-agent-prebuilts`、`~/.cache/openwsa/microg`；准备与回退细节见 [tools/cloud/README.md](tools/cloud/README.md#本机封版没有云实例)。
