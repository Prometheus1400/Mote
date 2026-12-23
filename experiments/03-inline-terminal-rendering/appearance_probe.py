#!/usr/bin/env python3
"""Offline real-terminal appearance capture probe (Phase 8 A/B/C/D/G/H).

Launch a supplied Mote binary in an isolated, detached tmux server under a
short /tmp runtime tree.  The environment is whitelist-scrubbed (PATH,
LANG/LC_ALL plus temp HOME/XDG/TMPDIR/TERM); Mote runs without --connection
and with an empty temp plugin/init directory, so it stays on the offline
scripted route and never reads credentials or starts a model or tool call.
No client attaches to the tmux server and no user terminal or tmux server is
touched.

The probe drives only local interface inputs, gated on observed screen
output (polling waits with timeouts; no fixed sleeps to advance state):

  1. idle with seeded offline history
  2. typing a plain draft without submitting it
  3. Escape with the completion menu open: dismisses the menu and keeps
     the draft (input precedence / 8G)
  4. resize narrow, then wide, asserting the draft survives
  5. /theme preview, sorted bundled-theme navigation, filtered /theme
     lookup, default-dark selection, and cancel when /theme is advertised by
     /commands; otherwise reported as pending until 8B/8H
  6. Ctrl-C clear (when a draft remains), Ctrl-C quit; checks clean exit,
     tmux terminal flags and raw DEC private modes restored (cursor shown,
     alternate screen/mouse/bracketed-paste modes off)

Each stage saves both styled (`capture-pane -p -e`) and plain frames for
visual review, plus the raw pane output trace.  A JSON report records binary
identity (sha256/size/mtime), tmux/TERM/platform, assertions, frame SGR
counts, theme status and known limits.

Usage:
    python3 experiments/03-inline-terminal-rendering/appearance_probe.py \\
        --binary target/debug/mote [--output DIR] [--keep-runtime]
"""
import argparse
import datetime
import glob
import hashlib
import importlib.util
import json
import os
import platform
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
import time

HERE = os.path.dirname(os.path.abspath(__file__))
REPO_ROOT = os.path.realpath(os.path.join(HERE, "..", ".."))

sys.dont_write_bytecode = True
_spec = importlib.util.spec_from_file_location(
    "release_probe", os.path.join(HERE, "release_probe.py"))
rp = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(rp)

CURSOR = chr(0x258C)
DRAFT = "appearance-draft-8h"
SGR_RE = re.compile(r"\x1b\[[0-9;]*m")
ANSI_RE = re.compile(r"\x1b\[[0-9;?]*[ -/]*[@-~]")
DEC_MODE_RE = re.compile(rb"\x1b\[\?([0-9;]+)([hl])")


def bundled_theme_names():
    names = set()
    pattern = re.compile(
        r'(?:register_theme\(\s*|name\s*=\s*)"([^"]+)"')
    themes_dir = os.path.join(REPO_ROOT, "bundled", "ui", "themes")
    for path in sorted(glob.glob(os.path.join(themes_dir, "*.luau"))):
        with open(path, "r", encoding="utf-8") as fh:
            names.update(pattern.findall(fh.read()))
    return tuple(sorted(names))


THEME_NAMES = bundled_theme_names()


class ProbeFailure(Exception):
    pass


def iso_now():
    return datetime.datetime.now(datetime.timezone.utc).isoformat(
        timespec="seconds")


def strip_ansi(text):
    return ANSI_RE.sub("", text)


SGR_FRAME_RE = re.compile(r"\x1b\[([0-9;]*)m")


def _apply_sgr(style, params):
    fg, bg, attrs = style
    attrs = set(attrs)
    codes = [int(part) if part else 0 for part in params.split(";")]
    i = 0
    while i < len(codes):
        code = codes[i]
        if code == 0:
            fg, bg, attrs = None, None, set()
        elif code == 39:
            fg = None
        elif code == 49:
            bg = None
        elif code in (1, 2, 3, 4, 5, 7, 8, 9):
            attrs.add(code)
        elif code in (22, 23, 24, 25, 27, 28, 29):
            attrs.discard(code - 20)
        elif 30 <= code <= 37 or 90 <= code <= 97:
            fg = ("index", code)
        elif 40 <= code <= 47 or 100 <= code <= 107:
            bg = ("index", code)
        elif code in (38, 48) and i + 1 < len(codes):
            target = code
            mode = codes[i + 1]
            if mode == 2 and i + 4 < len(codes):
                color = ("rgb", codes[i + 2], codes[i + 3], codes[i + 4])
                i += 4
            elif mode == 5 and i + 2 < len(codes):
                color = ("index", codes[i + 2])
                i += 2
            else:
                break
            if target == 38:
                fg = color
            else:
                bg = color
        i += 1
    return (fg, bg, tuple(sorted(attrs)))


