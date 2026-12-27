# 云构建机工具

一次云构建按顺序用这些脚本：

- `prep-build-host.sh`：新建的 Ubuntu 24.04 构建机上检查并补齐 sysctl、依赖包、`builder` 账户、数据盘目录与文件句柄限额。
- `build-image.sh`：跑或续跑一次完整镜像构建，中断后重复执行同一条命令即可。
- `final-build.sh`：最终封版轮的无人值守驱动，双变体、固定并发与门禁、产物断言。
- `final-build-local.sh`：没有云实例时在本机跑同一轮封版：一个变体一次，产出搬出 `out/` 后清树。
- `windows-build-host.ps1`：把一台 Windows 10/11 主机做成可远程驱动的 WSL2 构建机（OpenSSH + Tailscale + 可选功能 + Ubuntu + 依赖），不依赖 winget 与 Microsoft Store。
- `fetch-dist.py`：在本机等一次云构建结束，把 dist 与火种包拉回来校验，可选地停机。
- `pack-seed-bundle.sh`：打包"本地离线火种包"（测试密钥、头文件、分区元数据）。
- `ecs-bandwidth.py`：读写阿里云 ECS 实例的公网带宽与开关机状态。

`b12-build.sh` 是上一轮封版（镜像版本 1.0.0）留下的历史脚本，只作记录，不要复用：里面的版本断言已经过时，新的一轮用 `final-build.sh`。

## Windows 主机上的 WSL2 构建机

手上只有一台 Windows 机器（包括租来的、不能重装系统的机器）时，`windows-build-host.ps1` 把它变成能跑 `final-build-local.sh` 的构建机。整条链路不用 winget，也不用 Microsoft Store：可选功能走 `Enable-WindowsOptionalFeature`，Ubuntu 用 cloud-images 的 rootfs 直接 `wsl --import`，WSL2 内核走 `wsl --update`，失败时退回微软的 kernel MSI。

```powershell
# 管理员 PowerShell。第一阶段改完访问路径与可选功能，然后停下等重启。
.\windows-build-host.ps1 -AuthorizedKey 'ssh-ed25519 AAAA... you@laptop'
# 重启之后
.\windows-build-host.ps1 -Phase Finish -DiskGiB 380
# 任何时候看状态
.\windows-build-host.ps1 -Phase Verify
```

脚本有意把**访问路径放在重启之前**：OpenSSH Server 设成自启并写入 `Administrators` 组的公钥（`C:\ProgramData\ssh\administrators_authorized_keys`，ACL 用 SID 收紧到 `Administrators` + `SYSTEM`，有公钥之后才关密码登录），再装 Tailscale（MSI 直下）作为不依赖运营商端口映射的第二条路。这样重启只是验证它们真的会自己回来，而不是赌。`-SkipSsh` / `-SkipTailscale` 可以只装一边。

四条前提必须清楚：

1. **只解决构建，不解决验收。** `openwsa` 与 WHP 验收要求 Windows 11 Build ≥ 22000（[ADR-0001](../../docs/adr/0001-windows-11-x86_64.md)），Windows 10 上 `doctor` 直接判不合格，镜像编出来也没有本机能开机验。脚本检测到 build < 22000 会明确警告。
2. **需要固件虚拟化。** `VirtualizationFirmwareEnabled` 为 `False` 时 WSL2 起不来，Windows 里无法补救，只能改 BIOS。Xeon E5 v3/v4 这类平台不在 Windows 11 支持列表里，升系统这条路不通。
3. **单个 ext4 VHDX 装下源码树与 `out/`**，所以只能顺序出变体：`final-build-local.sh` 每建完一个变体就把 dist 搬出 `out/` 再清树。同时保留两套 `out/` 要 232 GB，512 GB 的盘放不下。
4. **盘上约需 330 GiB 空闲**：源码树 180 GiB + 单变体 `out/` 116 GiB + dist 12 GiB + 余量。脚本按 `-RootDir` 所在卷的实际空闲下调 `-DiskGiB` 并告警。

