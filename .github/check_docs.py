#!/usr/bin/env python3
"""Check Markdown links, heading anchors and the plugin tables.

    check_docs.py [FILE | DIR...]

With no argument, checks every Markdown file in the repository, outside
`target/` and `third_party/`. Each local link must name a file that exists
and, after `#`, a heading in it, with the anchor GitHub gives the heading.
Text in code blocks, inline code and images is not a link. Remote addresses,
addresses that start at `/`, and files outside the repository are left alone.

It also checks that `mote-plugins.json` and the table in `plugins/README.md`
list the same plugins, each in its own folder, with a description and a
`README.md`.

A FILE is checked by itself; its links may point anywhere in the repository.
A DIR, or no argument, checks the files in it and the plugin tables. Prints
`FILE:LINE: what` and exits 1 when there is a problem. Needs only the Python
standard library.
"""
import collections
import json
import pathlib
import re
import sys
import urllib.parse

ROOT = pathlib.Path(__file__).resolve().parent.parent
# Folders that hold other projects' Markdown or build output.
SKIP = {".git", ".mote", ".worktrees", "node_modules", "target", "third_party"}
FENCE = re.compile(r"^[ \t]*(`{3,}|~{3,})")
HEADING = re.compile(r"^ {0,3}(#{1,6})(?:[ \t]+(.*?))?[ \t]*#*[ \t]*$")
SCHEME = re.compile(r"^[a-zA-Z][a-zA-Z0-9+.-]*:")
REFERENCE = re.compile(r"^ {0,3}\[[^\]]+\]:[ \t]*(<[^>]+>|\S+)")


def slug(text):
    """The anchor GitHub gives a heading: lowercase words, punctuation dropped."""
    text = re.sub(r"(`+)(.+?)\1", lambda match: match.group(2).strip(), text)
    text = re.sub(r"!?\[([^\]]*)\]\([^)]*\)", r"\1", text)
    text = re.sub(r"<[^>]+>", "", text)
    text = re.sub(r"\\([!-/:-@[-`{-~])", r"\1", text)
    text = re.sub(r"[^\w -]", "", text.strip().lower())
    return text.replace(" ", "-")


def outside_code(text):
    """Every (line number, line) not in a code block, fenced or indented.

    An indented code block needs a blank line before it and lasts until the
    first line that starts less than four columns in.
    """
    fence = None
    indented = False
    blank = True
    for number, line in enumerate(text.splitlines(), 1):
        if fence is not None:
            opened = FENCE.match(line)
            if (
                opened
                and opened[1][0] == fence[0]
                and len(opened[1]) >= len(fence)
                and not line.strip().lstrip(fence[0])
            ):
                fence = None
            continue
        if not line.strip():
            blank = True
            continue
        if indented:
            if line.startswith(("    ", "\t")):
                continue
            indented = False
        if blank and line.startswith(("    ", "\t")):
            indented = True
            blank = False
            continue
        blank = False
        opened = FENCE.match(line)
        if opened:
            fence = opened[1]
            continue
        yield number, line


def inline_code(text):
    """`text` with inline code spans replaced by spaces."""
    return re.sub(r"(`+)(.+?)\1", lambda match: " " * len(match.group(0)), text, flags=re.S)


def headings(text):
    """The anchors of every heading in a Markdown file, in order."""
    found = []
    seen = collections.Counter()
    for _, line in outside_code(text):
        match = HEADING.match(line)
        if not match:
            continue
        base = slug(match[2] or "")
        seen[base] += 1
        found.append(base if seen[base] == 1 else f"{base}-{seen[base] - 1}")
    return found


def destination(raw):
    """The address of `[text](raw)`: no title, no surrounding `< >`."""
    raw = raw.strip()
    if raw.startswith("<"):
        return raw[1:].split(">", 1)[0]
    return raw.split()[0] if raw else ""


def scan(text):
    """Every link outside code, as (line number, address)."""
    lines = list(outside_code(text))
    body = inline_code("\n".join(line for _, line in lines))
    starts = [0]
    for _, line in lines[:-1]:
        starts.append(starts[-1] + len(line) + 1)

    def line_at(index):
        for offset, (start, (number, _)) in enumerate(zip(starts, lines)):
            if offset == len(lines) - 1 or starts[offset + 1] > index:
                return number
        return lines[0][0] if lines else 1

    found = []
    for match in re.finditer(r"(!?)\[[^\[\]]*\]\([ \t]*\n?", body):
        if match[1] or (match.start() > 0 and body[match.start() - 1] == "\\"):
            continue
        label = match[0][match[0].index("[") + 1:match[0].rindex("]")]
        if "[" in label or label.endswith("\\"):
            continue
        line = line_at(match.start())
        start = match.end()
        depth, close = 0, None
        for index in range(start, len(body)):
            char = body[index]
            if char == "\n":
                if body[index - 1:index] == "\n":
                    break
                continue
            if char == "\\":
                continue
            if char == "(":
                depth += 1
            elif char == ")":
                if depth == 0:
                    close = index
                    break
                depth -= 1
        if close is None or close == start:
            continue
        address = destination(re.sub(r"\s*\n\s*", "", body[start:close]))
        if address:
            found.append((line, address))
    for number, line in lines:
        match = REFERENCE.match(inline_code(line))
        if match:
            found.append((number, destination(match[1])))
    return found


