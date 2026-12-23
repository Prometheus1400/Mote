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

The captured raw pane trace must show one paired visible-clear and
scrollback-purge replacement (`CSI 2 J` then `CSI 3 J`) per settled resize
and none for /theme open, preview or cancel. The final scrollback markers
are checked against the replay bytes after the last replacement purge.

The default appearance is borderless: user and composer rows share a
full-width padded `message.userBackground` band, with a one-space inset,
no `›` prompt marker, and a thin `▏` caret. Each stage saves both styled
(`capture-pane -p -e -N`) and plain frames for visual review, plus the raw
pane output trace.  A JSON report records binary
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

CURSOR = chr(0x258F)
PICKER_CURSOR = chr(0x258C)
PLACEHOLDER = "Write a message…"
DRAFT = "appearance-draft-8h"
SGR_RE = re.compile(r"\x1b\[[0-9;]*m")
ANSI_RE = re.compile(r"\x1b\[[0-9;?]*[ -/]*[@-~]")
DEC_MODE_RE = re.compile(rb"\x1b\[\?([0-9;]+)([hl])")


def bundled_theme_names():
    names = set()
    pattern = re.compile(
        r'(?:register_theme\(\s*|name\s*=\s*)"([^"]+)"')
    themes_dir = os.path.join(REPO_ROOT, "bundled", "ui", "themes")
    for path in sorted(glob.glob(os.path.join(themes_dir, "*.lua"))):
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


def normalize(text, trim_trailing=True):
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
    if trim_trailing:
        while lines and not lines[-1]:
            lines.pop()
    return tuple(lines)


def row_text(row):
    return "".join(ch for ch, _ in row)


def row_blank(row):
    return not row_text(row).strip()


def row_unpainted_blank(row):
    """True for a blank row with only default (unpainted) cell styles."""
    default_style = (None, None, ())
    return row_blank(row) and all(style == default_style for _, style in row)


def uniform_row_background(row):
    """Background shared by every cell, None for default, or "mixed"."""
    if not row:
        return None
    bg = row[0][1][1]
    if all(style[1] == bg for _, style in row):
        return bg
    return "mixed"


def live_band_bounds(styled):
    """Lines of the screen, start and end of the composer's uniform band,
    and its background token.

    The borderless composer follows the transcript and is surrounded by
    full-width padded rows in its configured background. Locate the lowest
    non-default uniform band row (footer rows below it may wrap) and walk
    upward over contiguous rows sharing that background. Rows above the
    transcript and unused rows below the footer stay outside the live band.
    """
    lines = normalize(styled)
    band_end = None
    bg = None
    for index in range(len(lines) - 1, -1, -1):
        candidate = uniform_row_background(lines[index])
        if candidate not in (None, "mixed"):
            band_end = index + 1
            bg = candidate
            break
    if band_end is None:
        return lines, None, None, None
    start = band_end - 1
    while start > 0 and uniform_row_background(lines[start - 1]) == bg:
        start -= 1
    return lines, start, band_end, bg


def live_frame_rows(styled):
    """Styled rows of the borderless composer band through the footer."""
    lines, start, _, _ = live_band_bounds(styled)
    if start is None:
        return ()
    return tuple(lines[start:])


def live_frame_plain(styled):
    return tuple(
        "".join(ch for ch, _ in row).rstrip()
        for row in live_frame_rows(styled)
    )


def composer_band_rows(styled, width):
    """Composer rows from its padded top row through its padded bottom row.

    Every band cell must share one non-default background and span the full
    pane width; the band must contain the caret glyph. Menu rows are included
    while a completion menu is open.
    """
    lines, start, end, bg = live_band_bounds(styled)
    if start is None or end is None or bg is None or bg == "mixed":
        return None
    band = lines[start:end]
    if not band or any(len(row) != width for row in band):
        return None
    if any(uniform_row_background(row) != bg for row in band):
        return None
    if not any(CURSOR in row_text(row) for row in band):
        return None
    return band


def empty_composer_band(styled, width):
    """The three baseline band rows: blank pad, caret+placeholder, blank pad."""
    band = composer_band_rows(styled, width)
    if band is None or len(band) != 3:
        return None
    top, content, bottom = band
    if not row_blank(top) or not row_blank(bottom):
        return None
    pattern = (r" " + re.escape(CURSOR) + r" ?" +
               re.escape(PLACEHOLDER))
    if not re.fullmatch(pattern, row_text(content).rstrip()):
        return None
    return band