def normalize(text):
    """Canonicalize a styled capture to visible cells and their styles.

    Tmux/Ratatui may place SGR resets before or after a newline depending on
    the previous frame's screen diff, leaving visually identical screens with
    different byte sequences. Compare each visible character's active style
    so baseline restoration checks real colors and attributes, not reset
    placement.
    """
    lines = []
    cells = []
    style = (None, None, ())
    pos = 0
    for match in SGR_FRAME_RE.finditer(text):
        for ch in text[pos:match.start()]:
            if ch == "\n":
                lines.append(tuple(cells))
                cells = []
            elif ch != "\r":
                cells.append((ch, style))
        style = _apply_sgr(style, match.group(1))
        pos = match.end()
    for ch in text[pos:]:
        if ch == "\n":
            lines.append(tuple(cells))
            cells = []
        elif ch != "\r":
            cells.append((ch, style))
    if cells:
        lines.append(tuple(cells))
    while lines and not lines[-1]:
        lines.pop()
    return tuple(lines)


def sgr_count(text):
    return len(SGR_RE.findall(text))


def short_runtime_root():
    # macOS tmux socket paths are short; keep the runtime root under /tmp.
    base = "/tmp" if os.path.isdir("/tmp") else None
    return tempfile.mkdtemp(prefix="mote-ap-", dir=base)


def default_artifacts_dir():
    base = "/tmp" if os.path.isdir("/tmp") else None
    return tempfile.mkdtemp(prefix="mote-ap-artifacts-", dir=base)


def binary_info(path):
    real = os.path.realpath(path)
    st = os.stat(real)
    digest = hashlib.sha256()
    with open(real, "rb") as fh:
        for chunk in iter(lambda: fh.read(1024 * 1024), b""):
            digest.update(chunk)
    info = {
        "path": os.path.abspath(path),
        "realpath": real,
        "size_bytes": st.st_size,
        "mtime": datetime.datetime.fromtimestamp(
            st.st_mtime, datetime.timezone.utc).isoformat(timespec="seconds"),
        "sha256": digest.hexdigest(),
    }
    # The package version is 0.0.0 today and the binary has no --version.
    cargo = os.path.join(REPO_ROOT, "Cargo.toml")
    if os.path.isfile(cargo):
        with open(cargo, "r", encoding="utf-8") as fh:
            for line in fh:
                m = re.match(r'^version\s*=\s*"([^"]+)"', line)
                if m:
                    info["workspace_package_version"] = m.group(1)
                    break
    return info


class Tmux:
    def __init__(self, runtime_root):
        self.runtime_root = runtime_root
        self.tmux_tmpdir = os.path.join(runtime_root, "tmux")
        os.makedirs(self.tmux_tmpdir, exist_ok=True)
        self.env = rp.scrubbed_env(runtime_root)
        for key in ("XDG_STATE_HOME", "XDG_CACHE_HOME"):
            path = os.path.join(runtime_root, key.lower())
            os.makedirs(path, exist_ok=True)
            self.env[key] = path
        self.env["TMPDIR"] = runtime_root
        self.env["TMUX_TMPDIR"] = self.tmux_tmpdir
        self.env["TERM"] = "xterm-256color"
        for key in ("TMUX", "TMUX_PANE"):
            self.env.pop(key, None)
        self.base = ["tmux", "-L", "ap", "-f", "/dev/null"]

    def run(self, *args, check=False, timeout=8):
        try:
            proc = subprocess.run(
                self.base + list(args), env=self.env, capture_output=True,
                timeout=timeout)
        except subprocess.TimeoutExpired as err:
            raise ProbeFailure(
                f"tmux {' '.join(map(str, args))} timed out: {err}")
        if check and proc.returncode != 0:
            raise ProbeFailure(
                f"tmux {' '.join(map(str, args))} failed "
                f"({proc.returncode}): "
                f"{proc.stderr.decode('utf-8', 'replace').strip()}")
        return proc

    def text(self, *args, check=False):
        proc = self.run(*args, check=check)
        return proc.stdout.decode("utf-8", "replace")

    def start_session(self, name, width, height, cwd):
        os.makedirs(cwd, exist_ok=True)
        self.run("new-session", "-d", "-x", str(width), "-y", str(height),
                 "-s", name, "-c", cwd, "--", "sleep", "300", check=True)
        self.run("set-option", "-g", "status", "off", check=True)
        self.run("set-option", "-g", "remain-on-exit", "on", check=True)
        self.run("set-option", "-g", "window-size", "manual", check=True)
        self.run("set-option", "-g", "history-limit", "10000", check=True)
        self.run("resize-window", "-t", name, "-x", str(width), "-y",
                 str(height), check=True)
        deadline = time.monotonic() + 3.0
        while time.monotonic() < deadline:
            if self.pane_size(name) == (width, height):
                return
            time.sleep(0.01)
        raise ProbeFailure(
            f"pane {name} did not reach {width}x{height}; "
            f"got {self.pane_size(name)}")

    def respawn(self, name, cwd, binary, args):
        self.run("respawn-pane", "-k", "-t", name, "-c", cwd, "--",
                 binary, *args, check=True)

    def attach_pipe(self, target, raw_path):
        path = shlex.quote(raw_path)
        self.run("pipe-pane", "-t", target, f"cat >> {path}", check=True)

    def close_pipe(self, target):
        self.run("pipe-pane", "-t", target)

    def capture_styled(self, target="main", scrollback=False):
        args = ["capture-pane", "-p", "-e", "-t", target]
        if scrollback:
            args += ["-S", "-"]
        proc = self.run(*args)
        if proc.returncode != 0:
            raise ProbeFailure(
                f"capture-pane {target} failed: "
                f"{proc.stderr.decode('utf-8', 'replace').strip()}")
        return proc.stdout.decode("utf-8", "replace")

    def capture_plain(self, target="main", scrollback=False):
        return strip_ansi(self.capture_styled(target, scrollback))

    def send_literal(self, target, text):
        self.run("send-keys", "-t", target, "-l", text, check=True)

    def send_key(self, target, key):
        self.run("send-keys", "-t", target, key, check=True)

    def pane_size(self, target="main"):
        out = self.text(
            "display-message", "-p", "-t", target,
            "#{pane_width} #{pane_height}").strip()
        try:
            w, h = (int(x) for x in out.split())
        except Exception:
            return (None, None)
        return (w, h)

    def pane_dead(self, target="main"):
        out = self.text(
            "display-message", "-p", "-t", target,
            "#{pane_dead} #{pane_dead_status} #{pane_current_command}").strip()
        parts = out.split()
        dead = parts[0] == "1" if parts else False
        status = None
        if len(parts) > 1:
            try:
                status = int(parts[1])
            except ValueError:
                status = None
        return dead, status, out

    def pane_flags(self, target="main"):
        out = self.text(
            "display-message", "-p", "-t", target,
            "#{alternate_on} #{cursor_flag} #{mouse_any_flag} "
            "#{keypad_flag} #{pane_dead} #{pane_dead_status}").strip()
        parts = out.split()
        names = ("alternate_on", "cursor_flag", "mouse_any_flag",
                 "keypad_flag", "pane_dead", "pane_dead_status")
        return dict(zip(names, parts))

    def kill_server(self):
        self.run("kill-server")


