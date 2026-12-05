#!/usr/bin/env python3
r"""驱动 crosvm 客机里的 Android console shell，并把它升级成一条可靠的 TCP 通道。

控制台在 ttyS0（`hardware=serial,num=1,type=namedpipe`）。宿主到客机的输入走
`vmm/crosvm/0009-windows-serial-input.patch` 在设备侧装的一条阻塞重叠读线程
（`devices/src/serial/sys/windows.rs`），`arch` 里原来那条 20 ms 轮询读者已删；
`--serial` 不能带 `stdin=true`，否则这条读者不会启动。8250 的输入侧没有流控，
内核日志又和命令回显混在一起，连续发命令时会丢字节、截断命令，所以 ttyS0 只用来
做一件事：
在客机里拉起一个反连宿主的 shell（toybox `nc HOST PORT sh`）。客机经 slirp 出网，
宿主上的监听地址是本机的局域网地址（crosvm 默认不编进
`guest-to-host-net-loopback`，10.0.2.2 到不了宿主的 127.0.0.1）。

TCP 通道建立后，`run` 与 `capture` 都走它：没有回显、没有内核日志、不丢字节，
可以连续执行任意多条命令，也能取回二进制（截图）。

指令（脚本文件每行一条，`#` 开头为注释）：

  netshell [IP]          经 ttyS0 拉起反连 shell（顺带把 buried_eth0 改回 eth0 拉起）；
                         IP 缺省时取宿主默认路由出口的地址
  pipeshell [PATH]       连接 `-ShellPipe` 那条 virtio-console（客机 /dev/hvc5）上的 shell，
                         PATH 缺省为 \\.\pipe\cf-sh；握手成功后 run/capture 走它
  waitinput [秒]         反复往 ttyS0 发探测行，直到回显出现（输入通路真的可用）再返回；
                         8250 的输入在客机输出拥挤时会整行丢失，先探到通再做后续动作
  sendx <regex> <text>   send text，直到 ttyS0 输出匹配 regex；最多 8 次
  send <text>            向 ttyS0 发送一行（不等待）
  run <command>          执行命令并打印输出；有 hvc/TCP 通道时走通道，否则走 ttyS0
  capture <path> <cmd>   执行输出二进制到 stdout 的命令（自动包一层 base64），
                         解码后写到宿主上的 path；用于 `screencap -p` 取回画面
  wait <seconds>         等待
  expect <regex>         等 ttyS0 输出里出现匹配（默认 120 秒，可加 --timeout N）
  until <s> <regex> <cmd>  每 5 秒执行一次 cmd，直到输出匹配 regex 或超过 s 秒
  echo <text>            只在本地记录一行
  quit                   结束驱动

每条 `run` 的输出前会带一行 `[console] $ 命令  (t=NN.Ns)`，t 是从本进程启动
算起的秒数，用于给启动测量打时间点。
"""
import argparse
import base64
import codecs
import os
import re
import socket
import sys
import threading
import uuid
from pathlib import Path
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
        deadline = time.monotonic() + timeout_s
        while True:
            try:
                self.pipe = open(path, "r+b", buffering=0)
                break
            except OSError:
                if time.monotonic() > deadline:
                    raise SystemExit(f"无法连接到串口管道 {path}")
                time.sleep(0.05)
        self.log = open(log_path, "a", encoding="utf-8") if log_path else None
        self.reader = threading.Thread(target=self._read_loop, daemon=True)
        self.reader.start()

    def elapsed(self) -> float:
        return time.monotonic() - self.started

    def _read_loop(self) -> None:
        decoder = codecs.getincrementaldecoder("utf-8")(errors="replace")
        while True:
            try:
                chunk = self.pipe.read(4096)
            except OSError as e:
                print(f"\n[console] 串口读取失败：{e}", flush=True)
                return
            if not chunk:
                print("\n[console] 串口读到 EOF（对端关闭了管道）", flush=True)
                return
            text = decoder.decode(chunk)
            with self.lock:
                self.text += text
            sys.stdout.write(text)
            sys.stdout.flush()
            if self.log:
                self.log.write(text)
                self.log.flush()

    def send(self, line: str) -> None:
        # 一次写整行：crosvm 的串口读取线程按每次 ReadFile 的返回交付字节，
        # 逐字节写会把它拆成很多次 1 字节的读取（见 vmm/crosvm/README.md 的串口一节）。
        self.pipe.write((line + "\n").encode())
        time.sleep(0.2)

    def probe_boot(self, timeout: float) -> bool:
        """Check the guest property even when printk is quiet."""
        token = "OWBOOT" + uuid.uuid4().hex[:8]
        half = len(token) // 2
        command = f'[ "$(getprop sys.boot_completed)" = 1 ] && echo {token[:half]}""{token[half:]}'
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            with self.lock:
                self.cursor = len(self.text)
            self.send(command)
            if self.wait_line(token, min(2, max(0, deadline - time.monotonic()))) >= 0:
                print("\n[console] guest sys.boot_completed=1", flush=True)
                return True
        return False

    def wait_line(self, token: str, timeout: float) -> int:
        """等一条只含 token 的输出行，返回它的起始偏移；超时返回 -1。"""
        rx = re.compile(r"(?m)^[^\S\r\n]*" + re.escape(token) + r"[^\S\r\n]*\r*\n")
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            with self.lock:
                m = rx.search(self.text, self.cursor)
                if m:
                    self.cursor = m.end()
                    return m.start()
            time.sleep(0.05)
        return -1

    def wait_for(self, pattern: str, timeout: float) -> bool:
        rx = re.compile(pattern, re.MULTILINE)
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            with self.lock:
                if rx.search(self.text, self.cursor):
                    return True
            time.sleep(0.1)
        return False


