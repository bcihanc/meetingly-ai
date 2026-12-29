#!/usr/bin/env python3
"""Stands between the app and a model while they are measured (docs/turkish-model.md), because the app cannot do all of this:

  UPSTREAM_BASE_URL=https://… UPSTREAM_KEY_FILE=<file> MODEL_EFFORT=low MODEL_WINDOW=8192 python3 proxy.py <port> <folder>

MODEL_URL of the tests is then http://127.0.0.1:<port>/<part>/v1, and UPSTREAM_BASE_URL of the simulator as well. <part> is a
name for what is measured, such as "reports" or "answers".

  UPSTREAM_KEY_FILE   a file with the key. It is read here and stands nowhere else. Without it no key is sent
  MODEL_NAME          asks for this model, whatever the app asks for
  MODEL_EFFORT        reasoning_effort of every request: "off", "low", … as the server calls them. Without it the app's
  MODEL_WINDOW        the context of a small server: request and reply together get so many tokens, and what is longer is cut
                      off. A server with a large context goes on, and the app looks better than it is

<folder>/requests.jsonl gets a line for each request: how it begins, how many words of a meeting it quotes, its times, its
tokens and the reply. score.py counts them.
"""
import http.client
import http.server
import json
import os
import re
import sys
import threading
import time
from pathlib import Path
from urllib.parse import urlsplit

UPSTREAM = urlsplit(os.environ["UPSTREAM_BASE_URL"].rstrip("/"))
KEY_FILE, MODEL, EFFORT = (os.environ.get(name, "") for name in ("UPSTREAM_KEY_FILE", "MODEL_NAME", "MODEL_EFFORT"))
WINDOW = int(os.environ.get("MODEL_WINDOW") or 0)
HEADERS = {"Content-Type": "application/json", "User-Agent": "model-tests"}
if KEY_FILE:
    HEADERS["Authorization"] = "Bearer " + Path(KEY_FILE).read_text().strip()
LOCK = threading.Lock()


def ask(body):
    kind = http.client.HTTPSConnection if UPSTREAM.scheme == "https" else http.client.HTTPConnection
    connection = kind(UPSTREAM.netloc, timeout=900)
    connection.request("POST", UPSTREAM.path + "/chat/completions", json.dumps(body), HEADERS)
    return connection.getresponse()


class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if MODEL:
            body["model"] = MODEL
        if EFFORT:
            body["reasoning_effort"] = EFFORT
        if WINDOW:
            counted = json.loads(ask({k: v for k, v in body.items() if k != "stream_options"} | {"max_tokens": 1, "stream": False}).read())
            body["max_tokens"] = max(1, WINDOW - counted["usage"]["prompt_tokens"])
        if body.get("stream"):
            body["stream_options"] = {"include_usage": True}
        user = body["messages"][-1]["content"]
        user = user if isinstance(user, str) else user[0].get("text", "")
        quoted = max((len(text.split()) for text in re.findall(r'"""\n(.*?)\n"""', user, re.S)), default=0)
        began, first, text, finish, usage = time.time(), None, "", None, {}
        reply = ask(body)
        self.send_response(reply.status)
        self.send_header("Content-Type", reply.getheader("Content-Type") or "application/json")
        self.end_headers()
        for line in reply if body.get("stream") else [reply.read()]:
            try:
                self.wfile.write(line)
                self.wfile.flush()
            except OSError:
                # The app no longer wants the answer.
                reply.close()
                return
            try:
                event = json.loads(line.removeprefix(b"data: "))
            except ValueError:
                continue
            usage = event.get("usage") or usage
            for choice in event.get("choices") or []:
                piece = (choice.get("delta") or choice.get("message") or {}).get("content") or ""
                first = first or (time.time() - began if piece else None)
                text += piece
                finish = choice.get("finish_reason") or finish
        thinking = (usage.get("completion_tokens_details") or {}).get("reasoning_tokens") or 0
        row = {"part": self.path.split("/")[1], "effort": EFFORT, "window": WINDOW, "status": reply.status, "seconds": time.time() - began, "first": first, "finish": finish}
        row |= {"begins": user[:60], "quoted": quoted, "asked": usage.get("prompt_tokens"), "written": usage.get("completion_tokens"), "thinking": thinking, "text": text}
        with LOCK, open(Path(sys.argv[2]) / "requests.jsonl", "a") as file:
            file.write(json.dumps(row, ensure_ascii=False) + "\n")


if __name__ == "__main__":
    Path(sys.argv[2]).mkdir(parents=True, exist_ok=True)
    http.server.ThreadingHTTPServer(("127.0.0.1", int(sys.argv[1])), Handler).serve_forever()