def wait_stable(tmux, target, predicate, desc, timeout, allow_dead=False,
                scrollback=False, stable_polls=2):
    """Poll captured output until predicate holds and capture is quiescent."""
    deadline = time.monotonic() + timeout
    last = None
    same = 0
    plain_seen = ""
    while True:
        styled = tmux.capture_styled(target, scrollback=scrollback)
        plain = strip_ansi(styled)
        plain_seen = plain
        ok = predicate(plain, styled)
        if ok:
            if last == styled:
                same += 1
            else:
                same = 1
            if same >= stable_polls:
                return styled, plain
        else:
            same = 0
        last = styled
        if not allow_dead:
            try:
                dead, status, raw = tmux.pane_dead(target)
            except ProbeFailure:
                dead, status, raw = True, None, "pane disappeared"
            if dead:
                raise ProbeFailure(
                    f"pane died while waiting for {desc} "
                    f"(status={status}, {raw}); last screen:\n{plain_seen}")
        if time.monotonic() >= deadline:
            raise ProbeFailure(
                f"timed out waiting for {desc}; last screen:\n{plain_seen}")
        time.sleep(0.01)


def completion_menu_rows(plain):
    """Rows of the composer completion menu from the live screen.

    The structured composer marks the selected completion with a leading
    marker glyph (default "▌"), unselected rows with blanks, and shows the
    suggestion's detail after an em dash plus its source in parentheses.
    """
    rows = []
    for line in plain.splitlines():
        if " — " not in line:
            continue
        selected = line.startswith("▌ ")
        unselected = line.startswith("  ") and not selected
        if selected or unselected:
            source_match = re.search(r"\(([^()]*)\)\s*$", line)
            rows.append({
                "line": line,
                "selected": selected,
                "source": source_match.group(1) if source_match else "",
            })
    return rows


def menu_looks_open(plain):
    return bool(completion_menu_rows(plain))


def composer_slash_present(plain):
    # Structured composer uses the styled prompt marker (default "›") and
    # cursor glyph; legacy plain composer used ">".
    return any(
        line.strip().startswith(("› /", "> /"))
        for line in plain.splitlines())


def composer_rule_widths(plain):
    return sorted({
        len(line.strip())
        for line in plain.splitlines()
        if line.strip() and set(line.strip()) == {"─"}
    })


def composer_matches_width(plain, width):
    return width in composer_rule_widths(plain)


def visible_draft(plain, draft):
    return draft in plain


def theme_picker_rows(plain):
    rows = []
    for line in plain.splitlines():
        stripped = line.strip()
        if stripped.startswith("› "):
            name = stripped[2:].strip()
            if name in THEME_NAMES:
                rows.append(name)
        elif stripped in THEME_NAMES:
            rows.append(stripped)
    return rows


def theme_picker_selected(plain):
    for line in plain.splitlines():
        stripped = line.strip()
        if stripped.startswith("› "):
            name = stripped[2:].strip()
            if name in THEME_NAMES:
                return name
    return None


def theme_picker_header_present(plain):
    lines = [line.strip().lower() for line in plain.splitlines()]
    if any("theme>" in line for line in lines):
        return True
    return any(line in ("theme", "themes", "select theme") for line in lines)


def theme_picker_hint_present(plain):
    for line in plain.splitlines():
        lower = line.lower()
        if "esc" in lower and any(
                word in lower for word in ("cancel", "close", "dismiss")):
            return True
    return False


