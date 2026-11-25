#!/usr/bin/env python3
"""把 crosvm 的 logcat 命名管道（Cuttlefish 的 virtio-console num=3 → /dev/hvc2）落盘。

Cuttlefish 的 run_cvd 把 20 个 virtio-console 端口按固定顺序交给 crosvm，其中
num=3 是 logcat、num=1 是内核日志。crosvm 在 Windows 上只实现输出，本轮就不用输入，
所以 logcat 是一条现成的只读观测通道：宿主要一直读，否则管道缓冲区满了会把客机的
写入阻塞住。

用法（与 run-direct.ps1 -LogcatPipe 配合）：

    python tools/m0/logcat-host.py \\\\.\\pipe\\cf-logcat --out .m0/logs/xxx/logcat.log

每行前面加 `[t=NN.Ns]`，是相对本进程启动的秒数，用来给"冷启动到可操作"打点。
"""
import argparse
import os
import sys
import time


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("pipe")
    ap.add_argument("--out", required=True)
    ap.add_argument("--connect-timeout", type=float, default=120.0)
    args = ap.parse_args()

    started = time.monotonic()
    deadline = time.time() + args.connect_timeout
    pipe = None
    while True:
        try:
            pipe = open(args.pipe, "rb", buffering=0)
            break
        except OSError:
            if time.time() > deadline:
                print(f"logcat-host: cannot open {args.pipe}", file=sys.stderr)
                return 1
            time.sleep(0.05)

    os.makedirs(os.path.dirname(os.path.abspath(args.out)), exist_ok=True)
    with open(args.out, "ab") as sink:
        sink.write(f"# logcat-host connected at t={time.monotonic() - started:.1f}s\n".encode())
        sink.flush()
        pending = b""
        while True:
            try:
                chunk = pipe.read(65536)
            except OSError:
                break
            if not chunk:
                break
            stamp = time.monotonic() - started
            pending += chunk
            while b"\n" in pending:
                line, _, pending = pending.partition(b"\n")
                sink.write(f"[t={stamp:7.1f}s] ".encode() + line + b"\n")
            sink.flush()
    print("logcat-host: pipe closed", file=sys.stderr)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