def empty_composer_style_check(styled, width):
    band = empty_composer_band(styled, width)
    if band is None:
        return False
    top, content, bottom = band
    bg = uniform_row_background(top)
    text = row_text(content)
    caret_index = text.index(CURSOR)
    placeholder_index = text.index(PLACEHOLDER)
    caret_style = content[caret_index][1]
    placeholder_style = content[placeholder_index][1]
    return (
        bg is not None
        and uniform_row_background(bottom) == bg
        and uniform_row_background(content) == bg
        and text[0] == " "
        and content[0][1][1] == bg
        and caret_style[0] is not None
        and placeholder_style[0] is not None
        and caret_style[0] != placeholder_style[0]
        and caret_style[1] == bg
        and placeholder_style[1] == bg
    )


def band_follows_marker(styled, expected_marker):
    """True when exactly one unpainted blank gap row separates the final
    transcript row expected_marker from the composer's padded top row."""
    lines, start, _, _ = live_band_bounds(styled)
    if start is None or start < 2:
        return False
    gap = lines[start - 1]
    previous = lines[start - 2]
    return (
        row_unpainted_blank(gap)
        and row_text(previous).rstrip() == " " + expected_marker
        and uniform_row_background(previous) is None
    )


def transcript_layout_checks(styled, width):
    """Check padded user bands and one-space-inset assistant prose.

    Returns (users, bad_users, assistants, bad_assistants, problems).
    Only fully visible rows are classified; the first clipped row above the
    viewport is ignored.
    """
    lines, start, _, composer_bg = live_band_bounds(styled)
    if start is None:
        start = len(lines)
    users = []
    bad_users = []
    assistants = []
    bad_assistants = []
    for index, row in enumerate(lines):
        text = row_text(row).rstrip()
        if re.fullmatch(r" u\d+", text):
            if index == 0 or index + 1 >= len(lines):
                continue
            name = text.strip()
            users.append(name)
            issues = []
            if len(row) != width:
                issues.append(f"user row width {len(row)} != {width}")
            if uniform_row_background(row) != composer_bg:
                issues.append("user row not on composer background band")
            if text != " " + name or "›" in text:
                issues.append(f"bad user inset or marker: {text!r}")
            marker_index = text.index(name[0])
            if row[marker_index][1][0] is None:
                issues.append("user text has no foreground style")
            for label, neighbour in (("above", lines[index - 1]),
                                     ("below", lines[index + 1])):
                if (
                    len(neighbour) != width
                    or not row_blank(neighbour)
                    or uniform_row_background(neighbour) != composer_bg
                ):
                    issues.append(f"user padding {label} not blank band row")
            if issues:
                bad_users.append((name, issues))
        match = re.fullmatch(r" (a\d+|seed-tail-\d+)", text)
        if match:
            if index == 0 or index + 1 >= len(lines):
                continue
            name = match.group(1)
            assistants.append(name)
            issues = []
            if uniform_row_background(row) is not None:
                issues.append("assistant row has non-default background")
            if text != " " + name or "›" in text:
                issues.append(f"bad assistant inset or marker: {text!r}")
            marker_index = text.index(name[0])
            if row[marker_index][1][0] is None:
                issues.append("assistant text has no foreground style")
            separator = lines[index - 1]
            if not row_blank(separator) or uniform_row_background(separator) is not None:
                issues.append("assistant lacks default blank leading separator")
            following = lines[index + 1]
            if index + 1 == start:
                issues.append("assistant lacks unpainted gap before composer band")
            elif index + 2 == start:
                band_top = lines[index + 2]
                if not row_unpainted_blank(following):
                    issues.append(
                        "assistant gap before composer is not one unpainted blank row")
                elif (
                    len(band_top) != width
                    or uniform_row_background(band_top) != composer_bg
                    or not row_blank(band_top)
                ):
                    issues.append(
                        "assistant gap is not followed by padded composer band")
            elif (
                len(following) != width
                or uniform_row_background(following) != composer_bg
                or not row_blank(following)
            ):
                issues.append("assistant has trailing spacer or non-band next row")
            if issues:
                bad_assistants.append((name, issues))
    problems = []
    if not users:
        problems.append("no fully visible seeded user row")
    if not assistants:
        problems.append("no fully visible seeded assistant row")
    if bad_users:
        problems.append(f"bad user rows={bad_users}")
    if bad_assistants:
        problems.append(f"bad assistant rows={bad_assistants}")
    return users, bad_users, assistants, bad_assistants, problems


