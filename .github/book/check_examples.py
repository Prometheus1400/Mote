#!/usr/bin/env python3
"""Check the Lua examples of the site against the types of the API.

    check_examples.py [--root DIR]

Each Lua block of the pages in build.py and of the comments in types/mote.lua
is one file for the Lua language server, which knows from types/mote.lua what
exists and which types fit. The tests of Mote load the same examples, but do
not run the functions in them, so a wrong name in one shows only here.

Needs lua-language-server 3, or the path of one in LUA_LANGUAGE_SERVER.
"""

import argparse
import json
import os
import pathlib
import re
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True
import build  # noqa: E402

BLOCK = re.compile(r"^```lua\n(.*?)^```", re.M | re.S)
# One entry of a plugin list, or options of one: no program by itself.
PART = re.compile(r"\s*(?:\{|\w+ = )")
# What a test of a plugin gets from Mote, and what the dock's example leaves out.
GLOBALS = ["open", "test", "eq", "log", "cancel"]


def documents(root):
    """(name, text) of each file with examples, every line in its place."""
    for _, source, _, _ in build.pages(root):
        yield source, (root / source).read_text()
    lines = (root / "types/mote.lua").read_text().split("\n")
    yield "types/mote.lua", "\n".join(line[3:] if line.startswith("---") else "" for line in lines)


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--root", type=pathlib.Path, default=pathlib.Path(__file__).parents[2])
    root = parser.parse_args().root.resolve()
    server = os.environ.get("LUA_LANGUAGE_SERVER", "lua-language-server")
    with tempfile.TemporaryDirectory() as work:
        work = pathlib.Path(work).resolve()
        folder = work / "examples"
        folder.mkdir()
        count = 0
        for name, text in documents(root):
            for block in BLOCK.finditer(text):
                if PART.match(block[1]):
                    continue
                # The file is named after its place, and its lines count from it.
                line = text[: block.start()].count("\n") + 1
                (folder / f"{name.replace('/', '-')}-{line}.lua").write_text(block[1])
                count += 1
        settings = {
            "runtime.version": "Lua 5.4",
            "workspace.library": [str(root / "types")],
            "diagnostics.globals": GLOBALS,
            # An example may show a value and not use it.
            "diagnostics.disable": ["unused-local"],
        }
        (folder / ".luarc.json").write_text(json.dumps(settings))
        command = [server, "--check", str(folder), "--checklevel=Warning", f"--logpath={work / 'log'}"]
        done = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    if count == 0:
        sys.exit("no examples were found")
    if done.returncode:
        print(done.stdout.replace(f"{folder}/", ""))
        sys.exit("A file is named after its document and the line above its example.")
    print(f"Checked {count} examples")


if __name__ == "__main__":
    main()