依赖包、`repo`、非特权 user namespace 的 sysctl 与 `resize2fs` 都在 `-Phase Finish` 里一并做完，最后打印访问状态与 `uname -r`、`nproc`、内存、`df -h /`。`uname -r` 带 `microsoft-standard` 才说明是 WSL2。每次运行的完整日志落在 `<RootDir>\setup-<时间戳>.log`。

Windows 侧与 Linux 侧是两个文件：`windows-build-host.ps1` 与 `windows-build-host.sh`，复制时必须放在同一目录（脚本用 `$PSScriptRoot` 找 .sh）。分开的原因是可移植性——shell 代码不进 here-string，副本里一旦有引号被改写，损坏的只会是那个 .sh，`bash -n` 与哈希校验能立刻发现，不会变成 PowerShell 解析错误。

下载源按可用性分工：Ubuntu rootfs 默认华为云镜像（`-RootfsUrl` 可换，国内几个镜像对同一路径返回 403，脚本会在华为云与南京大学镜像之间回退），apt 与 `repo` 工具默认清华镜像。这类机器通常只有国内出口、也不能在构建机上挂代理，所以不要依赖 GitHub 直连；AOSP 源码同步用镜像并降低并发：

```bash
OPENWSA_AOSP_MIRROR=https://mirrors.tuna.tsinghua.edu.cn/git/AOSP/ \
OPENWSA_REPO_JOBS=4 OPENWSA_DIGITALIS_SOURCE=1 bash image/aosp17.sh sync ~/openwsa-aosp17
```

Tailscale 需要登录 `login.tailscale.com`，国内一般不可达，所以默认不装，只有显式 `-WithTailscale` 才走那条路。OpenSSH Server 由 Windows Update 提供，装不上时脚本最多等 `-SshInstallTimeoutSec`（默认 180 秒）就跳过，不阻塞后续步骤；那种机器就从 RDP 驱动，构建任务用后台方式启动，断线不影响。

远程驱动的方式：`ssh administrator@<tailscale-ip>` 进去，用 `wsl -d Ubuntu-22.04 -- bash -lc '...'` 执行；长任务套 `setsid nohup ... </dev/null &`，断线不影响构建。

脚本默认导入 Ubuntu 22.04（`-Distro`/`-RootfsUrl` 可换）。AOSP 17 的基线是 Ubuntu 22.04+，云端流程用的 24.04 同样适用；按数据盘与镜像可用性选一个，不要在同一轮里混用。

## 带宽与开关机

`ecs-bandwidth.py` 用于成本控制。OpenWSA 的 AOSP 构建跑在按使用流量计费的实例上，带宽峰值决定回传产物时要多久，开关机决定算力费用，所以这两件事都从命令行做，避免忘记。

只用标准库，构建机或本机都能直接跑。实例 ID 不再写死在脚本里：`--instance` 或环境变量 `OPENWSA_ECS_INSTANCE`；区域默认 `ap-northeast-1`，可用 `OPENWSA_ECS_REGION` 改。上一台实例 `i-6wefrbu40sgfbfoxhtga` 已于 2026-12-06 释放，所以没有默认值，缺了会直接报错而不是去操作一台不存在的机器。

```bash
python3 tools/cloud/ecs-bandwidth.py show                 # 状态、带宽、计费方式
python3 tools/cloud/ecs-bandwidth.py start --wait-ssh     # 开机并等到 sshd 可连，打印 ssh 目标
python3 tools/cloud/ecs-bandwidth.py stop                 # 节能停机（StopCharging）
```

停机再启动后公网 IP 会变，`start --wait-ssh` 会等到实例 `Running` 且 22 端口可连并打印 `root@<ip>`，不用去控制台抄地址。

## 凭据

按顺序查找：

1. `ALIYUN_ACCESS_KEY_ID` / `ALIYUN_ACCESS_KEY_SECRET`（可选 `ALIYUN_SECURITY_TOKEN`）
2. `ALIYUN_CREDENTIALS_FILE` 指定的 JSON，默认 `~/.aliyun/ak.json`，格式 `{"access_key_id": "...", "access_key_secret": "..."}`
3. 实例 RAM 角色（`http://100.100.100.200/latest/meta-data/ram/security-credentials/`）

