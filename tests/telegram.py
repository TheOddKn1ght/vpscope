"""Telegram API fixture for the isolated Linux deployment smoke test."""
import json
import ssl
import sys
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from threading import Lock

state = Path(sys.argv[1])
lock = Lock()
acknowledged = 0


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        global acknowledged
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        method = self.path.rsplit("/", 1)[-1]
        result = True
        if method == "getUpdates":
            time.sleep(0.5)
            with lock:
                acknowledged = max(acknowledged, body.get("offset", 0))
                queue = json.loads((state / "updates.json").read_text())
                result = [row for row in queue if row["update_id"] >= acknowledged]
        elif method in ("setMyCommands", "setChatMenuButton"):
            (state / method).write_text(json.dumps(body))
        elif method in ("sendMessage", "sendRichMessage", "editMessageText"):
            with lock, (state / "responses").open("a") as out:
                out.write(json.dumps({"method": method, **body}) + "\n")
            result = {"message_id": 55}
        data = json.dumps({"ok": True, "result": result}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        try:
            self.wfile.write(data)
        except (BrokenPipeError, ConnectionResetError, ssl.SSLEOFError):
            pass  # Recreating the bot container interrupts its outstanding poll.


server = ThreadingHTTPServer((sys.argv[2], 443), Handler)
context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain(state / "tls.crt", state / "tls.key")
server.socket = context.wrap_socket(server.socket, server_side=True)
server.serve_forever()