def picker_rows_present(plain):
    return (
        theme_picker_header_present(plain)
        or theme_picker_hint_present(plain)
        or theme_picker_query(plain) is not None
        or bool(theme_picker_rows(plain))
    )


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
        # -N preserves trailing default/style-only cells so full-width padded
        # rows and their backgrounds are captured even when they are blank.
        args = ["capture-pane", "-p", "-e", "-N", "-t", target]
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

    The structured composer marks the selected completion with a marker glyph
    (default "▌"), unselected rows with blanks, and shows the suggestion's
    detail after an em dash plus its source in parentheses. The borderless
    default adds one leading padding space, so accept both indented and bare
    marker rows.
    """
    rows = []
    for line in plain.splitlines():
        if " — " not in line:
            continue
        selected = line.startswith(" ▌ ") or line.startswith("▌ ")
        unselected = not selected and line.startswith("   ")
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


def composer_prompt_present(plain):
    pattern = re.escape(CURSOR) + r" ?" + re.escape(PLACEHOLDER)
    return any(
        re.search(pattern, line)
        for line in plain.splitlines())


def composer_slash_present(plain):
    # Borderless composer puts the caret next to the draft; accept the old
    # prompt markers as plain fallback without treating history as a draft.
    for line in plain.splitlines():
        stripped = line.strip()
        if CURSOR in stripped and stripped.replace(CURSOR, "") == "/":
            return True
        if stripped.startswith(("› /", "> /")):
            return True
    return False


def composer_matches_width(styled, width):
    return composer_band_rows(styled, width) is not None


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
            return match.group(1).replace(CURSOR, "").replace(PICKER_CURSOR, "").strip()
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
            lambda plain, styled: composer_prompt_present(plain),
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


VISIBLE_CLEAR_SEQ = b"\x1b[2J"
SCROLLBACK_PURGE_SEQ = b"\x1b[3J"
REPLACEMENT_PURGE_SEQ = b"\x1b[2J\x1b[3J"
SYNC_END_SEQ = b"\x1b[?2026l"
RAW_SETTLE_QUIET_SECONDS = 0.15


def raw_trace_bytes(raw_path):
    try:
        with open(raw_path, "rb") as fh:
            return fh.read()
    except OSError:
        return b""


def wait_raw_trace_quiet(raw_path, timeout,
                         quiet=RAW_SETTLE_QUIET_SECONDS):
    deadline = time.monotonic() + timeout
    last = None
    last_change = time.monotonic()
    while True:
        raw = raw_trace_bytes(raw_path)
        now = time.monotonic()
        if last is None or raw != last:
            last = raw
            last_change = now
        elif now - last_change >= quiet:
            return raw
        if now >= deadline:
            return raw
        time.sleep(0.01)


def wait_raw_replacement_settled(raw_path, start_offset, timeout,
                                 quiet=RAW_SETTLE_QUIET_SECONDS):
    deadline = time.monotonic() + timeout
    last_len = None
    last_change = time.monotonic()
    while True:
        raw = raw_trace_bytes(raw_path)
        segment = raw[start_offset:]
        purge_at = segment.find(SCROLLBACK_PURGE_SEQ)
        matched = (
            purge_at >= 0
            and SYNC_END_SEQ in segment[
                purge_at + len(SCROLLBACK_PURGE_SEQ):])
        now = time.monotonic()
        if last_len is None or len(raw) != last_len:
            last_len = len(raw)
            last_change = now
        if matched and now - last_change >= quiet:
            return raw
        if now >= deadline:
            return raw
        time.sleep(0.01)


def clear_trace_counts(segment):
    visible = len(re.findall(re.escape(VISIBLE_CLEAR_SEQ), segment))
    scrollback = len(re.findall(re.escape(SCROLLBACK_PURGE_SEQ), segment))
    replacement = len(re.findall(re.escape(REPLACEMENT_PURGE_SEQ), segment))
    return {
        "visible_clears": visible,
        "scrollback_purges": scrollback,
        "replacement_purges": replacement,
    }


def run_short_history_probe(tmux, runtime_root, binary, init_path,
                            artifact_dir, stages, width, height, timeout,
                            assertion, require):
    """Prove a short transcript is not bottom-pinned and grows/shrinks its
    composer band after exactly one unpainted gap row below the final reply,
    leaving unused rows below the footer rather than as extra gaps above the
    composer."""
    root = os.path.join(runtime_root, "short-history")
    store = os.path.join(root, "store")
    work = os.path.join(root, "work")
    home = os.path.join(root, "home")
    entries = 2
    rp.seed_store(store, work, entries)
    child_args = ["--session", "s1", "--store", store, "--dir", work,
                  "--init", init_path, "--home", home]
    tail = f"seed-tail-{entries}"
    result = {"entries": entries}
    tmux.start_session("short", width, height, work)
    try:
        tmux.respawn("short", work, binary, child_args)
        styled, plain = wait_stable(
            tmux, "short",
            lambda plain, styled: (
                composer_matches_width(styled, width)
                and CURSOR in plain and tail in plain),
            "short history idle", timeout)
        save_frame(artifact_dir, "short-idle", styled, stages)
        baseline = normalize(styled)
        base_band = composer_band_rows(styled, width)
        require("short history renders padded borderless composer",
                base_band is not None,
                f"band={live_frame_plain(styled)}")
        require("short history composer follows final reply after one unpainted gap",
                band_follows_marker(styled, tail),
                f"tail={tail} band={live_frame_plain(styled)}")
        plain_lines = strip_ansi(styled).split("\n")
        visible_indices = [
            index for index, line in enumerate(plain_lines) if line.strip()
        ]
        footer_index = visible_indices[-1] if visible_indices else -1
        trailing_blank = [
            line for line in plain_lines[footer_index + 1:] if not line.strip()
        ]
        result["footer_row_1based"] = footer_index + 1
        result["unused_rows_below_footer"] = len(trailing_blank)
        require("short history leaves unused rows below footer",
                footer_index < height - 1 and bool(trailing_blank),
                f"footer row {footer_index + 1} of {height}; "
                f"lines={plain_lines}")
        _, bad_users, _, bad_assistants, problems = (
            transcript_layout_checks(styled, width))
        require("short history uses padded user bands and inset assistant prose",
                not problems,
                f"bad users={bad_users} bad assistants={bad_assistants} "
                f"problems={problems}")

        # A completion menu adds band rows, then Escape keeps slash while
        # clearing with Ctrl-C must restore the exact short live frame.
        tmux.send_literal("short", "/")
        menu_styled, menu_plain = wait_stable(
            tmux, "short",
            lambda plain, styled: (
                composer_slash_present(plain) and menu_looks_open(plain)
                and composer_matches_width(styled, width)),
            "short history menu open", timeout)
        save_frame(artifact_dir, "short-menu", menu_styled, stages)
        require("short history menu opens inside padded composer band",
                composer_band_rows(menu_styled, width) is not None
                and menu_looks_open(menu_plain),
                f"plain={menu_plain}")
        require("open menu keeps one unpainted gap before composer band",
                band_follows_marker(menu_styled, tail),
                f"band={live_frame_plain(menu_styled)}")
        tmux.send_key("short", "Escape")
        escaped_styled, escaped_plain = wait_stable(
            tmux, "short",
            lambda plain, styled: (
                composer_slash_present(plain)
                and not menu_looks_open(plain)
                and composer_matches_width(styled, width)),
            "short history menu dismissal", timeout)
        require("menu dismissal keeps one unpainted gap before composer band",
                band_follows_marker(escaped_styled, tail),
                f"band={live_frame_plain(escaped_styled)}")
        tmux.send_key("short", "C-c")
        cleared_styled, cleared_plain = wait_stable(
            tmux, "short",
            lambda plain, styled: (
                not composer_slash_present(plain)
                and composer_matches_width(styled, width)),
            "short history slash clear", timeout)
        save_frame(artifact_dir, "short-menu-clear", cleared_styled, stages)
        require("menu close and draft clear restore short live frame",
                normalize(cleared_styled) == baseline
                and band_follows_marker(cleared_styled, tail),
                f"baseline={live_frame_plain(styled)} "
                f"cleared={live_frame_plain(cleared_styled)}")

        # Wrapping a long draft adds a padded band row; Ctrl-C shrinks it
        # back with no latent extra gap and no footer misplacement.
        long_draft = "x" * (width + 8)
        tmux.send_literal("short", long_draft)
        wrapped_styled, wrapped_plain = wait_stable(
            tmux, "short",
            lambda plain, styled: (
                "x" * 20 in plain
                and composer_matches_width(styled, width)
                and len(composer_band_rows(styled, width) or ())
                > len(base_band)),
            "short history wrapped draft", timeout)
        save_frame(artifact_dir, "short-wrapped", wrapped_styled, stages)
        require("wrapped draft expands composer band after one unpainted gap",
                band_follows_marker(wrapped_styled, tail),
                f"band={live_frame_plain(wrapped_styled)}")
        tmux.send_key("short", "C-c")
        restored_styled, restored_plain = wait_stable(
            tmux, "short",
            lambda plain, styled: (
                "x" * 20 not in plain
                and composer_matches_width(styled, width)),
            "short history draft shrink", timeout)
        save_frame(artifact_dir, "short-draft-shrink", restored_styled, stages)
        require("draft shrink restores short live frame with one unpainted gap",
                normalize(restored_styled) == baseline
                and band_follows_marker(restored_styled, tail),
                f"baseline={live_frame_plain(styled)} "
                f"restored={live_frame_plain(restored_styled)}")
        assertion("short history layout probe completed",
                  True, f"{result}")
        return result
    finally:
        try:
            tmux.run("kill-session", "-t", "short")
        except Exception:
            pass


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

    raw_clear_segments = []

    def check_clear_trace(stage, raw_bytes, start, end, expect_single):
        counts = clear_trace_counts(raw_bytes[start:end])
        entry = {
            "stage": stage,
            "start": start,
            "end": end,
            "bytes": end - start,
            **counts,
        }
        raw_clear_segments.append(entry)
        if expect_single:
            ok = (counts["visible_clears"] == 1
                  and counts["scrollback_purges"] == 1
                  and counts["replacement_purges"] == 1)
            prefix = "single replacement purge after settled"
        else:
            ok = (counts["visible_clears"] == 0
                  and counts["scrollback_purges"] == 0
                  and counts["replacement_purges"] == 0)
            prefix = "no replacement purge during"
        assertion(
            f"{prefix} {stage}", ok,
            f"bytes={start}..{end} "
            f"visible_clears={counts['visible_clears']} "
            f"scrollback_purges={counts['scrollback_purges']} "
            f"replacement_purges={counts['replacement_purges']}")

    try:
        binary = report["binary"]["realpath"]
        init_dir = os.path.join(runtime_root, "plugins")
        init_path = rp.write_plugin(init_dir, "empty.lua", "return {}\n")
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

        # A truly empty transcript must start the composer band at the top
        # of the live frame with no leading unpainted gap row.
        empty_root = os.path.join(runtime_root, "empty")
        empty_store = os.path.join(empty_root, "store")
        empty_work = os.path.join(empty_root, "work")
        rp.seed_store(empty_store, empty_work, 0)
        empty_args = ["--session", "s1", "--store", empty_store,
                      "--dir", empty_work, "--init", init_path, "--home",
                      os.path.join(empty_root, "home")]
        tmux.start_session("empty", args.cols, args.rows, empty_work)
        tmux.respawn("empty", empty_work, binary, empty_args)
        try:
            empty_styled, _ = wait_stable(
                tmux, "empty",
                lambda plain, styled: (
                    CURSOR in plain and PLACEHOLDER in plain
                    and composer_matches_width(styled, args.cols)),
                "empty startup composer", args.timeout)
            save_frame(artifact_dir, "empty-startup", empty_styled, stages)
            _, empty_band_start, _, _ = live_band_bounds(empty_styled)
            report["empty_startup"] = {
                "composer_band_start_row": empty_band_start,
            }
            assertion(
                "empty transcript has no unpainted gap before composer band",
                empty_band_start == 0,
                f"composer band start row={empty_band_start}; "
                f"frame={live_frame_plain(empty_styled)}")
        except ProbeFailure as err:
            assertion("empty startup composer is visible", False, str(err))
        finally:
            try:
                tmux.run("kill-session", "-t", "empty")
            except Exception:
                pass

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
                composer_matches_width(styled, args.cols)
                and CURSOR in plain and seed_tail in plain),
            "idle marker and seeded history", args.timeout)
        save_frame(artifact_dir, "idle", styled, stages)
        assertion("idle reached with seeded history",
                  CURSOR in plain and seed_tail in plain,
                  f"marker and {seed_tail} visible")
        if os.path.isfile(raw_path):
            with open(raw_path, "rb") as fh:
                idle_raw = fh.read()
            idle_banners = rp.ff.routine_banner_lines(rp.ff.stripped(idle_raw))
            report.setdefault("raw_output", {})["idle_routine_banners"] = idle_banners
            assertion("no routine provider/session startup banners in raw stream",
                      not idle_banners,
                      f"bytes={len(idle_raw)} banners={idle_banners}")
        else:
            assertion("raw stream captured for startup banner check",
                      False, "pipe-pane output file missing")
        idle_band = composer_band_rows(styled, args.cols)
        require("structured composer shows full-width padded borderless band",
                idle_band is not None,
                f"band width {args.cols}, bg cells and caret visible")
        band_text = "".join(row_text(row) for row in idle_band)
        require("borderless composer has no rule or › prompt marker",
                "─" not in band_text and "›" not in band_text,
                f"band={tuple(row_text(row).rstrip() for row in idle_band)}")
        require("empty composer has top/content/bottom band rows",
                empty_composer_band(styled, args.cols) is not None,
                f"band={live_frame_plain(styled)}")
        assertion("empty composer draws inset caret and distinct placeholder styles",
                  empty_composer_style_check(styled, args.cols),
                  f"band={live_frame_plain(styled)} sgr={sgr_count(styled)}")
        users, bad_users, assistants, bad_assistants, problems = (
            transcript_layout_checks(styled, args.cols))
        assertion("seeded user messages use full-width padded bands and inset text",
                  bool(users) and not bad_users,
                  f"users={users} bad={bad_users}")
        assertion("assistant replies use one-space inset and default blank separator",
                  bool(assistants) and not bad_assistants,
                  f"assistants={assistants} bad={bad_assistants}")
        assertion("composer band follows transcript after exactly one unpainted gap",
                  band_follows_marker(styled, seed_tail)
                  and not (problems and any("no fully visible" in p for p in problems)),
                  f"marker={seed_tail} band={live_frame_plain(styled)}")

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
        assertion("composer band keeps exactly one unpainted gap after menu dismissal",
                  band_follows_marker(styled, seed_tail),
                  f"tail={seed_tail} band={live_frame_plain(styled)}")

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
        raw_resize_start = len(wait_raw_trace_quiet(raw_path, args.timeout))

        narrow_ready = lambda plain, styled: (
            tmux.pane_size("main")
            == (args.narrow_cols, args.narrow_rows)
            and composer_matches_width(styled, args.narrow_cols)
            and visible_draft(plain, DRAFT))
        tmux.run("resize-window", "-t", "main", "-x", str(args.narrow_cols),
                 "-y", str(args.narrow_rows), check=True)
        styled, plain = wait_stable(
            tmux, "main", narrow_ready,
            "narrow resize with draft", args.timeout)
        narrow_raw = wait_raw_replacement_settled(
            raw_path, raw_resize_start, args.timeout)
        styled, plain = wait_stable(
            tmux, "main", narrow_ready,
            "narrow resize after replacement replay", args.timeout)
        save_frame(artifact_dir, "resize-narrow", styled, stages)
        assertion("draft survives narrow resize", visible_draft(plain, DRAFT),
                  f"{args.narrow_cols}x{args.narrow_rows}")
        check_clear_trace("narrow resize", narrow_raw, raw_resize_start,
                          len(narrow_raw), True)
        raw_resize_start = len(narrow_raw)

        wide_ready = lambda plain, styled: (
            tmux.pane_size("main") == (args.wide_cols, args.wide_rows)
            and composer_matches_width(styled, args.wide_cols)
            and visible_draft(plain, DRAFT))
        tmux.run("resize-window", "-t", "main", "-x", str(args.wide_cols),
                 "-y", str(args.wide_rows), check=True)
        styled, plain = wait_stable(
            tmux, "main", wide_ready,
            "wide resize with draft", args.timeout)
        wide_raw = wait_raw_replacement_settled(
            raw_path, raw_resize_start, args.timeout)
        styled, plain = wait_stable(
            tmux, "main", wide_ready,
            "wide resize after replacement replay", args.timeout)
        save_frame(artifact_dir, "resize-wide", styled, stages)
        assertion("draft survives wide resize", visible_draft(plain, DRAFT),
                  f"{args.wide_cols}x{args.wide_rows}")
        check_clear_trace("wide resize", wide_raw, raw_resize_start,
                          len(wide_raw), True)
        raw_resize_start = len(wide_raw)

        # Restore ordinary dimensions before theme/quit checks.
        ordinary_ready = lambda plain, styled: (
            tmux.pane_size("main") == (args.cols, args.rows)
            and composer_matches_width(styled, args.cols)
            and visible_draft(plain, DRAFT))
        tmux.run("resize-window", "-t", "main", "-x", str(args.cols),
                 "-y", str(args.rows), check=True)
        styled, plain = wait_stable(
            tmux, "main", ordinary_ready,
            "ordinary resize with draft", args.timeout)
        ordinary_raw = wait_raw_replacement_settled(
            raw_path, raw_resize_start, args.timeout)
        styled, plain = wait_stable(
            tmux, "main", ordinary_ready,
            "ordinary resize after replacement replay", args.timeout)
        save_frame(artifact_dir, "resize-ordinary", styled, stages)
        assertion("draft survives ordinary resize", visible_draft(plain, DRAFT),
                  f"{args.cols}x{args.rows}")
        check_clear_trace("ordinary resize", ordinary_raw, raw_resize_start,
                          len(ordinary_raw), True)
        raw_resize_start = len(ordinary_raw)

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
            raw_theme_start = len(wait_raw_trace_quiet(
                raw_path, args.timeout))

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
            raw_preview_start = len(wait_raw_trace_quiet(
                raw_path, args.timeout))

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

            # Escape cancels preview. A taller picker may have pushed
            # committed history into native scrollback, so only the
            # bottom-docked styled LIVE rows must match the baseline.
            tmux.send_key("main", "Escape")
            cancel_styled, cancel_plain = wait_stable(
                tmux, "main",
                lambda plain, styled: not picker_rows_present(plain),
                "theme cancel returns to live frame", args.timeout)
            save_frame(artifact_dir, "theme-cancel", cancel_styled, stages)
            before_live = live_frame_rows(before_styled)
            cancel_live = live_frame_rows(cancel_styled)
            assertion("theme cancel restores identical styled LIVE rows",
                      bool(before_live) and cancel_live == before_live,
                      f"baseline={live_frame_plain(before_styled)} "
                      f"cancel={live_frame_plain(cancel_styled)}")
            assertion("theme cancel keeps exactly one unpainted gap before composer band",
                      band_follows_marker(cancel_styled, seed_tail),
                      f"tail={seed_tail} band={live_frame_plain(cancel_styled)}")
            cancel_history_plain = strip_ansi(
                tmux.capture_styled("main", scrollback=True))
            assertion("theme cancel leaks no picker rows",
                      not picker_rows_present(cancel_plain)
                      and not picker_rows_present(cancel_history_plain),
                      f"live={live_frame_plain(cancel_styled)}")
            cancel_raw = wait_raw_trace_quiet(raw_path, args.timeout)
            cancel_end = len(cancel_raw)
            check_clear_trace("theme open/preview/cancel", cancel_raw,
                              raw_theme_start, cancel_end, False)
            check_clear_trace("theme preview/cancel", cancel_raw,
                              raw_preview_start, cancel_end, False)
            raw_filtered_start = cancel_end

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
            filtered_cancel, filtered_cancel_plain = wait_stable(
                tmux, "main",
                lambda plain, styled: not picker_rows_present(plain),
                "filtered theme cancel returns to live frame", args.timeout)
            save_frame(artifact_dir, "theme-filtered-cancel",
                       filtered_cancel, stages)
            filtered_live = live_frame_rows(filtered_cancel)
            assertion("filtered theme cancel restores identical styled LIVE rows",
                      bool(before_live) and filtered_live == before_live,
                      f"baseline={live_frame_plain(before_styled)} "
                      f"cancel={live_frame_plain(filtered_cancel)}")
            filtered_cancel_history_plain = strip_ansi(
                tmux.capture_styled("main", scrollback=True))
            assertion("filtered theme cancel leaks no picker rows",
                      not picker_rows_present(filtered_cancel_plain)
                      and not picker_rows_present(filtered_cancel_history_plain),
                      f"live={live_frame_plain(filtered_cancel)}")
            filtered_raw = wait_raw_trace_quiet(raw_path, args.timeout)
            check_clear_trace("filtered theme preview/cancel", filtered_raw,
                              raw_filtered_start, len(filtered_raw), False)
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
        marker_counts = {}
        marker_positions = []
        for marker in dict.fromkeys(seed_markers + [tail_marker]):
            matches = list(re.finditer(
                rf"(?<![A-Za-z0-9_-]){re.escape(marker)}(?![A-Za-z0-9_-])",
                scrollback_plain))
            marker_counts[marker] = len(matches)
            marker_positions.extend((match.start(), marker) for match in matches)
        observed_markers = [marker for _, marker in sorted(marker_positions)]
        expected_markers = seed_markers
        assertion("scrollback preserves seeded history in order without duplication or loss",
                  marker_counts[tail_marker] == 1
                  and all(marker_counts[m] == 1 for m in seed_markers)
                  and observed_markers == expected_markers,
                  f"{tail_marker} count={marker_counts[tail_marker]}; "
                  f"marker counts={marker_counts}; "
                  f"observed order={observed_markers}; "
                  f"expected order={expected_markers}")

        # Close pipe and wait for flushed raw bytes with terminal restoration.
        tmux.close_pipe("main")
        raw, restored = wait_raw_restore(raw_path, 3.0)
        raw_output = report.setdefault("raw_output", {})
        total_clear_counts = clear_trace_counts(raw)
        raw_output.update({
            "file": "raw-output.bin",
            "bytes": len(raw),
            "terminal_restore": restored,
            "clear_segments": raw_clear_segments,
            "total_clear_counts": total_clear_counts,
        })
        assertion("raw output captured", len(raw) > 0,
                  f"{len(raw)} bytes in raw-output.bin")
        expected_resizes = sum(
            1 for segment in raw_clear_segments
            if segment["stage"].endswith(" resize"))
        assertion(
            "no unaccounted replacement purges outside settled resizes",
            total_clear_counts["scrollback_purges"] == expected_resizes
            and total_clear_counts["replacement_purges"] == expected_resizes,
            f"settled_resizes={expected_resizes} "
            f"scrollback_purges={total_clear_counts['scrollback_purges']} "
            f"replacement_purges={total_clear_counts['replacement_purges']}")
        last_purge_at = raw.rfind(SCROLLBACK_PURGE_SEQ)
        if last_purge_at >= 0:
            raw_tail_text = rp.ff.stripped(
                raw[last_purge_at + len(SCROLLBACK_PURGE_SEQ):])
            raw_tail_counts = {}
            raw_tail_positions = []
            for marker in dict.fromkeys(seed_markers + [tail_marker]):
                matches = list(re.finditer(
                    rf"(?<![A-Za-z0-9_-]){re.escape(marker)}"
                    rf"(?![A-Za-z0-9_-])", raw_tail_text))
                raw_tail_counts[marker] = len(matches)
                raw_tail_positions.extend(
                    (match.start(), marker) for match in matches)
            raw_tail_order = [
                marker for _, marker in sorted(raw_tail_positions)]
            raw_output["final_scrollback_anchor"] = {
                "last_replacement_purge_byte": last_purge_at,
                "raw_tail_marker_counts": raw_tail_counts,
                "raw_tail_order": raw_tail_order,
                "scrollback_order": observed_markers,
            }
            assertion(
                "final scrollback is anchored after the last replacement replay",
                all(raw_tail_counts[m] == 1 for m in seed_markers)
                and raw_tail_order == expected_markers
                and observed_markers == raw_tail_order,
                f"last_replacement_purge_byte={last_purge_at} "
                f"raw_tail_order={raw_tail_order} "
                f"scrollback_order={observed_markers}")
        else:
            raw_output["final_scrollback_anchor"] = {
                "last_replacement_purge_byte": None,
            }
            assertion(
                "final scrollback is anchored after the last replacement replay",
                False, "no scrollback purge found in raw trace")
        raw_banners = rp.ff.routine_banner_lines(rp.ff.stripped(raw))
        scroll_banners = rp.ff.routine_banner_lines(scrollback_plain)
        report["raw_output"]["routine_banners"] = raw_banners
        report["raw_output"]["scrollback_routine_banners"] = scroll_banners
        assertion("no routine provider/session startup banners",
                  not raw_banners and not scroll_banners,
                  f"raw={raw_banners} scrollback={scroll_banners}")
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

        report["short_history"] = run_short_history_probe(
            tmux, runtime_root, binary, init_path, artifact_dir, stages,
            args.cols, args.rows, args.timeout, assertion, require)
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
            "before Escape restores the styled LIVE rows; adjust that key or "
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