第三种不需要在机器上存任何密钥，但只能在那台实例内部使用；从本机调用要用前两种。

需要的权限：`ecs:DescribeInstances`、`ecs:ModifyInstanceNetworkSpec`、`ecs:StartInstance`、`ecs:StopInstance`。

## 建机

实例、数据盘、安全组在控制台决定（按流量计费、Ubuntu 24.04、64 GB 内存、数据盘 ≥600 GB）。准备分两步，因为建机脚本本身在仓库里：

```bash
# 1. 先把仓库按文件传到数据盘：本地未提交的修改和新文件都在里面，
#    git clone 只能拿到已提交内容，会丢文件。
rsync -a --exclude target --exclude .artifacts --exclude .work ./ \
    root@<ip>:/data/builder/openwsa/

# 2. 再在机器上配环境：建 builder 账户、复制 root 的 SSH 授权、把仓库交给 builder
ssh root@<ip> 'bash /data/builder/openwsa/tools/cloud/prep-build-host.sh --apply'
```

它写 `/etc/sysctl.d/99-openwsa-userns.conf`（Ubuntu 24.04 的非特权 user namespace 限制会让每条编译打印 `Build sandboxing disabled`，Trusty 目标直接失败）、文件句柄与 inotify 限额，装缺的包（`ccache`、`lz4`、`repo` 与 AOSP 构建依赖），建 `builder` 账户并把家目录放在 `/data`，创建 `openwsa-aosp17`、`kernel-dist`、`agent-prebuilts`、`microg-cache`、`logs` 目录，并把仓库与 root 的 `authorized_keys` 交给 `builder`。不带 `--apply` 只检查，不改任何东西。

它不分区、不格式化、不挂载：`/data` 不是独立 ext4 数据盘（或余量不够）时，`--apply` 在建账户、建目录之前就退出，因为脚本格式化错盘不可恢复。

## 同步与上传

源码同步要在上机后做一次，且 Digitalis 的集成方式**必须在同步前决定**：

```bash
su - builder -c '
  export OPENWSA_DIGITALIS_SOURCE=1 OPENWSA_REPO_JOBS=4
  cd /data/builder/openwsa
  bash image/aosp17.sh sync /data/builder/openwsa-aosp17'
```

`OPENWSA_REPO_JOBS=4` 是实测值，更高并发会被 Googlesource 以 `HTTP 429` 拒绝。整棵树约 119 GiB 下载、179 GiB 落盘，30 Mbps 下光同步就要 9–10 小时：先算窗口再开机。

同步后上传三样本地产物（都不在版本库里，用 `builder@<ip>`）：

- `kernel-dist/`：`image/kernel.sh` 的输出目录，`final-build.sh` 会检查 `bzImage`、`kernel-release.txt`、`kernel.config`、`modules.builtin` 与两处 `.ko`（顶层虚拟设备模块、`system_dlkm/` 的 GKI 模块）；
- `agent-prebuilts/`：`guest/agent/make-agent-prebuilts.ps1` 的输出（`.artifacts/openwsa-agent-prebuilts/`），含 `SHA256SUMS` 与 `sepolicy/`；
- `microg-cache/`：`image/microg/fetch.py` 下载并校验过的 APK，免得 `stage` 时在构建机上再依赖 GitHub。

```bash
rsync -a kernel-dist/ builder@<ip>:/data/builder/kernel-dist/
rsync -a .artifacts/openwsa-agent-prebuilts/ builder@<ip>:/data/builder/agent-prebuilts/
rsync -a <microG 缓存目录>/ builder@<ip>:/data/builder/microg-cache/
```

## 构建与续跑

`build-image.sh` 把 `image/aosp17.sh` 的 `stage`、`preflight`、`build` 串起来，并记住 `stage` 与 `preflight` 是否已经跑过（源码目录下的 `.openwsa-staged*` 戳，每个变体一份）。构建机被停机或欠费打断后，重复同一条命令即可，不会重新 stage，ninja 从已有 `out/` 继续。

