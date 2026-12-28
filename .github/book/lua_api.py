"""The pages of the Lua API reference, from types/mote.lua.

Nothing is interpreted: a function shows its comment, then its annotations and
signature as they are written. A page holds one table of `mote`, and one more
holds the types.
"""

import re

FUNCTION = re.compile(r"function (mote[\w.]*)(\(.*\)) end")
METHOD = re.compile(r"function (\w+):(\w+)(\(.*\)) end")
TYPE = re.compile(r"---@(?:class|alias) +([\w.]+)")


def blocks(source):
    """Each comment block of `source` with the line of code below it, if any."""
    comment = []
    for line in source.split("\n"):
        if line.startswith("--"):
            comment.append(line)
            continue
        if comment or line:
            yield comment, line
        comment = []
    if comment:
        yield comment, ""


def entry(heading, comment, code=""):
    prose, notes = [], []
    for line in comment:
        if line.startswith(("---@", "---|")):
            notes.append(line)
        elif not line.startswith("-- ----"):
            prose.append(re.sub(r"^---? ?", "", line))
    shown = notes + ([code] if code else [])
    fence = ["```lua", *shown, "```"] if shown else []
    return "\n".join([f"## `{heading}`", "", *prose, "", *fence, ""])


def types(comment):
    """The classes and aliases a block declares, each with the lines before it."""
    found, pending = [], []
    for line in comment:
        match = TYPE.match(line)
        if match:
            found.append((match[1], [*pending, line]))
            pending = []
        elif found and line.startswith(("---@", "---|")):
            found[-1][1].append(line)
        else:
            pending.append(line)
    return found


def pages(source):
    """(title, page name, text, depth) of each page of the reference."""
    tables, declared, functions = {}, [], 0
    for comment, code in blocks(source):
        if match := FUNCTION.fullmatch(code):
            table, _, _ = match[1].rpartition(".")
            signature = f"function {match[1]}{match[2]}"
            tables.setdefault(table or "mote", []).append(entry(match[1], comment, signature))
            functions += 1
        elif match := METHOD.fullmatch(code):
            signature = f"function {match[1]}:{match[2]}{match[3]}"
            declared.append(entry(f"{match[1]}:{match[2]}", comment, signature))
            functions += 1
        else:
            declared.extend(entry(name, lines) for name, lines in types(comment))
    written = len(re.findall(r"^function ", source, re.M))
    if functions != written:
        raise SystemExit(f"types/mote.lua has {written} functions, the reference {functions}")

    names = sorted(tables)
    index = ["# Lua API", "", "What `mote` offers an extension. [Write an extension](writing-extensions.md) teaches it.", ""]
    index += [f"- [`{name}`](lua-api-{name.replace('.', '-')}.md)" for name in names]
    index += ["- [Types](lua-api-types.md)", ""]
    found = [("Lua API", "lua-api.md", "\n".join(index), 0)]
    for name in names:
        text = "\n".join([f"# `{name}`", "", *tables[name]])
        found.append((name, f"lua-api-{name.replace('.', '-')}.md", text, 1))
    found.append(("Types", "lua-api-types.md", "\n".join(["# Types", "", *declared]), 1))
    return found
