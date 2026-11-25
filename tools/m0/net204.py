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

注意：这只让"有没有互联网"的检查通过，不等于验证了 NAT 到公网的 TCP 转发；那一条要
单独用一次真实 HTTP 请求确认。
"""
import argparse
import http.server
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


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--bind", default="0.0.0.0")
    ap.add_argument("--port", type=int, default=8099)
    args = ap.parse_args()
    socketserver.TCPServer.allow_reuse_address = True
    with socketserver.TCPServer((args.bind, args.port), Handler) as server:
        print(f"net204: serving 204 on http://{args.bind}:{args.port}/", flush=True)
        server.serve_forever()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