```bash
tools/cloud/build-image.sh --source "$HOME/openwsa-aosp17" \
                           --kernel-dist "$HOME/kernel-dist" \
                           --agent "$HOME/agent-prebuilts" \
                           --variants user,userdebug \
                           --log "$HOME/openwsa-build.log"
```

可选参数：`--product`（默认 `openwsa_x86_64`）、`--force-stage`（强制重跑 stage 与 preflight）、`--no-microg`、`--log`。环境变量 `OPENWSA_CCACHE` 未设置时默认开启 ccache，因此 `ccache` 是构建机的硬依赖。

`--variants user,userdebug` 从同一棵源码树依次构建两个变体：stage 只跑一次，preflight 与 dist 各一份，产物分别移到 `out/dist-user` 与 `out/dist-userdebug`（各自带 `SHA256SUMS`）。两个变体共用 `out/`，磁盘要按两套算。

构建开始前会保留最新的、带 `SHA256SUMS` 的 `m2-dist.*` 并删掉更旧的（含失败留下的半成品）。一次完整 dist 约 13 GB，旧批次残留会把数据盘吃掉几十 GB；清掉之后 119 GB 的源码不再需要重同步。

硬停（抢占式回收、停机、断电）之后，下一次运行会按 `.openwsa-building` 标记的时间只校验那一轮的产物，并复位被补丁弄脏的 AOSP 项目；正常续跑不再整盘扫描 `out/`，省约三分钟。

## 停机后续跑

实例被停机或中途收工后，下次续跑的顺序是：

1. `python tools/cloud/ecs-bandwidth.py start --wait-ssh` 开机并拿到新的 `root@<ip>`；
2. 重跑封版命令 `su - builder -c 'setsid nohup /data/builder/openwsa/tools/cloud/final-build.sh >/dev/null 2>&1 &'`（stage/preflight 会按 `--force-stage` 重跑，ninja 从已有 `out/` 继续）；
3. 在本机重跑 `fetch-dist.py`：实例 ID 从 `OPENWSA_ECS_INSTANCE` 读，公网 IP 由脚本解析，不用手工抄地址。

`fetch-dist.py` 只在带 `--stop` 时动实例；只想看进度时用 `--host root@<ip>` 即可，不需要阿里云凭据。

## 最终封版构建

`final-build.sh` 是这一轮封版用的驱动，在 `build-image.sh` 外面加了一层"不合格就别开始"的检查：

- 固定 `OPENWSA_BUILD_JOBS=4`（16 核 / 64 GB 上 8 并发的 r8 会 OOM）、`OPENWSA_CCACHE=1`，并导出 `OPENWSA_REQUIRE_{DIGITALIS,AGENT,MICROG}=1`：缺任何一样会直接失败，而不是静默产出降级镜像；
- 断言 `ro.openwsa.image.version=1.1.0`、外接摄像头配置与 `.v4l2` provider 开关、`openwsa.rc` 的 NativeBridge 解耦与 `binfmt_misc` 挂载、`guest/sharefs`、Wi-Fi 上报补丁、四个 Codec2 组件；
- 确认 AOSP 树是按 `OPENWSA_DIGITALIS_SOURCE=1` 同步的（`.repo/local_manifests/openwsa-digitalis.xml` 存在），否则只能整树重同步；
- 检查数据盘余量、`ccache`/`flock`/`lz4`、userns sysctl，并复位上次残留的补丁；
- 构建后逐个变体 `sha256sum -c SHA256SUMS`，确认 ZIP、`cvd-host_package.tar.gz`、`source-manifest.xml` 都在。

```bash
su - builder -c 'setsid nohup /data/builder/openwsa/tools/cloud/final-build.sh >/dev/null 2>&1 &'
```

日志默认 `/data/builder/logs/build-final.log`，结尾打印 `===== final build complete ... =====`，本机的 `fetch-dist.py` 等这一行。内层 `build-image.sh` 的完成标记被改名成 `build-image complete`，避免两套变体一建完就被当成整个封版轮结束；两套 dist 的逐项断言通过后才会出现最终标记。起跑前它要求数据盘至少有 300 GiB 空闲（`OPENWSA_MIN_FREE_GIB` 可调）。