def theme_picker_query(plain):
    for line in plain.splitlines():
        match = re.match(r"(?i)^\s*themes?>\s*(.*)$", line)
        if match:
            return match.group(1).replace(CURSOR, "").strip()
    return None


def theme_picker_visible(plain):
    return (
        theme_picker_header_present(plain)
        and theme_picker_hint_present(plain)
        and bool(theme_picker_rows(plain)))


def save_frame(artifact_dir, name, styled, stages):
    ansi_name = f"{name}.ansi"
    plain_name = f"{name}.txt"
    with open(os.path.join(artifact_dir, ansi_name), "wb") as fh:
        fh.write(styled.encode("utf-8"))
    plain = strip_ansi(styled)
    with open(os.path.join(artifact_dir, plain_name), "wb") as fh:
        fh.write(plain.encode("utf-8"))
    meta = {
        "name": name,
        "ansi": ansi_name,
        "plain": plain_name,
        "sgr_sequences": sgr_count(styled),
        "bytes": len(styled.encode("utf-8")),
    }
    stages.append(meta)
    return meta


def discover_theme_command(tmux, runtime_root, binary, init_path, timeout):
    """Run a separate clean session with /commands to see if /theme exists."""
    root = os.path.join(runtime_root, "discover")
    store = os.path.join(root, "store")
    work = os.path.join(root, "work")
    rp.seed_store(store, work, 2)
    args = ["--session", "s1", "--store", store, "--dir", work,
            "--init", init_path, "--home", os.path.join(root, "home")]
    result = {"available": False, "status": "pending",
              "detail": "/theme not advertised by /commands"}
    tmux.start_session("discover", 160, 60, work)
    tmux.respawn("discover", work, binary, args)
    try:
        wait_stable(
            tmux, "discover",
            lambda plain, styled: CURSOR in plain,
            "discovery idle marker", timeout)
        tmux.send_literal("discover", "/commands")
        styled, plain = wait_stable(
            tmux, "discover",
            lambda plain, styled: "/commands" in plain,
            "discovery command draft", timeout)
        if menu_looks_open(plain):
            tmux.send_key("discover", "Escape")
            wait_stable(
                tmux, "discover",
                lambda plain, styled: (
                    not menu_looks_open(plain) and "/commands" in plain),
                "discovery menu dismissal", timeout)
        tmux.send_key("discover", "Enter")
        styled, plain = wait_stable(
            tmux, "discover",
            lambda plain, styled: "commands:" in plain,
            "discovery /commands output", timeout, scrollback=True)
        lines = [line.strip() for line in plain.splitlines()]
        result["commands_seen"] = len(
            [line for line in lines if line.startswith("/")])
        theme_lines = [
            line for line in lines
            if re.match(r"^\s*/?theme(?:\s|—|-|$)", line)
        ]
        result["theme_lines"] = theme_lines[:3]
        if theme_lines:
            result["available"] = True
            result["status"] = "available"
            result["detail"] = "found /theme in /commands"
        return result
    except ProbeFailure as err:
        result["status"] = "pending"
        result["detail"] = (
            f"theme availability discovery failed before main run: {err}")
        return result
    finally:
        tmux.kill_server()


def terminal_restore_from_raw(raw):
    active = {}
    for match in DEC_MODE_RE.finditer(raw):
        set_mode = match.group(2) == b"h"
        for part in match.group(1).split(b";"):
            if part.isdigit():
                active[int(part)] = set_mode
    leftover = sorted(mode for mode, on in active.items()
                      if on and mode != 25)
    cursor_mode = active.get(25)
    cursor_ok = cursor_mode is not False
    return {
        "cursor_visible_after_restore": cursor_ok,
        "cursor_mode_last": cursor_mode,
        "leftover_private_modes": leftover,
        "private_modes_last": {str(k): v for k, v in sorted(active.items())},
        "ok": cursor_ok and not leftover,
    }


def wait_raw_restore(raw_path, timeout):
    deadline = time.monotonic() + timeout
    last = None
    while True:
        if os.path.isfile(raw_path):
            with open(raw_path, "rb") as fh:
                raw = fh.read()
            last = raw
            restored = terminal_restore_from_raw(raw)
            if raw and restored["ok"]:
                return raw, restored
        if time.monotonic() >= deadline:
            raw = last or b""
            restored = terminal_restore_from_raw(raw)
            restored["ok"] = False
            restored["timeout"] = True
            return raw, restored
        time.sleep(0.01)