def shown(path, root):
    """A path as a reader sees it: relative to the repository when inside it."""
    try:
        return path.relative_to(root)
    except ValueError:
        return path


def check_links(root, paths):
    """Problems with the local links and anchors in `paths`."""
    problems = []
    anchors = {}
    for path in paths:
        for number, address in scan(path.read_text()):
            if SCHEME.match(address):
                continue
            name, _, anchor = address.partition("#")
            name = urllib.parse.unquote(name)
            if name.startswith("/"):
                continue
            dest = path if not name else (path.parent / name).resolve()
            label = f"{shown(path, root)}:{number}"
            if not dest.exists():
                problems.append(f"{label}: '{address}' names no file or folder")
                continue
            if not anchor or not dest.is_file() or dest.suffix.lower() != ".md":
                continue
            if dest not in anchors:
                anchors[dest] = set(headings(dest.read_text()))
            if urllib.parse.unquote(anchor).lower() not in anchors[dest]:
                problems.append(f"{label}: '{address}' names no heading in {shown(dest, root)}")
    return problems


def plugin_rows(readme):
    """The plugin table in `plugins/README.md`: name -> (line, folder)."""
    rows = {}
    header = None
    for number, line in enumerate(readme.read_text().splitlines(), 1):
        cells = [cell.strip() for cell in line.strip().strip("|").split("|")] if line.startswith("|") else []
        if not cells:
            header = None
            continue
        if cells[:1] == ["Path"] and len(cells) >= 3:
            header = number
            continue
        if header is None or number == header + 1 or len(cells) < 3:
            continue
        rows[cells[1].strip("`")] = (number, cells[0].strip("`").rstrip("/"))
    return rows


def check_plugins(root):
    """Problems with `mote-plugins.json`, the plugin folders and `plugins/README.md`."""
    problems = []
    manifest = json.loads((root / "mote-plugins.json").read_text())
    listed = manifest.get("plugins", {})
    folders = sorted(path.parent.name for path in (root / "plugins").glob("*/init.lua"))
    readme = root / "plugins" / "README.md"
    rows = plugin_rows(readme)
    readme_path = shown(readme, root)
    for folder in folders:
        folder_path = root / "plugins" / folder
        if not (folder_path / "README.md").is_file():
            problems.append(f"plugins/{folder}: no README.md")
        if f"plugins/{folder}" not in {entry.get("path") for entry in listed.values()}:
            problems.append(f"mote-plugins.json: plugins/{folder} is not listed")
        if folder not in {row[1] for row in rows.values()}:
            problems.append(f"plugins/{folder}: no row in {readme_path}")
    for name, entry in sorted(listed.items()):
        where = entry.get("path")
        parts = where.split("/") if isinstance(where, str) else []
        if len(parts) != 2 or parts[0] != "plugins" or parts[1] not in folders:
            problems.append(f"mote-plugins.json: {name} names {where!r}, which is not a plugin folder")
        if not entry.get("description"):
            problems.append(f"mote-plugins.json: {name} has no description")
        if name not in rows:
            problems.append(f"{readme_path}: {name} has no row")
        elif entry.get("path") != f"plugins/{rows[name][1]}":
            number, folder = rows[name]
            problems.append(
                f"{readme_path}:{number}: {name} is in plugins/{folder}, but mote-plugins.json says {where!r}"
            )
    for name in sorted(set(rows) - set(listed)):
        number, folder = rows[name]
        problems.append(f"{readme_path}:{number}: {name} is not in mote-plugins.json")
    return problems


def markdown(root, folder):
    """Every Markdown file in `folder`, without the skipped folders."""
    found = []
    for path in sorted(folder.rglob("*.md")):
        try:
            relative = path.relative_to(root)
        except ValueError:
            relative = path
        if not any(part in SKIP for part in relative.parts):
            found.append(path)
    return found


def check(root, paths):
    """Every problem with `paths` and the plugin tables."""
    return check_plugins(root) + check_links(root, paths)


def main(argv, root=ROOT):
    named = [pathlib.Path(arg) for arg in argv[1:]]
    paths = []
    for path in named:
        path = (path if path.is_absolute() else pathlib.Path.cwd() / path).resolve()
        paths.extend(markdown(root, path) if path.is_dir() else [path])
    if not named:
        paths = markdown(root, root)
    paths = list(dict.fromkeys(paths))
    try:
        problems = check(root, paths)
    except (OSError, ValueError) as error:
        print(error)
        return 2
    for problem in problems:
        print(problem)
    if problems:
        print(f"{len(problems)} problem(s) in {len(paths)} Markdown file(s)")
        return 1
    print(f"Checked {len(paths)} Markdown file(s) and the plugin tables")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
