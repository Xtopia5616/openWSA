#!/usr/bin/env python3
r"""驱动 crosvm 命名管道串口上的 Android console shell。

crosvm 在 Windows 上的两种串口用法不同：

* `hardware=serial,type=namedpipe`（ttyS0，8250）：只有输出。crosvm 的
  `create_system_type_serial_device` 忽略 input 参数，`Serial::read` 也从不读
  `in_stream`，宿主写进去的字节到不了客机。所以命令不能从 ttyS0 注入。
* `hardware=virtio-console,type=namedpipe`（/dev/hvcN）：有完整的输入线程
  （`device_virtio_console/src/sys/windows.rs`），可以读写。

Android 的 console shell 绑在 `androidboot.console` 指定的设备上。Cuttlefish
镜像把它写在 initrd 尾部的 bootconfig 里（ttyS0），要挪到 hvc0 需要改写
bootconfig（见 `initrd-bootconfig.py`），然后这样启动：

    crosvm run ... \
      --serial hardware=virtio-console,num=1,type=namedpipe,path=\\.\pipe\cf-console,console=true

本脚本作为管道客户端连上去，按行执行指令：

  send <text>            向控制台发送一行（不等待）
  run <command>          发一条命令，用独占标记行取出它的输出
  wait <seconds>         等待
  expect <regex>         等输出里出现匹配（默认 120 秒，可加 --timeout N）
  echo <text>            只在本地记录一行
  quit                   结束驱动

每条 `run` 的输出前会带一行 `[console] $ 命令  (t=NN.Ns)`，t 是从本进程启动
算起的秒数，用于给启动测量打时间点。
"""
import argparse
import os
import re
import sys
import threading
import time

KERNEL_LINE = re.compile(r"^\s*\[\s*\d+\.\d+\]")
PROMPT = re.compile(r"^\s*console:/\s*[#$]\s?")
PROMPT_INLINE = re.compile(r"console:/\s*[#$]\s?")


class Console:
    def __init__(self, path: str, log_path: str | None, timeout_s: float = 300.0):
        self.text = ""
        self.cursor = 0
        self.lock = threading.Lock()
        self.started = time.monotonic()
        deadline = time.time() + timeout_s
        while True:
            try:
                self.pipe = open(path, "r+b", buffering=0)
                break
            except OSError:
                if time.time() > deadline:
                    raise SystemExit(f"无法连接到串口管道 {path}")
                time.sleep(0.05)
        self.log = open(log_path, "a", encoding="utf-8") if log_path else None
        threading.Thread(target=self._read_loop, daemon=True).start()

    def elapsed(self) -> float:
        return time.monotonic() - self.started

    def _read_loop(self) -> None:
        while True:
            try:
                chunk = self.pipe.read(4096)
            except OSError:
                return
            if not chunk:
                return
            text = chunk.decode("utf-8", "replace")
            with self.lock:
                self.text += text
            sys.stdout.write(text)
            sys.stdout.flush()
            if self.log:
                self.log.write(text)
                self.log.flush()

    def send(self, line: str) -> None:
        # 一行一行写，给客机的 tty 缓冲留出取走的时间。
        self.pipe.write((line + "\n").encode())
        time.sleep(0.15)

    def wait_line(self, token: str, timeout: float) -> int:
        """等一条只含 token 的输出行，返回它的起始偏移；超时返回 -1。"""
        rx = re.compile(r"(?m)^[^\S\r\n]*" + re.escape(token) + r"[^\S\r\n]*\r?$")
        deadline = time.time() + timeout
        while time.time() < deadline:
            with self.lock:
                m = rx.search(self.text, self.cursor)
                if m:
                    self.cursor = m.end()
                    return m.start()
            time.sleep(0.05)
        return -1

    def wait_for(self, pattern: str, timeout: float) -> bool:
        rx = re.compile(pattern, re.MULTILINE)
        deadline = time.time() + timeout
        while time.time() < deadline:
            with self.lock:
                if rx.search(self.text, self.cursor):
                    return True
            time.sleep(0.1)
        return False