class NetShell:
    """客机里 `nc HOST PORT sh` 反连过来的 shell。

    sh 的 stdin 不是终端：没有提示符、没有回显，输出按字节原样到达。每条命令后面
    跟一行带序号与退出码的结束标记，读到标记即为结束。
    """

    def __init__(self, sock: socket.socket):
        self.sock = sock
        self.buf = b""
        self.counter = 0

    def run(self, command: str, timeout: float) -> tuple[bool, str]:
        self.counter += 1
        marker = f"__OWSA_END_{self.counter}_"
        # 标记用 printf 拼出来，命令文本里就不会出现完整的标记串。
        script = f"{{ {command}\n}} </dev/null 2>&1; printf '\\n%s%s__\\n' '{marker}' \"$?\"\n"
        self.sock.sendall(script.encode())
        rx = re.compile(rb"\n" + re.escape(marker.encode()) + rb"(\d+)__\n")
        deadline = time.monotonic() + timeout
        while True:
            m = rx.search(self.buf)
            if m:
                out, self.buf = self.buf[: m.start()], self.buf[m.end():]
                return m.group(1) == b"0", out.decode("utf-8", "replace")
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                return False, self.buf.decode("utf-8", "replace")
            self.sock.settimeout(min(remaining, 5.0))
            try:
                chunk = self.sock.recv(1 << 16)
            except socket.timeout:
                continue
            if not chunk:
                return False, "[连接已断开]"
            self.buf += chunk


