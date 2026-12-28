"""Start time and memory of the processes that `mote.subagents` runs.

    cargo build --release --locked
    python3 -I experiments/09-agent-processes/measure.py

Each run is `mote --headless --json`, as `mote.session.start` launches it. Its
model is a server in this script. No real model is called.
"""

import json
import re
import statistics
import subprocess
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
MOTE = REPO / "target/release/mote"
RUNS, WARM_UP, TOGETHER = 15, 2, 4
PLUGINS = ["mote.subagents", "mote.processes", "mote.dock", "mote.activity", "mote.stash", "mote.infinite-context"]

asked, tools, release = {}, set(), threading.Event()


class Model(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["content-length"])))
        asked[json.dumps(body["messages"][-1])] = time.perf_counter()
        tools.clear()
        tools.update(tool["function"]["name"] for tool in body["tools"])
        release.wait(30)
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.end_headers()
        for delta, reason in [({"content": "done"}, None), ({}, "stop")]:
            event = {"id": "a", "choices": [{"index": 0, "delta": delta, "finish_reason": reason}]}
            self.wfile.write(f"data: {json.dumps(event)}\n\n".encode())
        self.wfile.write(b"data: [DONE]\n\n")


def footprint(pid):
    """Physical footprint in MiB, which is what Activity Monitor shows."""
    out = subprocess.run(["footprint", str(pid)], capture_output=True, text=True).stdout
    value, unit = re.search(r"Footprint: ([\d.]+) (KB|MB)", out).groups()
    return float(value) / (1024 if unit == "KB" else 1)


def resident(pid):
    """Resident memory in MiB. It counts the program file's pages, which all agents share."""
    return int(subprocess.run(["ps", "-o", "rss=", "-p", str(pid)], capture_output=True, text=True).stdout) / 1024


class Agent:
    def __init__(self, root, name):
        self.name = name
        words = [MOTE, "--headless", "--json", "--init", root / "init.lua", "--dir", root / "work"]
        words += ["--store", root / "store", "--new", name, "--connection", "box", "--model", "m"]
        env = {"HOME": root, "XDG_CONFIG_HOME": root / "config", "PATH": "/usr/bin:/bin", "NO_PROXY": "127.0.0.1"}
        self.began = time.perf_counter()
        self.process = subprocess.Popen(words, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        self.write({"id": 1, "do": "attach"})
        self.write({"id": 2, "do": "prompt", "text": f"task {name}"})
        self.process.stdout.readline()
        self.ready = time.perf_counter() - self.began

    def write(self, line):
        self.process.stdin.write(json.dumps(line) + "\n")
        self.process.stdin.flush()

    def request(self):
        """Seconds from the start to the first request to the model."""
        for _ in range(20000):
            for text, at in list(asked.items()):
                if f"task {self.name}\"" in text:
                    return at - self.began
            time.sleep(0.0005)
        raise SystemExit(f"{self.name} asked nothing")

    def finish(self):
        for line in self.process.stdout:
            if '"completed"' in line:
                break
        began = time.perf_counter()
        self.process.stdin.close()
        self.process.stdout.read()
        assert self.process.wait(10) == 0
        return time.perf_counter() - began


def show(label, seconds):
    ms = sorted(value * 1000 for value in seconds)
    print(f"  {label:<34} median {statistics.median(ms):6.1f} ms   from {ms[0]:.1f} to {ms[-1]:.1f}")


def main():
    server = ThreadingHTTPServer(("127.0.0.1", 0), Model)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    base = f"http://127.0.0.1:{server.server_address[1]}/v1"
    for title, plugins in [("no plugins", []), (f"{len(PLUGINS)} plugins", PLUGINS)]:
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            for name in ["work", "config/mote"]:
                (root / name).mkdir(parents=True)
            model = {"id": "m", "context_window": 64000, "max_output_tokens": 4096}
            box = {"api": "openai-chat", "base_url": base, "auth": "none", "models": [model]}
            (root / "config/mote/connections.json").write_text(json.dumps({"box": box}))
            names = ", ".join(f'"{name}"' for name in plugins)
            (root / "init.lua").write_text(f'return {{ {{ dir = "{REPO}", plugins = {{ {names} }} }} }}' if plugins else "return {}")

            ready, request, ending, memory, whole = [], [], [], [], []
            for run in range(WARM_UP + RUNS):
                release.clear()
                agent = Agent(root, f"one{run}-{len(plugins)}")
                took = agent.request()
                held, rss = footprint(agent.process.pid), resident(agent.process.pid)
                assert ({"agent", "process", "infinite_context_recall"} <= tools) == bool(plugins), tools
                release.set()
                ended = agent.finish()
                if run >= WARM_UP:
                    for list_, value in [(ready, agent.ready), (request, took), (memory, held), (whole, rss), (ending, ended)]:
                        list_.append(value)
            print(f"{title}, {RUNS} runs after {WARM_UP} to warm up")
            show("start to first answer line", ready)
            show("start to first model request", request)
            show("end, once told to", ending)
            print(f"  footprint while the model answers  median {statistics.median(memory):6.1f} MiB  from {min(memory):.1f} to {max(memory):.1f}")
            print(f"  resident, with shared pages        median {statistics.median(whole):6.1f} MiB")

            release.clear()
            agents = []
            threads = [threading.Thread(target=lambda n=n: agents.append(Agent(root, f"many{n}-{len(plugins)}"))) for n in range(TOGETHER)]
            for thread in threads:
                thread.start()
            for thread in threads:
                thread.join()
            show(f"{TOGETHER} at once: to first request", [agent.request() for agent in agents])
            print(f"  {TOGETHER} at once: footprint together     {sum(footprint(a.process.pid) for a in agents):6.1f} MiB")
            release.set()
            for agent in agents:
                agent.finish()


main()
