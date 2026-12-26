"""Wave AI: the panel and its chat, against a model that this file plays.

No real model and no real key: `waveai.json` names a server in this process,
which speaks OpenAI's chat completions and does what the message asks."""

from __future__ import annotations

import http.server
import json
import os
import struct
import threading
import time
import zlib
from pathlib import Path

from kit import BASH, MAIN_KEY, App, Kit, wait_for

# `wsh` needs a shell that Wave knows how to set up.
SETTINGS: dict = {"term:localshellpath": BASH}

ANSWER = """## Free disk space

The volume `/` is **81% full**. The largest directories:

| Directory | Size |
| --- | --- |
| `~/Library/Caches` | 12 GB |
| `~/Downloads` | 8.4 GB |

1. Look at what is there:

```bash
du -sh ~/Library/Caches/* | sort -h | tail -5
```

2. Then remove what [Homebrew](https://brew.sh) left behind.
"""


class Model:
    """An OpenAI compatible server that answers by the words in a message."""

    def __init__(self, home: Path) -> None:
        self.home = home
        self.requests: list[dict] = []
        self.stopped = threading.Event()
        model = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_POST(self) -> None:
                request = json.loads(self.rfile.read(int(self.headers["content-length"])))
                model.requests.append(request | {"path": self.path})
                try:
                    model.answer(self, request)
                except ConnectionError:
                    model.stopped.set()

            def log_message(self, *_: object) -> None:
                pass

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.server.daemon_threads = True
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def modes(self) -> dict:
        address = f"http://127.0.0.1:{self.server.server_port}"
        base = {
            "ai:apitype": "openai-chat",
            "ai:endpoint": f"{address}/large",
            "ai:apitoken": "not-a-real-key",
        }
        all_of_it = {"ai:capabilities": ["tools", "images", "pdfs"], "ai:switchcompat": ["fake"]}
        return {
            "fake-large": base
            | all_of_it
            | {
                "display:name": "Fake Large",
                "display:order": 1,
                "display:icon": "brain",
                "display:description": "Thinks first\nand knows the tools",
                "ai:model": "fake",
            },
            # wavesrv refuses another model in a chat, but not another place.
            "fake-small": base
            | all_of_it
            | {
                "display:name": "Fake Small",
                "display:order": 2,
                "ai:model": "fake",
                "ai:endpoint": f"{address}/small",
            },
            "fake-bare": base | {"display:order": 3, "ai:model": "bare"},
        }

    def asked(self) -> str:
        """The last message of the user, as the model got it."""
        users = [message for message in self.requests[-1]["messages"] if message["role"] == "user"]
        content = users[-1]["content"]
        return content if isinstance(content, str) else json.dumps(content)

    def answer(self, handler: http.server.BaseHTTPRequestHandler, request: dict) -> None:
        asked = self.asked()
        if "fail" in asked:
            body = json.dumps({"error": {"message": "The fake quota is used up", "type": "insufficient_quota"}})
            handler.send_response(429)
            handler.send_header("content-type", "application/json")
            handler.end_headers()
            handler.wfile.write(body.encode())
            return
        handler.send_response(200)
        handler.send_header("content-type", "text/event-stream")
        handler.end_headers()

        def send(delta: dict, finish: str | None = None) -> None:
            chunk = {"id": "fake", "model": "fake", "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]}
            handler.wfile.write(f"data: {json.dumps(chunk)}\n\n".encode())
            handler.wfile.flush()
            # Slow enough for wavesrv, which drops what it cannot send at once.
            time.sleep(0.01)

        def say(text: str, key: str = "content") -> None:
            words = text.split(" ")
            for index, word in enumerate(words):
                send({key: word if index == 0 else f" {word}"})

        def call(tools: list[tuple[str, dict]]) -> None:
            for index, (name, arguments) in enumerate(tools):
                function = {"name": name, "arguments": json.dumps(arguments)}
                call_id = f"call-{len(self.requests)}-{index}"
                send({"tool_calls": [{"index": index, "id": call_id, "type": "function", "function": function}]})
            send({}, "tool_calls")

        if request["messages"][-1]["role"] == "tool":
            results = [message["content"] for message in request["messages"] if message["role"] == "tool"]
            say(f"The tools are done; the last one said {len(str(results[-1]))} characters.")
        elif "read files" in asked:
            say("I need two files.")
            call([("read_text_file", {"filename": str(self.home / name)}) for name in ["notes.txt", "todo.txt"]])
            return
        elif "write file" in asked:
            say("I will write it.")
            call([("write_text_file", {"filename": str(self.home / "notes.txt"), "contents": "one\nthree\nfour\n"})])
            return
        elif "think" in asked:
            say("The user wants a thought.\n\nSo I weigh the options one after another, slowly.", "reasoning_content")
            time.sleep(1.5)
            say("That was a thought.")
        elif "slow" in asked:
            for number in range(600):
                send({"content": f"word{number} "})
                time.sleep(0.04)
        elif "table" in asked:
            say(ANSWER)
        else:
            say(f"You said: {asked[:80]}")
        send({}, "stop")
        handler.wfile.write(b"data: [DONE]\n\n")


def is_there(app: App, selector: str) -> bool:
    return app.do(f"find {selector}")["count"] > 0


def wait_for_control(app: App, selector: str) -> None:
    wait_for(f"{selector} in the panel", lambda: is_there(app, selector))


def press(app: App, selector: str) -> None:
    wait_for_control(app, selector)
    app.do(f"click {selector}")


def ask(app: App, model: Model, text: str) -> dict:
    """Sends a message and returns what the model got."""
    before = len(model.requests)
    app.do(f"type {text}")
    app.do("key enter")
    wait_for(f"the model to be asked {text!r}", lambda: len(model.requests) > before)
    return model.requests[before]


def wait_for_answer(app: App) -> None:
    wait_for("the end of the answer", lambda: not is_there(app, BUTTON.format("Stop Response")))


BUTTON = 'role:button label:"{}"'


def set_up(kit: Kit, model: Model) -> App:
    app = kit.start()
    app.do("wait 1500")
    app.do(f"key {MAIN_KEY}-shift-a")
    wait_for_control(app, BUTTON.format("Configure AI Modes"))
    app.do("wait 400")
    app.shot("ai-no-modes")
    kit.step("without a mode the panel says how to get one")

    (kit.config / "waveai.json").write_text(json.dumps(model.modes()))
    wait_for_control(app, BUTTON.format("AI Mode: Fake Large"))
    app.do("wait 300")
    app.shot("ai-welcome")
    kit.step("it follows `waveai.json`")
    return app


def answers(kit: Kit, app: App, model: Model) -> None:
    app.do(f"key {MAIN_KEY}-shift-a")
    app.do("wait 300")
    # Windows keeps Ctrl-Shift-0 for itself.
    app.do(f"key {MAIN_KEY}-0" if os.name == "nt" else "key ctrl-shift-0")
    app.do("wait 300")
    request = ask(app, model, "show a table")
    assert request["path"] == "/large" and request.get("tools"), "the first mode has tools"
    wait_for_control(app, BUTTON.format("Copy Message"))
    app.do("wait 300")
    app.shot("ai-answer")
    kit.step("a key opens the panel for typing, and an answer is Markdown")

    press(app, BUTTON.format("AI Mode: Fake Large"))
    wait_for_control(app, BUTTON.format("Fake Small"))
    app.do("wait 300")
    app.shot("ai-modes")
    app.do(f"click {BUTTON.format('Fake Small')}")
    wait_for_control(app, BUTTON.format("AI Mode: Fake Small"))
    request = ask(app, model, "think aloud")
    assert request["path"] == "/small", f"the chosen mode is another than {request['path']}"
    app.do("wait 900")
    app.shot("ai-thinking")
    wait_for_answer(app)
    kit.step("another mode answers the next message, and thinks aloud")

    ask(app, model, "slow please")
    app.do("wait 500")
    press(app, BUTTON.format("Stop Response"))
    wait_for("the model to notice the stop", model.stopped.is_set)
    app.do("wait 900")
    kit.step("a stop reaches the model")

    ask(app, model, "fail please")
    wait_for_control(app, BUTTON.format("Close error"))
    app.do("wait 300")
    app.shot("ai-error")
    app.do(f"click {BUTTON.format('Close error')}")
    app.do(f"key {MAIN_KEY}-k")
    wait_for_control(app, BUTTON.format("AI Mode: Fake Small"))
    kit.step("an error is shown until it is closed")


def tools(kit: Kit, app: App, model: Model) -> None:
    (kit.home / "notes.txt").write_text("one\ntwo\n")
    (kit.home / "todo.txt").write_text("nothing\n")
    ask(app, model, "read files")
    approve = BUTTON.format("Approve All (2)")
    wait_for_control(app, approve)
    app.do("wait 300")
    app.shot("ai-approval")
    asked = len(model.requests)
    app.do(f"click {approve}")
    wait_for("both files to reach the model", lambda: len(model.requests) > asked)
    results = [message for message in model.requests[-1]["messages"] if message["role"] == "tool"]
    assert len(results) == 2 and "two" in str(results[0]) and "nothing" in str(results[1]), f"it got {results}"
    wait_for_answer(app)
    kit.step("one approval is enough for files that are read together")

    ask(app, model, "write file")
    press(app, BUTTON.format("Approve"))
    wait_for("the tool to write the file", lambda: "three" in kit.written("notes.txt"))
    wait_for_answer(app)
    wait_for_control(app, BUTTON.format("Show Diff"))
    app.do("wait 300")
    app.shot("ai-tools")
    app.do(f"click {BUTTON.format('Show Diff')}")
    app.do("wait 500")
    app.shot("ai-diff")
    app.do(f"key {MAIN_KEY}-w")
    app.do("wait 300")
    press(app, BUTTON.format("Revert File"))
    wait_for_control(app, BUTTON.format("Confirm Restore"))
    app.do("wait 400")
    app.shot("ai-restore")
    app.do(f"click {BUTTON.format('Confirm Restore')}")
    wait_for("the old file", lambda: kit.written("notes.txt") == "one\ntwo")
    press(app, "id:restore-close")
    app.do("wait 400")
    kit.step("a file that a tool wrote can be put back")


def picture(side: int) -> bytes:
    """A PNG file with a colour gradient."""

    def chunk(kind: bytes, data: bytes) -> bytes:
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    rows = b"".join(
        b"\0" + b"".join(bytes([x * 255 // side, y * 255 // side, 160]) for x in range(side)) for y in range(side)
    )
    header = struct.pack(">IIBBBBB", side, side, 8, 2, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b"")


def files(kit: Kit, app: App, model: Model) -> None:
    (kit.home / "sky.png").write_bytes(picture(256))
    app.run_in_shell("wsh ai -n -m 'look at:' ~/sky.png ~/notes.txt ~/todo.txt; echo $? > ~/attached")
    wait_for("`wsh ai` to end", lambda: kit.written("attached") != "")
    # In single quotes, as a backslash of Windows is only itself there.
    remove = f"role:button label:'Remove {kit.home / 'todo.txt'}'"
    wait_for_control(app, remove)
    # It shows when the pointer is on the file.
    corner = app.do(f"find {remove}")["elements"][0]["bounds"]
    app.do(f"move {corner['x'] - 10} {corner['y'] + 30}")
    app.do("wait 300")
    app.shot("ai-files")
    app.do(f"click {remove}")
    app.do("key ctrl-shift-right")
    app.do("key ctrl-shift-left")
    ask(app, model, "this")
    asked = model.asked()
    assert "look at:this" in asked and "data:image/" in asked and "two" in asked, f"it was asked {asked[:300]}"
    assert "nothing" not in asked, "a removed file was sent"
    wait_for_answer(app)
    app.do("wait 300")
    app.shot("ai-picture")
    app.do("key ctrl-shift-right")
    kit.step("files wait beside the input, can be removed, and reach the model; Ctrl-Shift-Left goes to the panel")


def context(kit: Kit, app: App, model: Model) -> None:
    press(app, BUTTON.format("Widget Access ON"))
    wait_for_control(app, BUTTON.format("Widget Access OFF"))
    request = ask(app, model, "hello")
    assert not request.get("tools"), "without access there are no tools"
    wait_for_answer(app)
    kit.step("the tools are there only with access to the widgets")

    app.do("key ctrl-shift-right")
    asked = len(model.requests)
    app.run_in_shell("wsh ai -n -s -m 'what is this' ~/notes.txt; echo $? > ~/sent")
    wait_for("`wsh ai` to end", lambda: kit.written("sent") != "")
    assert kit.written("sent") == "0", f"`wsh ai` ended with {kit.written('sent')}"
    wait_for("the model to be asked by `wsh ai`", lambda: len(model.requests) > asked)
    assert "what is this" in model.asked() and "two" in model.asked(), f"it was asked {model.asked()}"
    wait_for_answer(app)
    app.do("wait 300")
    app.shot("ai-wsh")
    kit.step("Ctrl-Shift-Right goes back to the shell, where `wsh ai` sends a file and a question")


def right_end(app: App) -> float:
    bounds = app.do(f"find {BUTTON.format('More options')}")["elements"][0]["bounds"]
    return bounds["x"] + bounds["width"]


def restart(kit: Kit, app: App) -> None:
    narrow = right_end(app)
    app.do("drag 396 300 to 496 300")
    app.do("wait 700")
    wide = right_end(app)
    assert abs(wide - narrow - 100) < 5, f"the panel went from {narrow} to {wide}"
    kit.step("its edge can be dragged")

    app.run_in_shell("wsh setmeta view=waveai; echo $? > ~/changed")
    wait_for("the block to change", lambda: kit.written("changed") != "")
    app.quit()
    app = kit.start()
    press(app, BUTTON.format("Open Wave AI panel"))
    app.do("wait 500")
    assert right_end(app) == wide, f"the panel was {wide} wide, now {right_end(app)}"
    app.shot("ai-restarted")
    kit.step("the next start has the panel as it was, and the old kind of block leads to it")
    app.quit()


def scenario(kit: Kit) -> None:
    model = Model(kit.home)
    app = set_up(kit, model)
    answers(kit, app, model)
    tools(kit, app, model)
    context(kit, app, model)
    files(kit, app, model)
    restart(kit, app)