`OPENWSA_VARIANTS=user` 只跑一个变体：门禁与产物断言不变，空闲门限降到 150 GiB，日志末尾不再打印 `fetch-dist.py` 的提示。

## 本机封版（没有云实例）

没有云构建机时，同一轮封版用 `final-build-local.sh` 在本机跑。它按变体逐个调用 `final-build.sh`，全部门禁照旧，只在两个变体之间把 dist 搬到停放目录、再删掉 `out/`：

```bash
bash tools/cloud/final-build-local.sh                     # user，然后 userdebug
OPENWSA_VARIANTS=userdebug bash tools/cloud/final-build-local.sh   # 只跑一个
```

之所以要拆开跑：两个变体的 `out/` 约 232 GB，源码树约 230 GB，512 GB 的盘放不下两套；单变体只占约 116 GB。代价是第二个变体是冷编（约 2 小时），收益是不用回传、产物就在本机、验收可以马上做。

- 产出停放在 `OPENWSA_DIST_PARK`（默认 `~/openwsa-dists`），停放目录要留在同一块 VHDX 上，跨 9p 搬 13 GB 又慢又占地方；
- 每个变体开跑前检查 `OPENWSA_MIN_FREE_GIB`（默认 150）空闲，不够就直接退出；
- 删 `out/` 不会影响下一步：`final-build.sh` 本来就带 `--force-stage`，每个变体都会重跑 stage 与 preflight（几分钟），戳文件在源码目录里，删不删都一样；
- 想留第一套的增量缓存（一个变体占 116 GB，两套就是 232 GB）用 `OPENWSA_KEEP_OUT=1`，只有盘够大时才用。

构建输入要在 WSL 里各就各位，默认路径与 `final-build-local.sh` 一致：

| 输入 | 默认路径 | 做法 |
|---|---|---|
| 仓库 | `/mnt/d/.../openWSA` | 直接用 Windows 侧的检出；脚本只读，构建日志与产物都在 WSL 内 |
| AOSP 树 | `~/openwsa-aosp17` | `OPENWSA_DIGITALIS_SOURCE=1 ... aosp17.sh sync`，必须含 Digitalis 本地清单 |
| 内核产物 | `~/openwsa-kernel-dist` | 指向 `image/kernel.sh` 的 dist 目录；可用符号链接，先 `bash image/kernel.sh verify <dir>` |
| 代理预编译 | `~/openwsa-agent-prebuilts` | `make-agent-prebuilts.ps1 -Out` 的输出，`sha256sum -c SHA256SUMS` 通过 |
| microG 缓存 | `~/.cache/openwsa/microg` | 有外网时 `python3 image/microg/fetch.py ~/.cache/openwsa/microg`；无外网先在有网机器取好再拷入 |

`OPENWSA_KERNEL_DIST`、`OPENWSA_AGENT_DIR`、`OPENWSA_MICROG_CACHE` 都可以覆盖默认值。microG 缓存缺失且构建机连不上 GitHub 时，`stage` 会在下载处失败，不会静默产出不带 microG 的镜像。


## 回传与停机

`fetch-dist.py` 盯构建日志，等 `build complete` 之后收集**本轮**产出的 dist（`out/m2-dist.*` 与 `out/dist-<variant>` 两种布局都认），逐个拉到本机并核对哈希，可选地停机并拉火种包。

```bash
python tools/cloud/fetch-dist.py \
    --log /data/builder/logs/build-final.log \
    --dest .artifacts/image-final \
    --seed-bundle .artifacts/image-final/seed-bundle.tar.gz \
    --stop
```

