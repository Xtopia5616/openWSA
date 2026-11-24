#!/usr/bin/env python3
r"""Cuttlefish 的 sensors 宿主通道，最小实现（crosvm on Windows 用）。

Cuttlefish 16968706（Android 17）的 sensors HAL 走两条 virtio-console：

- /dev/hvc18 = control：客机发 ``list-sensors``，宿主回一个 sensors mask；
- /dev/hvc19 = data：宿主按秒推送传感器读数。

两条通道都用同一种线格式：``uint32(command:31 | is_response:1)``、
``uint32(payload_size)``、``payload``。crosvm 的
``--serial hardware=virtio-console,num=N,type=namedpipe,path=\\.\pipe\NAME``
会在宿主侧创建服务端管道，本脚本作为客户端连上去。

没有这个通道时 sensors HAL 打不开 /dev/hvc18，直接 SIGABRT，system_server
会一直重试 ``android.hardware.sensors.ISensors/default``，镜像停在
``sys.boot_completed=1`` 之前。

用法：
    python sensors-host.py \\.\pipe\cf-sensors-control \\.\pipe\cf-sensors-data
"""
import struct
import sys
import threading
import time

K_UPDATE_HAL = 2
END = "\n"
# 手机形态默认开着的传感器：加速度、陀螺仪、磁力、温度、距离、光、气压、湿度。
SENSOR_MASK = sum(1 << i for i in (0, 1, 2, 4, 5, 6, 7, 8))
# 只推连续型传感器，与宿主 sensors_simulator 的 kContinuousModeSensors 一致。
CONTINUOUS_FRAMES = (
    "acceleration:0:9.80665:0",
    "gyroscope:0:0:0",
    "magnetic:0:5.9:-48.4",
    "light:0",
    "pressure:1013.25",
    "gyroscope-uncalibrated:0:0:0",
    "acceleration-uncalibrated:0:9.80665:0",
)

_print_lock = threading.Lock()


def log(message: str) -> None:
    with _print_lock:
        print(f"[{time.strftime('%H:%M:%S')}] {message}", flush=True)


def open_pipe(path: str, timeout_s: float = 300.0):
    """等 crosvm 把服务端管道建起来，然后作为客户端连上。"""
    deadline = time.time() + timeout_s
    while time.time() < deadline:
        try:
            return open(path, "r+b", buffering=0)
        except OSError:
            time.sleep(0.05)
    raise SystemExit(f"无法连接到命名管道 {path}")


def read_exact(pipe, size: int) -> bytes:
    data = b""
    while len(data) < size:
        chunk = pipe.read(size - len(data))
        if not chunk:
            raise EOFError("管道已关闭")
        data += chunk
    return data


def receive(pipe):
    word, size = struct.unpack("<II", read_exact(pipe, 8))
    payload = read_exact(pipe, size) if size else b""
    return word & 0x7FFFFFFF, bool(word >> 31), payload


def send(pipe, command: int, payload: bytes) -> None:
    pipe.write(struct.pack("<II", command | 0x80000000, len(payload)) + payload)


def main() -> int:
    if len(sys.argv) != 3:
        print("用法：sensors-host.py <control-pipe> <data-pipe>", file=sys.stderr)
        return 2
    control = open_pipe(sys.argv[1])
    data = open_pipe(sys.argv[2])
    log("sensors control 与 data 通道已连接")

    activated = threading.Event()
    stop = threading.Event()

    def stream() -> None:
        while not stop.is_set():
            if activated.wait(1.0) and not stop.is_set():
                for frame in CONTINUOUS_FRAMES:
                    try:
                        send(data, K_UPDATE_HAL, (frame + END).encode())
                    except OSError:
                        stop.set()
                        return
            time.sleep(1.0)

    threading.Thread(target=stream, daemon=True).start()

    try:
        while True:
            _, is_response, payload = receive(control)
            text = payload.decode("utf-8", "replace").strip()
            if is_response:
                continue
            if text.startswith("list-sensors"):
                send(control, K_UPDATE_HAL, f"{SENSOR_MASK}{END}".encode())
                log(f"已回复 sensors mask={SENSOR_MASK}")
                activated.set()
    except EOFError:
        log("控制通道关闭")
    finally:
        stop.set()
    return 0


if __name__ == "__main__":
    sys.exit(main())
