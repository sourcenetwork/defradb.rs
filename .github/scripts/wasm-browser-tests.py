#!/usr/bin/env python3
"""Run browser tests with a real, local OpenAI-compatible embedding provider."""

import json
import os
import subprocess
import sys
import threading
from http.server import BaseHTTPRequestHandler, HTTPServer


class Provider(BaseHTTPRequestHandler):
    def reply(self, status, value=None):
        body = b"" if value is None else json.dumps(value).encode()
        self.send_response(status)
        self.send_header("Access-Control-Allow-Origin", "*")
        self.send_header("Access-Control-Allow-Methods", "GET, POST, OPTIONS")
        self.send_header("Access-Control-Allow-Headers", "authorization, content-type")
        self.send_header("Access-Control-Allow-Private-Network", "true")
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_OPTIONS(self):
        self.reply(204)

    def do_POST(self):
        if not self.path.endswith("/embeddings"):
            self.reply(404)
            return
        try:
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        except (ValueError, TypeError):
            self.reply(400, {"error": "invalid embedding request"})
            return
        self.server.requests.setdefault(self.path, []).append(body)
        self.reply(200, {"data": [{"index": 0, "embedding": [0.25, 0.5, 0.75]}]})

    def do_GET(self):
        if not self.path.endswith("/requests"):
            self.reply(404)
            return
        path = self.path.removesuffix("/requests") + "/embeddings"
        self.reply(200, {"requests": self.server.requests.get(path, [])})

    def log_message(self, _format, *_args):
        pass


def main():
    server = HTTPServer(("127.0.0.1", 0), Provider)
    server.requests = {}
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    environment = os.environ.copy()
    environment["DEFRA_BROWSER_EMBEDDING_URL"] = f"http://127.0.0.1:{server.server_port}"
    environment["CARGO_BUILD_JOBS"] = "2"
    command = ["cargo", "test", "--locked", "-p", "defra-wasm",
               "--target", "wasm32-unknown-unknown", "-j", "2"]
    command.extend(sys.argv[1:] or ["--lib", "--tests"])
    try:
        return subprocess.run(command, env=environment, check=False).returncode
    finally:
        server.shutdown()
        thread.join(timeout=5)
        server.server_close()


if __name__ == "__main__":
    sys.exit(main())