- 只有一个 dist 时保持 `--dest` 扁平布局；`--variants` 的两套会落到 `--dest/dist-user`、`--dest/dist-userdebug`，互不覆盖。
- `cvd-host_package.tar.gz` 在历次构建里哈希一致（`3e648383…`）。脚本会先在 `--reuse-root`（默认 `.artifacts`）里找同名同哈希的文件，找到就直接复用，省掉 858 MB 的传输；找不到才下载。
- `--seed-bundle` 在停机前调用构建机上的 `pack-seed-bundle.sh`，拉回 tar.gz 并核对远程/本地哈希。计划要求停机前取回火种包，所以 `--stop` 而没给 `--seed-bundle` 时会打印提醒。
- 构建失败时脚本以非零退出并打印日志尾部，**不会**停机——留出修完续跑的机会。
- 默认等 720 分钟（冷构建比增量长得多）。超时且带 `--stop` 时照样停机：中断只损失一次续跑，闲置实例按小时计费；不想停用 `--no-stop-on-timeout`。超时不会拉火种包（产物树还没齐），需要时先保实例再续跑一次构建。
- 停机后会复核 `StoppedMode=StopCharging`；看到别的模式直接报错。

SSH 密钥默认 `$OPENWSA_SSH_KEY`，其次是之前批次用的 `~/.ssh/id_ed25519_zhixin`，再其次是 `~/.ssh/id_ed25519`；实例重建后换了密钥就显式传 `--key`。本机需要有 OpenSSH 客户端（Windows 的"OpenSSH 客户端"可选功能即可）。

## 火种包

`pack-seed-bundle.sh` 从构建机收集封版后本地重打包要用的东西（约百 MB）：

- `keys/product/`、`keys/apex/`：AOSP 公开测试密钥，含 `frameworks/av/apex/com.android.media.swcodec.{pk8,x509.pem,pem}`——本地重签 APEX 用的就是这把；
- `sysroot/`：`libc++.so`、`liblog.so`、Codec2 头文件等，供本机 NDK 编译二进制兼容的 `.so`；
- `metadata/`：`misc_info.txt`、`super_empty.img` 与各分区 `*_file_contexts`，供 `lpunpack`/`lpmake` 单分区重打包。

```bash
bash tools/cloud/pack-seed-bundle.sh --source /data/builder/openwsa-aosp17 \
                                     --out /data/builder/seed-bundle
```

必收项（`build/make/target/product/security` 的 platform/testkey、`frameworks/av/apex` 的 swcodec 三件套、`misc_info.txt`、`super_empty.img`）缺失时脚本以非零退出，不会产出一个看起来完整、本地重打包时才发现缺料的 tar；可选缺失（部分 sysroot 库、file_contexts）写进包里的 `partial.txt`，`fetch-dist.py` 会打印出来。`--allow-partial` 只警告不失败；`--force` 允许覆盖一个不是火种包的已有目录（脚本是构建机上唯一会递归删除的脚本，默认拒绝危险路径）。

一般不用手工跑：`fetch-dist.py --seed-bundle` 会在停机前代劳。拿到火种包后，本地单分区重打包用 [image/repack-partition.sh](../../image/repack-partition.sh)，`libndk_translation` 注入用 [tools/compat/install-libndk.sh](../../tools/compat/install-libndk.sh)。

## 约定

见仓库根目录 [AGENTS.md](../../AGENTS.md) 的成本控制一节，要点：

- 实例是 `PayByTraffic`，**峰值带宽本身不计费**，只按实际流量和算力收费。带宽档位设好就不要再反复切，保持当前档位跑完同步、构建、回传与验收。
- **带宽由用户在控制台调整**，代理不要主动改写 `InternetMaxBandwidthOut`；仅当用户明确要求时才用本脚本操作。
- 算力是主要支出，构建与回传结束后尽早 `stop` 停实例，且必须是**节能停机**：脚本显式传 `StoppedMode=StopCharging`，停完用 `show` 确认 `StoppedMode=StopCharging`（看到 `KeepCharging` 要重新停）。停机前确认产物已下载并校验。
- 账户余额不足时调带宽会返回 `InvalidAccountStatus.NotEnoughBalance`，此时保持现状并告知用户。

实例停机后公网 IP 会变，脚本按实例 ID 操作，不依赖 IP。
