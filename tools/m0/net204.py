#!/usr/bin/env python3
"""对任何路径都返回 204 的小 HTTP 服务，用来让 Android 的连通性验证通过。

gameDroid 的 user-mode NAT 让默认的验证地址（connectivitycheck.gstatic.com）只拿到
PARTIAL_CONNECTIVITY；把 `captive_portal_http_url` 指到这个服务之后，NetworkMonitor
拿到 204，网络就被标记为 VALIDATED，Geekbench 一类的应用才会认为有网。

    python tools/m0/net204.py --port 8099

客机里（地址换成宿主在 NAT 上可达的地址）：

    su 0 settings put global captive_portal_http_url http://<host>:8099/generate_204
    su 0 settings put global captive_portal_https_url http://<host>:8099/generate_204
    su 0 ip link set eth2 down; su 0 ip link set eth2 up

公网 TCP 转发由 check-gamedroid-network.ps1 发起独立的客机 HTTP 请求验证。
"""
import argparse
import http.server
import socket
import socketserver


class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self) -> None:  # noqa: N802 - BaseHTTPRequestHandler 的接口
        self.send_response(204)
        self.end_headers()

    def do_HEAD(self) -> None:  # noqa: N802
        self.send_response(204)
        self.end_headers()

    def log_message(self, fmt: str, *args) -> None:
        pass


class PortalServer(socketserver.TCPServer):
    allow_reuse_address = not hasattr(socket, "SO_EXCLUSIVEADDRUSE")

    def server_bind(self) -> None:
        if hasattr(socket, "SO_EXCLUSIVEADDRUSE"):
            self.socket.setsockopt(socket.SOL_SOCKET, socket.SO_EXCLUSIVEADDRUSE, 1)
        super().server_bind()


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--bind", default="0.0.0.0")
    ap.add_argument("--port", type=int, default=8099)
    args = ap.parse_args()
    with PortalServer((args.bind, args.port), Handler) as server:
        print(f"net204: serving 204 on http://{args.bind}:{args.port}/", flush=True)
        server.serve_forever()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
