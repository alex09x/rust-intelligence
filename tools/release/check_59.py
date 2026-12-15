# Rust Intelligence — Windows inlay comparison for issue 59
# Copyright (c) 2026 Alexander Panasenko
# Contact: alex@prod.codes
# Author: https://prod.codes/about/
# Project: https://github.com/alex09x/rust-intelligence
# SPDX-License-Identifier: MIT OR Apache-2.0

import hashlib
import json
import os
import shutil
import statistics
import subprocess
import tempfile
import time
from pathlib import Path

from lsp_smoke import Server, uri

SOURCE = Path("corpus").resolve()
FILE = Path("src/ui/controller.rs")
OUT = Path("results").resolve()
OLD = "6e828e051899843d2de54c607a85c049a265f59a"
NEW = "34b7e34724c4515b72cb8fb66effae3474ca642b"
REV = "f0411a7675479a15f953255a26c65aa22368e1f8"
BINS = {
    "old": Path("baseline/ridx-x86_64-pc-windows-msvc").resolve(),
    "new": Path("candidate/target/release").resolve(),
}


def check_pair(key):
    folder = BINS[key]
    banner = subprocess.check_output([folder / "ridx.exe", "--version"], text=True)
    assert (OLD if key == "old" else NEW) in banner, banner
    print(key, banner.strip())
    for exe in ("ridx.exe", "ridx-driver.exe"):
        print(exe, hashlib.sha256((folder / exe).read_bytes()).hexdigest())


def request(server, method, params):
    response = server.request(method, params)
    if "error" in response:
        raise RuntimeError(response["error"])
    return response["result"]


def measure(project, key, name):
    text = (project / FILE).read_text(encoding="utf8")
    doc = {"uri": uri(project / FILE)}
    params = {"textDocument": doc, "range": {
        "start": {"line": 0, "character": 0},
        "end": {"line": text.count("\n"), "character": len(text.rsplit("\n", 1)[-1])},
    }}
    start = time.perf_counter()
    server = Server([str(BINS[key] / "ridx.exe"), "lsp"], project)

    def elapsed():
        return round(time.perf_counter() - start, 4)

    def hints():
        return request(server, "textDocument/inlayHint", params)

    try:
        request(server, "initialize", {"processId": os.getpid(), "rootUri": uri(project),
                "capabilities": {}, "workspaceFolders": [{"uri": uri(project), "name": "devroute"}]})
        initialized = elapsed()
        server.notify("initialized", {})
        server.notify("textDocument/didOpen", {"textDocument": {
            **doc, "languageId": "rust", "version": 1, "text": text}})
        last = indexed = previous = None
        streak = 0
        while elapsed() < 360:
            status = request(server, "ridx/status", {})["roots"][0]
            if status.get("error"):
                raise RuntimeError(status["error"])
            idle = status["indexed"] and not status["building"]
            if idle and indexed is None:
                indexed = elapsed()
            data = hints()
            now = elapsed()
            state = (status["indexed"], status["building"], len(data))
            if state != last:
                print(name, now, state)
                last = state
            if idle and data:
                streak = streak + 1 if data == previous else 1
                if streak == 1:
                    stable = now
                if streak >= 3:
                    break
            else:
                streak = 0
            previous = data
            time.sleep(0.1)
        else:
            raise TimeoutError(name)
        samples = []
        for _ in range(11):
            begin = time.perf_counter()
            current = hints()
            samples.append(round((time.perf_counter() - begin) * 1000, 3))
            assert current == data, "response changed during timing"
        result = dict(name=name, init=initialized, indexed=indexed, stable=stable,
                      count=len(data), median_ms=statistics.median(samples), samples=samples)
        print("RESULT", json.dumps(result))
        positions = [(h["position"]["line"] + 1, h["position"]["character"],
                      h.get("kind"), h["label"]) for h in data]
        (OUT / (name + ".json")).write_text(
            json.dumps(dict(result, hints=positions), ensure_ascii=False), encoding="utf8")
        request(server, "shutdown", None)
        server.notify("exit", None)
        assert server.p.wait(timeout=20) == 0
        return data, positions
    finally:
        if server.p.poll() is None:
            server.p.kill()
            server.p.wait()


def main():
    OUT.mkdir()
    revision = subprocess.check_output(["git", "-C", str(SOURCE), "rev-parse", "HEAD"], text=True).strip()
    assert revision == REV
    print("devroute", revision)
    source = (SOURCE / FILE).read_text(encoding="utf8")
    assert hashlib.sha256(source.encode()).hexdigest() == "73a77858bbbf12367b95fa7217ba73c4c8cc3835a446dcee14b111ef0818ad2c"
    for key in BINS:
        check_pair(key)
    original_path = os.environ["PATH"]
    seen = {}
    for i, key in enumerate(("old", "new", "new", "old"), 1):
        base = Path(tempfile.mkdtemp(prefix="ri59-"))
        project = base / "devroute"
        shutil.copytree(SOURCE, project, ignore=shutil.ignore_patterns(".git", "target"))
        os.environ.update(PATH=str(BINS[key]) + os.pathsep + original_path,
                          RIDX_DRIVER_BIN=str(BINS[key] / "ridx-driver.exe"),
                          RIDX_CACHE_DIR=str(base / "cas"),
                          CARGO_TARGET_DIR=str(project / "target"))
        assert not (base / "cas").exists() and not (project / "target").exists()
        cold, positions = measure(project, key, f"{i}-{key}-cold")
        assert any((base / "cas").rglob("*.ridx")), "expected new cache objects"
        warm, _ = measure(project, key, f"{i}-{key}-warm")
        assert cold == warm, "restart changed hints"
        if key in seen:
            assert positions == seen[key], "fresh runs disagree"
        seen[key] = positions
        print("MATCH", key, "restart identical")
        for line, code in enumerate(source.splitlines(), 1):
            if ("InternetSetOptionW(0" in code or "run(&[" in code or
                    line in (172, 176, 358, 507, 508, 509, 1116, 1117, 1286, 1435,
                             1457, 1459, 1460, 1496, 1536, 1653, 1708, 2071)):
                print("LINE", key, line, [(c, t) for l, c, _, t in positions if l == line])
    before, after = map(set, (seen["old"], seen["new"]))
    print("DIFF", len(after - before), "added", len(before - after), "removed")
    for line, code in enumerate(source.splitlines(), 1):
        labels = [t for l, _, kind, t in after if l == line and kind == 2]
        if "InternetSetOptionW(0" in code:
            assert {"h:", "opt:", "buf:", "len:"} <= set(labels), (line, labels)
        if "run(&[" in code and line in (1504, 1553, 1555, 1557, 1562):
            assert "args:" in labels, (line, labels)


if __name__ == "__main__":
    main()