def run_probe(args, report):
    runtime_root = short_runtime_root()
    report["runtime_dir"] = runtime_root
    report["retained_runtime"] = bool(args.keep_runtime)
    artifact_dir = args.output or default_artifacts_dir()
    os.makedirs(artifact_dir, exist_ok=True)
    report["artifacts_dir"] = artifact_dir
    report["frames_dir"] = artifact_dir

    tmux = Tmux(runtime_root)
    failures = report["failures"]
    assertions = report["assertions"]
    stages = report["stages"]
    raw_path = os.path.join(artifact_dir, "raw-output.bin")

    def assertion(name, ok, detail=""):
        assertions.append({"name": name, "ok": bool(ok), "detail": detail})
        if not ok:
            failures.append(f"{name}: {detail}" if detail else name)

    def require(name, ok, detail=""):
        assertion(name, ok, detail)
        if not ok:
            raise ProbeFailure(detail or name)

    try:
        binary = report["binary"]["realpath"]
        init_dir = os.path.join(runtime_root, "plugins")
        init_path = rp.write_plugin(init_dir, "empty.luau", "return {}\n")
        report["init"] = init_path
        store = os.path.join(runtime_root, "store")
        work = os.path.join(runtime_root, "work")
        rp.seed_store(store, work, args.entries)
        report["seed_entries"] = args.entries
        report["store"] = store
        report["work"] = work
        require("isolated environment has no inherited credential names",
                all(key not in tmux.env for key in (
                    "OPENAI_API_KEY", "ANTHROPIC_API_KEY", "CHATGPT_ACCOUNT",
                    "MOTE_TOKEN", "AWS_SECRET_ACCESS_KEY")),
                "scrubbed env only includes PATH/LANG/LC_ALL and temp paths")

        theme_info = discover_theme_command(
            tmux, runtime_root, binary, init_path, args.timeout)
        report["theme"] = theme_info

        main_args = ["--session", "s1", "--store", store, "--dir", work,
                     "--init", init_path, "--home",
                     os.path.join(runtime_root, "home")]

        if os.path.exists(raw_path):
            os.remove(raw_path)
        tmux.start_session("main", args.cols, args.rows, work)
        tmux.attach_pipe("main", raw_path)
        tmux.respawn("main", work, binary, main_args)

        seed_tail = f"seed-tail-{args.entries}"
        styled, plain = wait_stable(
            tmux, "main",
            lambda plain, styled: (
                CURSOR in plain and seed_tail in plain),
            "idle marker and seeded history", args.timeout)
        save_frame(artifact_dir, "idle", styled, stages)
        assertion("idle reached with seeded history",
                  CURSOR in plain and seed_tail in plain,
                  f"marker and {seed_tail} visible")
        assertion("structured composer shows bordered prompt",
                  composer_matches_width(plain, args.cols) and "›" in plain,
                  f"border width {args.cols}, prompt marker visible")

        # Typing a plain draft, without Enter.
        tmux.send_literal("main", DRAFT)
        styled, plain = wait_stable(
            tmux, "main",
            lambda plain, styled: visible_draft(plain, DRAFT),
            "typed draft", args.timeout)
        save_frame(artifact_dir, "typing", styled, stages)
        assertion("typed draft visible", visible_draft(plain, DRAFT), DRAFT)

        # Clear the plain draft before exercising Escape in the slash menu.
        tmux.send_key("main", "C-c")
        wait_stable(
            tmux, "main",
            lambda plain, styled: not visible_draft(plain, DRAFT),
            "plain draft cleared with Ctrl-C", args.timeout)

        # Escape precedence: open the completion menu on '/', dismiss it with
        # Escape, and check the typed slash draft remains.
        tmux.send_literal("main", "/")
        styled, plain = wait_stable(
            tmux, "main",
            lambda plain, styled: (
                composer_slash_present(plain) and menu_looks_open(plain)),
            "completion menu open", args.timeout)
        save_frame(artifact_dir, "menu", styled, stages)
        menu_rows = completion_menu_rows(plain)
        assertion("completion menu shows selected marker and source",
                  any(row["selected"] and row["source"] for row in menu_rows),
                  f"rows={len(menu_rows)}")
        tmux.send_key("main", "Escape")
        styled, plain = wait_stable(
            tmux, "main",
            lambda plain, styled: (
                composer_slash_present(plain)
                and not menu_looks_open(plain)),
            "Escape dismisses menu while keeping draft", args.timeout)
        save_frame(artifact_dir, "escape", styled, stages)
        assertion("Escape dismisses menu and keeps slash draft",
                  composer_slash_present(plain)
                  and not menu_looks_open(plain),
                  "menu closed, draft '/' still visible")

        # Clear the slash draft with Ctrl-C (ordinary draft clear, not quit).
        tmux.send_key("main", "C-c")
        wait_stable(
            tmux, "main",
            lambda plain, styled: not composer_slash_present(plain),
            "slash draft cleared with Ctrl-C", args.timeout)

        # Type the draft that must survive narrow and wide resizes.
        tmux.send_literal("main", DRAFT)
        wait_stable(
            tmux, "main",
            lambda plain, styled: visible_draft(plain, DRAFT),
            "draft before resize", args.timeout)

        tmux.run("resize-window", "-t", "main", "-x", str(args.narrow_cols),
                 "-y", str(args.narrow_rows), check=True)
        styled, plain = wait_stable(
            tmux, "main",
            lambda plain, styled: (
                tmux.pane_size("main")
                == (args.narrow_cols, args.narrow_rows)
                and composer_matches_width(plain, args.narrow_cols)
                and visible_draft(plain, DRAFT)),
            "narrow resize with draft", args.timeout)
        save_frame(artifact_dir, "resize-narrow", styled, stages)
        assertion("draft survives narrow resize", visible_draft(plain, DRAFT),
                  f"{args.narrow_cols}x{args.narrow_rows}")

        tmux.run("resize-window", "-t", "main", "-x", str(args.wide_cols),
                 "-y", str(args.wide_rows), check=True)
        styled, plain = wait_stable(
            tmux, "main",
            lambda plain, styled: (
                tmux.pane_size("main") == (args.wide_cols, args.wide_rows)
                and composer_matches_width(plain, args.wide_cols)
                and visible_draft(plain, DRAFT)),
            "wide resize with draft", args.timeout)
        save_frame(artifact_dir, "resize-wide", styled, stages)
        assertion("draft survives wide resize", visible_draft(plain, DRAFT),
                  f"{args.wide_cols}x{args.wide_rows}")

        # Restore ordinary dimensions before theme/quit checks.
        tmux.run("resize-window", "-t", "main", "-x", str(args.cols),
                 "-y", str(args.rows), check=True)
        wait_stable(
            tmux, "main",
            lambda plain, styled: (
                tmux.pane_size("main") == (args.cols, args.rows)
                and composer_matches_width(plain, args.cols)
                and visible_draft(plain, DRAFT)),
            "ordinary resize with draft", args.timeout)

        theme_checked = False
        assertion("bundled theme names discovered", len(THEME_NAMES) == 14,
                  f"{len(THEME_NAMES)} names: {', '.join(THEME_NAMES)}")
        report["theme"]["names"] = list(THEME_NAMES)
        if theme_info["available"]:
            # Clear only after draft-survival assertions; /theme submission
            # consumes the command draft itself.
            tmux.send_key("main", "C-c")
            wait_stable(
                tmux, "main",
                lambda plain, styled: not visible_draft(plain, DRAFT),
                "draft cleared before /theme", args.timeout)
            before_styled, before_plain = wait_stable(
                tmux, "main",
                lambda plain, styled: not visible_draft(plain, DRAFT),
                "theme baseline", args.timeout)
            save_frame(artifact_dir, "theme-before", before_styled, stages)

            tmux.send_literal("main", "/theme")
            styled, plain = wait_stable(
                tmux, "main",
                lambda plain, styled: "/theme" in plain,
                "/theme draft", args.timeout)
            if menu_looks_open(plain):
                tmux.send_key("main", "Escape")
                wait_stable(
                    tmux, "main",
                    lambda plain, styled: (
                        "/theme" in plain and not menu_looks_open(plain)),
                    "/theme menu dismissal", args.timeout)
            tmux.send_key("main", "Enter")
            open_styled, plain = wait_stable(
                tmux, "main",
                lambda plain, styled: theme_picker_visible(plain),
                "/theme picker", args.timeout)
            save_frame(artifact_dir, "theme-open", open_styled, stages)
            assertion("theme picker shows header and key hint",
                      theme_picker_header_present(plain)
                      and theme_picker_hint_present(plain),
                      "theme header and Esc hint visible")
            sorted_names = sorted(THEME_NAMES)
            open_rows = theme_picker_rows(plain)
            open_selected = theme_picker_selected(plain)
            assertion("theme picker lists all bundled themes in sorted order",
                      open_rows == sorted_names
                      and open_selected == "default-dark",
                      f"rows={open_rows} selected={open_selected}")
            report["theme"]["initial_selected"] = open_selected

            # Preview with the picker's next-row key, observed through a
            # changed styled capture (colors/attributes should change).
            current_index = sorted_names.index("default-dark")
            next_name = sorted_names[current_index + 1]
            tmux.send_key("main", "Down")
            preview_styled, preview_plain = wait_stable(
                tmux, "main",
                lambda plain, styled: (
                    theme_picker_selected(plain) == next_name
                    and normalize(styled) != normalize(open_styled)),
                "theme preview change", args.timeout)
            save_frame(artifact_dir, "theme-preview", preview_styled, stages)
            assertion("theme picker Down follows sorted theme order",
                      theme_picker_selected(preview_plain) == next_name,
                      f"selected={theme_picker_selected(preview_plain)} "
                      f"expected={next_name}")
            assertion("theme preview changes styled frame",
                      normalize(preview_styled) != normalize(open_styled),
                      f"sgr open={sgr_count(open_styled)} "
                      f"preview={sgr_count(preview_styled)}")

            # Escape cancels preview; live screen must return to baseline.
            tmux.send_key("main", "Escape")
            cancel_styled, _ = wait_stable(
                tmux, "main",
                lambda plain, styled: (
                    normalize(styled) == normalize(before_styled)),
                "theme cancel restores baseline", args.timeout)
            save_frame(artifact_dir, "theme-cancel", cancel_styled, stages)
            assertion("theme cancel restores prior styled screen",
                      normalize(cancel_styled) == normalize(before_styled),
                      "canonical styled cells equal pre-theme baseline")

            # Reopen and filter the 14-name picker; rows must narrow to the
            # matching sorted subset with the first match selected.
            tmux.send_literal("main", "/theme")
            wait_stable(
                tmux, "main",
                lambda plain, styled: "/theme" in plain,
                "filtered /theme draft", args.timeout)
            if menu_looks_open(plain):
                tmux.send_key("main", "Escape")
                wait_stable(
                    tmux, "main",
                    lambda plain, styled: (
                        "/theme" in plain and not menu_looks_open(plain)),
                    "filtered /theme menu dismissal", args.timeout)
            tmux.send_key("main", "Enter")
            wait_stable(
                tmux, "main",
                lambda plain, styled: (
                    theme_picker_visible(plain)
                    and theme_picker_selected(plain) == "default-dark"),
                "filtered /theme picker", args.timeout)
            tmux.send_literal("main", "tokyo")
            filtered_names = [name for name in sorted_names if "tokyo" in name]
            filtered_styled, filtered_plain = wait_stable(
                tmux, "main",
                lambda plain, styled: (
                    theme_picker_rows(plain) == filtered_names
                    and theme_picker_selected(plain) == filtered_names[0]
                    and theme_picker_query(plain) == "tokyo"),
                "filtered theme picker", args.timeout)
            save_frame(artifact_dir, "theme-filtered", filtered_styled, stages)
            assertion("theme filter narrows sorted matches",
                      theme_picker_rows(filtered_plain) == filtered_names
                      and theme_picker_selected(filtered_plain)
                      == filtered_names[0],
                      f"rows={theme_picker_rows(filtered_plain)} "
                      f"selected={theme_picker_selected(filtered_plain)}")
            tmux.send_key("main", "Escape")
            filtered_cancel, _ = wait_stable(
                tmux, "main",
                lambda plain, styled: (
                    normalize(styled) == normalize(before_styled)),
                "filtered theme cancel restores baseline", args.timeout)
            save_frame(artifact_dir, "theme-filtered-cancel",
                       filtered_cancel, stages)
            assertion("filtered theme cancel restores prior styled screen",
                      normalize(filtered_cancel) == normalize(before_styled),
                      "canonical styled cells equal pre-theme baseline")
            theme_info["status"] = "checked"
            theme_info["detail"] = (
                "sorted picker with default-dark, next-row preview, filtered "
                "tokyo matches, and Escape baseline restore")
            theme_checked = True
        else:
            theme_info["status"] = "pending"

        # Quit: clear any remaining draft, then Ctrl-C quits from empty draft.
        if not theme_checked:
            tmux.send_key("main", "C-c")
            wait_stable(
                tmux, "main",
                lambda plain, styled: not visible_draft(plain, DRAFT),
                "draft cleared before quit", args.timeout)
        tmux.send_key("main", "C-c")
        deadline = time.monotonic() + args.timeout
        dead = False
        status = None
        raw_dead = ""
        while True:
            try:
                dead, status, raw_dead = tmux.pane_dead("main")
            except ProbeFailure:
                dead, status, raw_dead = False, None, "pane disappeared"
            if dead:
                break
            if time.monotonic() >= deadline:
                break
            time.sleep(0.01)
        require("Ctrl-C quit exits pane", dead, raw_dead)
        require("Mote exit status is 0", status == 0, f"status={status}")
        save_frame(artifact_dir, "quit-final",
                   tmux.capture_styled("main"), stages)
        final_scroll = tmux.capture_styled("main", scrollback=True)
        save_frame(artifact_dir, "final-scrollback", final_scroll, stages)
        scrollback_plain = strip_ansi(final_scroll)
        tail_marker = f"seed-tail-{args.entries}"
        seed_markers = []
        for i in range(1, args.entries // 2 + 1):
            seed_markers.append(f"u{i}")
            seed_markers.append(
                tail_marker if 2 * i == args.entries else f"a{i}")
        marker_counts = {
            marker: len(re.findall(
                rf"(?<![A-Za-z0-9_-]){re.escape(marker)}(?![A-Za-z0-9_-])",
                scrollback_plain))
            for marker in dict.fromkeys(seed_markers + [tail_marker])
        }
        assertion("scrollback preserves seeded history without duplication or loss",
                  marker_counts[tail_marker] == 1
                  and all(marker_counts[m] == 1 for m in seed_markers),
                  f"{tail_marker} count={marker_counts[tail_marker]}; "
                  f"marker counts={marker_counts}")

        # Close pipe and wait for flushed raw bytes with terminal restoration.
        tmux.close_pipe("main")
        raw, restored = wait_raw_restore(raw_path, 3.0)
        report["raw_output"] = {
            "file": "raw-output.bin",
            "bytes": len(raw),
            "terminal_restore": restored,
        }
        assertion("raw output captured", len(raw) > 0,
                  f"{len(raw)} bytes in raw-output.bin")
        assertion("terminal cursor visibility restored",
                  restored["cursor_visible_after_restore"],
                  f"DEC mode 25 last={restored['cursor_mode_last']}")
        assertion("terminal private modes restored",
                  not restored["leftover_private_modes"],
                  f"leftover={restored['leftover_private_modes']}")
        flags = tmux.pane_flags("main")
        report["pane_flags_after_exit"] = flags
        assertion("alternate screen off after exit",
                  flags.get("alternate_on") == "0",
                  f"flags={flags}")
        assertion("mouse reporting off after exit",
                  flags.get("mouse_any_flag") == "0",
                  f"flags={flags}")
        assertion("keypad mode off after exit",
                  flags.get("keypad_flag") == "0",
                  f"flags={flags}")
        report["status"] = "ok" if not failures else "failed"
    except ProbeFailure as err:
        report["failure"] = str(err)
        if "failure" not in report["failures"]:
            report["failures"].append(str(err))
        report["status"] = "failed"
        try:
            if os.path.isdir(artifact_dir):
                styled = tmux.capture_styled("main")
                save_frame(artifact_dir, "failure", styled, stages)
        except Exception:
            pass
    finally:
        try:
            tmux.close_pipe("main")
        except Exception:
            pass
        try:
            tmux.kill_server()
        except Exception:
            pass
        if not args.keep_runtime:
            shutil.rmtree(runtime_root, ignore_errors=True)
        else:
            report["runtime_dir_retained"] = runtime_root


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--binary", required=True,
                        help="path to the Mote binary to launch")
    parser.add_argument("--output", help="artifact directory (default: new "
                        "temp dir under /tmp)")
    parser.add_argument("--timeout", type=float, default=8.0,
                        help="per-stage observed-output timeout seconds")
    parser.add_argument("--cols", type=int, default=80)
    parser.add_argument("--rows", type=int, default=24)
    parser.add_argument("--narrow-cols", type=int, default=44)
    parser.add_argument("--narrow-rows", type=int, default=18)
    parser.add_argument("--wide-cols", type=int, default=120)
    parser.add_argument("--wide-rows", type=int, default=30)
    parser.add_argument("--entries", type=int, default=10,
                        help="seeded offline session entries (default 10)")
    parser.add_argument("--keep-runtime", action="store_true",
                        help="keep the isolated HOME/XDG/tmux runtime tree")
    args = parser.parse_args(argv)

    if not os.path.isfile(args.binary) or not os.access(args.binary, os.X_OK):
        print(f"appearance_probe: not an executable binary: {args.binary}",
              file=sys.stderr)
        return 2

    report = {
        "probe": "appearance_probe",
        "started_at": iso_now(),
        "invocation": shlex.join([sys.executable] + sys.argv),
        "binary": binary_info(args.binary),
        "platform": platform.platform(),
        "python": platform.python_version(),
        "tmux_version": subprocess.run(
            ["tmux", "-V"], capture_output=True, text=True).stdout.strip(),
        "term": "xterm-256color",
        "dimensions": {
            "ordinary": [args.cols, args.rows],
            "narrow": [args.narrow_cols, args.narrow_rows],
            "wide": [args.wide_cols, args.wide_rows],
        },
        "theme": {"available": False, "status": "pending"},
        "assertions": [],
        "stages": [],
        "failures": [],
        "limits": [
            "Runs the offline scripted route without --connection; no "
            "credentials, real account, model or tool execution.",
            "/theme preview/cancel is skipped and reported pending "
            "until /theme is advertised by /commands; confirm/restart and "
            "per-theme comparisons belong to 8B/8H.",
            "Draft survival is asserted through Escape menu dismissal and "
            "narrow/wide resizes; plain Escape with no menu clears the draft "
            "in the pre-8G binary. /theme slash submission consumes its own "
            "command draft, so a preview invoked over an existing draft "
            "needs the 8B/8G binding and is not exercised here.",
            "When /theme becomes available the probe expects its picker to "
            "show the bundled theme names and Down to change the preview "
            "before Escape restores the styled baseline; adjust that key or "
            "label gate when 8B/8D settles the picker.",
            "Detached tmux only (TERM=xterm-256color, capture-pane -p -e); "
            "Rex/SSH/other terminals and real cursor blink are not tested.",
            "Waits poll observed output/quiescence with timeouts; no fixed "
            "sleeps advance test state.",
            "SGR/color presence depends on the build and selected theme; "
            "the report records actual SGR counts per frame (the neutral "
            "8A DefaultPalette build emits none).",
        ],
    }

    run_probe(args, report)

    report_path = os.path.join(report.get("artifacts_dir", "."),
                               "report.json")
    try:
        with open(report_path, "w", encoding="utf-8") as fh:
            json.dump(report, fh, indent=2, sort_keys=True)
            fh.write("\n")
    except OSError:
        pass

    print(f"appearance_probe status: {report.get('status', 'failed')}")
    print(f"binary: {report['binary']['realpath']} "
          f"sha256={report['binary']['sha256'][:16]}… "
          f"size={report['binary']['size_bytes']} "
          f"mtime={report['binary']['mtime']}")
    print(f"tmux: {report['tmux_version']}  TERM: {report['term']}  "
          f"platform: {report['platform']}")
    print(f"artifacts: {report.get('artifacts_dir')}")
    print(f"theme: {report['theme'].get('status')} "
          f"({report['theme'].get('detail', '')})")
    for stage in report["stages"]:
        print(f"  frame {stage['name']}: {stage['ansi']} "
              f"(sgr={stage['sgr_sequences']}, bytes={stage['bytes']})")
    for item in report["assertions"]:
        mark = "ok" if item["ok"] else "FAIL"
        detail = f" — {item['detail']}" if item["detail"] else ""
        print(f"  [{mark}] {item['name']}{detail}")
    if report["failures"]:
        print("failures:")
        for failure in report["failures"]:
            print(f"  - {failure}")
    print(f"report: {report_path}")
    return 0 if report.get("status") == "ok" else 1


if __name__ == "__main__":
    sys.exit(main())
