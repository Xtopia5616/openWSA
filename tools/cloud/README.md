# 云构建机工具

本目录有三个脚本：

- `ecs-bandwidth.py`：读写阿里云 ECS 实例的公网带宽与开关机状态。
- `build-image.sh`：在无人值守的构建机上跑或续跑一次完整镜像构建，中断后重复执行同一条命令即可。
- `fetch-dist.py`：在本机等一次云构建结束，把 dist 拉回来校验，可选地停机。

## 带宽与开关机

`ecs-bandwidth.py` 用于成本控制。OpenWSA 的 AOSP 构建跑在按使用流量计费的实例上，带宽峰值决定回传产物时要多久，开关机决定算力费用，所以这两件事都从命令行做，避免忘记。

只用标准库，构建机或本机都能直接跑。

## 凭据

按顺序查找：

1. `ALIYUN_ACCESS_KEY_ID` / `ALIYUN_ACCESS_KEY_SECRET`（可选 `ALIYUN_SECURITY_TOKEN`）
2. `ALIYUN_CREDENTIALS_FILE` 指定的 JSON，默认 `~/.aliyun/ak.json`，格式 `{"access_key_id": "...", "access_key_secret": "..."}`
3. 实例 RAM 角色（`http://100.100.100.200/latest/meta-data/ram/security-credentials/`）

第三种不需要在机器上存任何密钥，但只能在那台实例内部使用；从本机调用要用前两种。

需要的权限：`ecs:DescribeInstances`、`ecs:ModifyInstanceNetworkSpec`、`ecs:StartInstance`、`ecs:StopInstance`。

## 用法

```bash
python3 tools/cloud/ecs-bandwidth.py show         # 状态、当前带宽、计费方式
python3 tools/cloud/ecs-bandwidth.py stop         # 构建结束停实例
python3 tools/cloud/ecs-bandwidth.py start --wait-ssh  # 起实例并等到 sshd 可连，打印 ssh 目标
python3 tools/cloud/ecs-bandwidth.py show --instance i-xxx --region ap-northeast-1
```

停机后再启动公网 IP 会变，`--wait-ssh` 会等到实例 `Running` 且 22 端口可连，输出形如 `ssh root@8.x.x.x`，不用再去控制台抄地址。

`set <Mbps>` 仍可改峰值带宽，但按约定只在用户明确要求时使用，见下一节。

`show` 会打印 `InternetChargeType`：`PayByTraffic` 时空闲不计费，`PayByBandwidth` 时按小时计费，编译数小时没有流量也照样收钱。

## 约定

见仓库根目录 [AGENTS.md](../../AGENTS.md) 的成本控制一节，要点：

- 实例是 `PayByTraffic`，**峰值带宽本身不计费**，只按实际流量和算力收费。带宽档位设好就不要再反复切，保持当前档位跑完同步、构建、回传与验收。
- **带宽由用户在控制台调整**，代理不要主动改写 `InternetMaxBandwidthOut`；仅当用户明确要求时才用本脚本操作。
- 算力是主要支出，构建与回传结束后尽早 `stop` 停实例，且必须是**节能停机**：脚本显式传 `StoppedMode=StopCharging`，停完用 `show` 确认 `StoppedMode=StopCharging`（看到 `KeepCharging` 要重新停）。停机前确认产物已下载并校验。
- 账户余额不足时调带宽会返回 `InvalidAccountStatus.NotEnoughBalance`，此时保持现状并告知用户。

实例停机后公网 IP 会变，脚本按实例 ID 操作，不依赖 IP。

## 构建与续跑

`build-image.sh` 把 `image/aosp17.sh` 的 `stage`、`preflight`、`build` 串起来，并记住 `stage` 与 `preflight` 是否已经跑过（源码目录下的 `.openwsa-staged`）。构建机被停机或欠费打断后，重复同一条命令即可，不会重新 stage，ninja 从已有 `out/` 继续。

```bash
tools/cloud/build-image.sh --source "$HOME/openwsa-aosp17" \
                           --kernel-dist "$HOME/openwsa-kernel-dist" \
                           --log "$HOME/openwsa-build.log"
```

可选参数：`--product`（默认 `openwsa_x86_64`）、`--force-stage`（强制重跑 stage 与 preflight）、`--log`。环境变量 `OPENWSA_CCACHE` 未设置时默认开启 ccache。

构建完成后 `out/` 下会出现新的 `m2-dist.*` 目录，脚本最后一行会打印它的路径。

构建开始前会保留最新的、带 `SHA256SUMS` 的 `m2-dist.*` 并删掉更旧的（含失败留下的半成品）。一次完整 dist 约 13 GB，四轮批次就能把数据盘占到 90%；清掉之后 119 GB 的源码不再需要重同步。

硬停（抢占式回收、停机、断电）之后，下一次运行会按 `.openwsa-building` 标记的时间只校验那一轮的产物；正常续跑不再整盘扫描 `out/`，省约三分钟。

## 回传与停机

`fetch-dist.py` 盯构建日志，等 `build complete` 之后找到最新一个带 `SHA256SUMS` 的 `m2-dist.*`，把其中列出的文件拉到本机并逐个核对哈希；`--stop` 会在校验通过后按节能停机停实例。

```bash
python tools/cloud/fetch-dist.py \
    --log /data/builder/logs/build-b8.log \
    --dest .artifacts/image-batch8 --stop
```

- `cvd-host_package.tar.gz` 在历次构建里哈希一致（`3e648383…`）。脚本会先在 `--reuse-root`（默认 `.artifacts`）里找同名同哈希的文件，找到就直接复用，省掉 858 MB 的传输；找不到才下载。
- 构建失败时脚本以非零退出并打印日志尾部，**不会**停机——留出修完续跑的机会。
- 停机后会复核 `StoppedMode=StopCharging`；看到别的模式直接报错。
