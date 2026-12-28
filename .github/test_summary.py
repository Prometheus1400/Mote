#!/usr/bin/env python3
"""Turn the output of `cargo test --no-fail-fast` into Markdown.

    test_summary.py LOG [NAME=SECONDS]...

Lists every target with its result, then each failure with the command that runs
it alone. Fails when the log is not that of a whole run.
"""
import pathlib
import re
import shlex
import sys

RUNNING = re.compile(r"^\s+Running (?:unittests )?(\S+) \(.*\)$")
DOCS = re.compile(r"^\s+Doc-tests (\S+)$")
RESULT = re.compile(r"^test result: (\w+)\. (\d+) passed; (\d+) failed; (\d+) ignored;.* finished in ([\d.]+)s")
LUA_CASE = re.compile(r"^([\w.-]+/[\w./-]+: .+)$")


def select(target):
    """The Cargo option for a target named by its source file."""
    if target == "src/lib.rs":
        return "--lib"
    if target == "src/main.rs":
        return "--bin mote"
    if target.startswith("tests/"):
        return f"--test {pathlib.Path(target).stem}"
    return "--doc"


def parse(log):
    """Every target that started: its name, result, failed tests and Lua cases."""
    targets = []
    lua = False
    for line in log.splitlines():
        started = RUNNING.match(line) or DOCS.match(line)
        if started:
            targets.append({"name": started[1], "result": None, "failed": [], "lua": []})
            lua = False
            continue
        if not targets:
            continue
        now = targets[-1]
        result = RESULT.match(line)
        if result:
            now["result"] = result.groups()
            lua = False
        elif re.match(r"^test (.+) \.\.\. FAILED$", line):
            now["failed"].append(line[5:-11])
        elif re.match(r"^\d+ of \d+ cases failed:$", line):
            lua = True
        elif line.startswith("note: ") or line.startswith("test "):
            lua = False
        elif lua and LUA_CASE.match(line):
            now["lua"].append(line)
    return targets


def summary(log, times):
    targets = parse(log)
    lines = ["## Tests", ""]
    if times:
        lines += ["| Step | Seconds |", "| --- | ---: |"]
        lines += [f"| {name} | {seconds} |" for name, _, seconds in (one.partition("=") for one in times)] + [""]
    lines += ["| Target | Result | Passed | Failed | Ignored | Seconds |", "| --- | --- | ---: | ---: | ---: | ---: |"]
    for one in targets:
        cells = one["result"] or ("**did not finish**", "", "", "", "")
        lines.append("| " + " | ".join([f"`{one['name']}`", *cells]) + " |")
    failures = []
    for one in targets:
        for name in one["failed"]:
            command = f"cargo test --locked {select(one['name'])} -- --exact {shlex.quote(name)}"
            if name != "plugin_tests::every_plugins_own_tests_pass" or not one["lua"]:
                failures.append((name, command))
        for case in one["lua"]:
            command = f"MOTE_LUA_TESTS={shlex.quote(case)} cargo test --locked --test plugins plugin_tests"
            failures.append((case, command))
    if failures:
        lines += ["", "### Failed", ""]
        for name, command in failures:
            lines += [f"- {name}", "", "  ```sh", f"  {command}", "  ```", ""]
    whole = {"src/lib.rs", "src/main.rs", "tests/suites/agent.rs", "tests/suites/ui.rs", "tests/suites/plugins.rs"}
    missing = sorted(whole - {one["name"] for one in targets if one["result"]})
    if missing:
        lines += ["", f"**Without a result:** {', '.join(missing)}. The build or a test process may have died."]
    return "\n".join(lines) + "\n", not missing


if __name__ == "__main__":
    log = pathlib.Path(sys.argv[1])
    text, complete = summary(log.read_text(errors="replace") if log.is_file() else "", sys.argv[2:])
    print(text)
    sys.exit(0 if complete else 1)