class PipeShell:
    """客机里 `/dev/hvcN` 另一端的 shell，宿主通过同一个命名管道读写。

    virtio-console 的 Windows 实现有完整的输入线程，输入不会被 8250 那套
    输出拥挤时的丢字节影响；客机里用 `exec sh </dev/hvc5 >/dev/hvc5 2>&1 &`
    把 shell 挂上去。sh 的 stdin/stdout 都不是终端，没有回显与提示符，所以
    每条命令后面跟一行带序号与退出码的结束标记。
    """

    def __init__(self, path: str, timeout_s: float = 120.0):
        deadline = time.monotonic() + timeout_s
        while True:
            try:
                self.pipe = open(path, "r+b", buffering=0)
                break
            except OSError:
                if time.monotonic() > deadline:
                    raise SystemExit(f"无法连接到通信管道 {path}")
                time.sleep(0.1)
        self.buf = b""
        self.lock = threading.Lock()
        self.counter = 0
        threading.Thread(target=self._read_loop, daemon=True).start()

    def _read_loop(self) -> None:
        while True:
            try:
                chunk = self.pipe.read(1 << 16)
            except OSError:
                return
            if not chunk:
                return
            with self.lock:
                self.buf += chunk

    def run(self, command: str, timeout: float) -> tuple[bool, str]:
        self.counter += 1
        marker = f"__OWSH_{self.counter}_"
        # 标记用 printf 拼出来，命令文本里就不会出现完整的标记串。
        script = f"{{ {command}\n}} </dev/null 2>&1; printf '\\n%s%s__\\n' '{marker}' \"$?\"\n"
        self.pipe.write(script.encode())
        rx = re.compile(rb"\n" + re.escape(marker.encode()) + rb"(\d+)__\n")
        deadline = time.monotonic() + timeout
        while True:
            with self.lock:
                m = rx.search(self.buf)
                if m:
                    out, self.buf = self.buf[: m.start()], self.buf[m.end():]
                    return m.group(1) == b"0", out.decode("utf-8", "replace")
            if time.monotonic() > deadline:
                with self.lock:
                    out, self.buf = self.buf, b""
                return False, "[超时] " + out.decode("utf-8", "replace")
            time.sleep(0.02)


def start_pipeshell(path: str, timeout: float = 60.0) -> PipeShell | None:
    try:
        shell = PipeShell(path, timeout)
    except SystemExit as e:
        print(f"[console] {e}", flush=True)
        return None
    shell.pipe.write(b"\n")
    time.sleep(0.5)
    ok, out = shell.run("id", 20)
    if ok:
        print(f"[console] hvc shell 已连上（{path}）：{out.strip()}", flush=True)
        return shell
    print(f"[console] hvc shell 测试命令失败：{out!r}", flush=True)
    return None


def default_host_ip() -> str:
    """宿主默认路由出口的地址（UDP connect 不发包，只让系统选路）。"""
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s:
        s.connect(("192.0.2.1", 9))
        return s.getsockname()[0]


def start_netshell(con: "Console", host_ip: str, timeout: float = 240.0) -> NetShell | None:
    """让客机反连宿主，把 ttyS0 上的一行引导变成一条双向可靠通道。

    客机里的 mksh 没有 /dev/tcp，toybox 的 nc 也没有 -e，所以 shell 用一条
    FIFO 回环拼出来：

        cat fifo | sh | nc HOST PORT > fifo

    cat 打开 FIFO 读端与 nc 打开写端会配对，sh 的 stdin 来自 cat 的管道、
    stdout 进 nc 的 stdin，于是 nc 的 stdout 回到 FIFO、被 cat 喂给 sh。
    整段落在一个 `su 0 sh -c` 里后台执行：连不上就退出来重试，连上了就停在
    nc 的阻塞读上，不会再动 ttyS0。
    """
    listener = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    # `host_ip` 是客机侧要连的地址（crosvm slirp 下是 10.0.2.2），不是宿主的本地地址：
    # 直接 bind 它会得到 WinError 10049。宿主侧监听所有网卡，客机仍连 host_ip。
    try:
        listener.bind(("", 0))
    except OSError:
        listener.bind((host_ip, 0))
    listener.listen(4)
    port = listener.getsockname()[1]
    # 整段放后台：ttyS0 上的 console shell 立刻回到提示符，重发这一行也无害。
    bootstrap = (
        "su 0 sh -c 'setenforce 0; if ip link show buried_eth0 >/dev/null 2>&1; then"
        " ip link set buried_eth0 down && ip link set buried_eth0 name eth0 || exit 1; fi;"
        " ip link set eth0 up || exit 1; f=/data/local/tmp/owsh.fifo; rm -f $f; mkfifo $f;"
        f" for i in $(seq 240); do cat $f | sh 2>&1 | nc {host_ip} {port} > $f;"
        " sleep 2; done' >/dev/null 2>&1 &"
    )
    print(f"[console] netshell：监听 {host_ip}:{port}，等客机反连", flush=True)
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        con.send("")
        con.send(bootstrap)
        listener.settimeout(45)
        try:
            sock, peer = listener.accept()
        except socket.timeout:
            print("[console] 45 秒内没有反连，重发引导命令", flush=True)
            continue
        listener.close()
        shell = NetShell(sock)
        ok, out = shell.run("id; getprop ro.build.version.release; ip -4 addr show eth0 | head -3", 30)
        if ok:
            print(f"[console] TCP shell 已连上（{peer[0]}:{peer[1]} -> {host_ip}:{port}）"
                  f"\n{out}", flush=True)
            return shell
        print(f"[console] TCP shell 握手失败：{out!r}", flush=True)
        sock.close()
        return None
    listener.close()
    return None