_run_counter = 0


def clean_chunk(chunk: str, command: str) -> str:
    lines = []
    for line in chunk.replace("\r", "").split("\n"):
        line = line.rstrip()
        if not line:
            continue
        line = PROMPT.sub("", line)
        line = PROMPT_INLINE.sub("", line)
        if not line.strip():
            continue
        if KERNEL_LINE.match(line):
            continue
        if line.strip() == command.strip():
            continue
        if re.fullmatch(r"echo B\d+Z|echo E\d+Z|B\d+Z|E\d+Z", line.strip()):
            continue
        lines.append(line)
    return "\n".join(lines)


def run_command(con: "Console", command: str, timeout: float = 120.0) -> tuple[bool, str]:
    """执行一条命令并返回它的输出（去掉内核日志、提示符与命令回显）。"""
    global _run_counter
    _run_counter += 1
    n = _run_counter
    begin, end = f"B{n}Z", f"E{n}Z"

    # 标记行必须作为命令的输出出现，而不是命令回显。客机 tty 偶尔会丢掉启动阶段
    # 的最初几行，所以标记行允许重发。
    for _ in range(4):
        con.send(f"echo {begin}")
        if con.wait_line(begin, 15) >= 0:
            break
    else:
        return False, ""

    start = con.cursor
    con.send(command)
    con.send(f"echo {end}")
    end_pos = con.wait_line(end, timeout)
    if end_pos < 0:
        return False, ""
    with con.lock:
        chunk = con.text[start:end_pos]
    return True, clean_chunk(chunk, command)


def execute(con: Console, line: str, default_timeout: float) -> tuple[bool, bool]:
    line = line.strip()
    if not line or line.startswith("#"):
        return True, False
    verb, _, rest = line.partition(" ")
    if verb == "send":
        print(f"\n[console] >>> {rest}", flush=True)
        con.send(rest)
        return True, False
    if verb == "run":
        ok, output = run_command(con, rest, default_timeout)
        print(f"\n[console] $ {rest}  (t={con.elapsed():.1f}s)", flush=True)
        print(output, flush=True)
        print(f"[console] {'ok' if ok else 'TIMEOUT'}", flush=True)
        return ok, False
    if verb in ("wait", "sleep"):
        time.sleep(float(rest))
        return True, False
    if verb == "echo":
        print(f"[console] {rest}", flush=True)
        return True, False
    if verb == "expect":
        pattern, _, opts = rest.partition(" --timeout ")
        timeout = float(opts) if opts else default_timeout
        ok = con.wait_for(pattern, timeout)
        print(f"\n[console] {'ok' if ok else 'TIMEOUT'}: {pattern}", flush=True)
        return ok, False
    if verb == "quit":
        return True, True
    print(f"[console] 未知指令：{line}", flush=True)
    return False, False


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("pipe")
    ap.add_argument("script", nargs="?")
    ap.add_argument("--log")
    ap.add_argument("--watch")
    ap.add_argument("--timeout", type=float, default=120.0)
    args = ap.parse_args()

    con = Console(args.pipe, args.log)
    failed = 0

    if args.script:
        with open(args.script, encoding="utf-8") as f:
            for line in f:
                ok, stop = execute(con, line, args.timeout)
                if not ok:
                    failed += 1
                if stop:
                    return 1 if failed else 0

    if args.watch:
        print(f"[console] 监听 {args.watch}，追加指令继续；写 quit 结束。", flush=True)
        offset = 0
        while True:
            if os.path.exists(args.watch):
                with open(args.watch, encoding="utf-8") as f:
                    f.seek(offset)
                    while True:
                        line = f.readline()
                        if not line:
                            break
                        offset = f.tell()
                        ok, stop = execute(con, line, args.timeout)
                        if not ok:
                            failed += 1
                        if stop:
                            return 1 if failed else 0
            time.sleep(0.2)

    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
