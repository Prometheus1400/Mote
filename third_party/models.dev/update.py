#!/usr/bin/env python3
"""Rewrite src/providers/model_sizes.json from models.dev.

    python3 third_party/models.dev/update.py [saved-api.json]

Without an argument it downloads https://models.dev/api.json. Read the diff
before committing it: a wrong size makes Mote send requests that are refused.
"""
import json
import pathlib
import sys
import urllib.request

ROOT = pathlib.Path(__file__).resolve().parents[2]
# Mote's connection and the provider models.dev lists it under. ChatGPT is not
# there, so src/providers/model_sizes.rs has its sizes. OpenCode Go has only
# the models Mote can use.
CONNECTIONS = {"api-key": "openai", "anthropic": "anthropic", "opencode-go": "opencode-go"}
ONLY = {"opencode-go": {"deepseek-v4.1-flash"}}


def size(model):
    entry = {"context": model["limit"]["context"]}
    steps = [
        tier["tier"]["size"]
        for tier in model.get("cost", {}).get("tiers", [])
        if tier.get("tier", {}).get("type") == "context"
    ]
    if steps:
        entry["price_step"] = min(steps)
    return entry


def main():
    if len(sys.argv) > 1:
        source = json.loads(pathlib.Path(sys.argv[1]).read_text())
    else:
        request = urllib.request.Request(
            "https://models.dev/api.json", headers={"User-Agent": "mote-model-sizes"}
        )
        with urllib.request.urlopen(request, timeout=60) as response:
            source = json.load(response)
    lines = []
    for connection, provider in CONNECTIONS.items():
        models = source[provider]["models"]
        rows = [
            f"    {json.dumps(name)}: {json.dumps(size(model))}"
            for name, model in sorted(models.items())
            # Mote needs tools, which leaves out embedding and image models.
            if model.get("tool_call")
            and model["limit"]["context"] > 0
            and name in ONLY.get(connection, models)
        ]
        if not rows:
            sys.exit(f"models.dev lists no usable model for {provider}")
        lines.append(f"  {json.dumps(connection)}: {{\n" + ",\n".join(rows) + "\n  }")
    target = ROOT / "src/providers/model_sizes.json"
    target.write_text("{\n" + ",\n".join(lines) + "\n}\n")
    print(f"wrote {target.relative_to(ROOT)}")


if __name__ == "__main__":
    main()