_run_counter = 0
_shell: "NetShell | None" = None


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
    """执行一条命令并返回它的输出（去掉内核日志、提示符与命令回显）。

    8250 的输入侧没有流控。把「命令」和「结束标记」写成两次追加，客机一边输出一边
    接收时后一行会整行丢掉（实测 0.2 秒间隔下结束标记经常丢，只能等超时）。这里把
    开始标记、命令与结束标记合并成一行，每次只写一行；没有看到开始标记就整行重发，
    看到开始标记后再短重发结束标记，最多补三次。
    """
    global _run_counter
    _run_counter += 1
    n = _run_counter
    begin, end = f"B{n}Z", f"E{n}Z"
    line = f"echo {begin}; {{ {command} ; }} </dev/null 2>&1; echo {end}"

    for _ in range(4):
        con.send(line)
        if con.wait_line(begin, 15) >= 0:
            break
    else:
        return False, ""

    start = con.cursor
    end_pos = con.wait_line(end, timeout)
    if end_pos < 0:
        for _ in range(3):
            con.send(f"echo {end}")
            end_pos = con.wait_line(end, 20)
            if end_pos >= 0:
                break
    if end_pos < 0:
        return False, ""
    with con.lock:
        chunk = con.text[start:end_pos]
    out = clean_chunk(chunk, command)
    # 整行发送时客机会回显整行（含两个标记），那一行不是命令输出。
    out = "\n".join(
        part for part in out.split("\n") if begin not in part and end not in part
    )
    return True, out


def run_any(con: "Console", command: str, timeout: float = 120.0) -> tuple[bool, str]:
    """有 TCP 通道走 TCP，否则回落到 ttyS0 上的标记行。"""
    if _shell is not None:
        return _shell.run(command, timeout)
    return run_command(con, command, timeout)


def decode_base64(output: str) -> bytes:
    payload = "".join(
        line.strip() for line in output.replace("\r", "").split("\n")
        if re.fullmatch(r"[A-Za-z0-9+/=]+", line.strip() or "-")
    )
    return base64.b64decode(payload, validate=True)


def execute(con: Console, line: str, default_timeout: float,
            shell_pipe: str | None = None, artifacts: Path | None = None) -> tuple[bool, bool]:
    global _shell
    line = line.strip()
    if not line or line.startswith("#"):
        return True, False
    verb, _, rest = line.partition(" ")
    if verb == "send":
        print(f"\n[console] >>> {rest}", flush=True)
        con.send(rest)
        return True, False
    if verb == "sendx":
        pattern, _, text = rest.partition(" ")
        for i in range(8):
            print(f"\n[console] >>> {text}（第 {i+1} 次，等 {pattern}）", flush=True)
            con.send(text)
            if con.wait_for(pattern, 10):
                print(f"[console] sendx 命中 {pattern}", flush=True)
                return True, False
            time.sleep(1)
        print(f"[console] sendx 未命中：{pattern}", flush=True)
        return False, False
    if verb == "netshell":
        host_ip = rest.strip() or default_host_ip()
        _shell = start_netshell(con, host_ip)
        print(f"\n[console] {'TCP shell 就绪' if _shell else 'TCP shell 失败'}", flush=True)
        return _shell is not None, False
    if verb == "pipeshell":
        path = rest.strip() or shell_pipe or r"\\.\pipe\cf-sh"
        _shell = start_pipeshell(path)
        print(f"\n[console] {'hvc shell 就绪' if _shell else 'hvc shell 失败'}", flush=True)
        return _shell is not None, False
    if verb == "waitinput":
        limit = float(rest or 180)
        deadline = time.monotonic() + limit
        n = 0
        while time.monotonic() < deadline:
            n += 1
            token = f"OWIN{n}"
            con.send(f"echo {token}")
            if con.wait_line(token, min(8, max(0, deadline - time.monotonic()))) >= 0:
                print(f"\n[console] ttyS0 输入可用（第 {n} 次探测，t={con.elapsed():.1f}s）", flush=True)
                return True, False
            time.sleep(2)
        print(f"\n[console] ttyS0 输入在 {limit:.0f}s 内不可用", flush=True)
        return False, False
    if verb == "run":
        ok, output = run_any(con, rest, default_timeout)
        print(f"\n[console] $ {rest}  (t={con.elapsed():.1f}s)", flush=True)
        print(output, flush=True)
        print(f"[console] {'ok' if ok else 'TIMEOUT'}", flush=True)
        return ok, False
    if verb == "capture":
        path, _, command = rest.partition(" ")
        ok, output = run_any(con, f"{command} | base64", max(default_timeout, 300.0))
        print(f"\n[console] capture {path} <- {command}  (t={con.elapsed():.1f}s)", flush=True)
        if not ok:
            print("[console] TIMEOUT", flush=True)
            return False, False
        try:
            data = decode_base64(output)
        except Exception as e:  # noqa: BLE001 - 失败时把原文留在日志里更利于排查
            print(f"[console] base64 解码失败：{e}", flush=True)
            return False, False
        if artifacts:
            path = artifacts / Path(path).name
        with open(path, "wb") as f:
            f.write(data)
        print(f"[console] 写入 {path}（{len(data)} 字节）", flush=True)
        return True, False
    if verb == "until":
        seconds, _, tail = rest.partition(" ")
        pattern, _, command = tail.partition(" ")
        deadline = time.monotonic() + float(seconds)
        attempt = 0
        while True:
            attempt += 1
            remaining = max(0.1, deadline - time.monotonic())
            ok, output = run_any(con, command, min(default_timeout, remaining))
            if ok and re.search(pattern, output):
                print(f"\n[console] until 第 {attempt} 次命中 {pattern!r}：\n{output}", flush=True)
                return True, False
            if time.monotonic() >= deadline:
                print(f"\n[console] until 超时：{pattern!r}（最后一次输出）\n{output}", flush=True)
                return False, False
            time.sleep(min(5, max(0, deadline - time.monotonic())))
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
    ap.add_argument("--monitor", action="store_true")
    ap.add_argument("--boot-probe", type=float)
    ap.add_argument("--shell-pipe")
    ap.add_argument("--artifacts", type=Path)
    ap.add_argument("--timeout", type=float, default=120.0)
    args = ap.parse_args()

    started = time.monotonic()
    con = Console(args.pipe, args.log, args.boot_probe or 300)
    if args.boot_probe and not con.probe_boot(max(0, args.boot_probe - (time.monotonic() - started))):
        print("[console] 客机启动属性探测超时", file=sys.stderr)
        return 1
    if args.monitor:
        con.reader.join()
        return 0
    failed = 0

    if args.script:
        with open(args.script, encoding="utf-8") as f:
            for line in f:
                ok, stop = execute(con, line, args.timeout, args.shell_pipe, args.artifacts)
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
                        ok, stop = execute(con, line, args.timeout, args.shell_pipe, args.artifacts)
                        if not ok:
                            failed += 1
                        if stop:
                            return 1 if failed else 0
            time.sleep(0.2)

    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
