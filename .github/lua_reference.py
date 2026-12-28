#!/usr/bin/env python3
"""Generate the Lua API reference from types/mote.lua.

    lua_reference.py OUTPUT_DIR [SOURCE]

Reads the LuaLS annotations in SOURCE (default types/mote.lua) and writes a
browsable Markdown tree into OUTPUT_DIR: README.md indexes every exported
function and data type, with one page per module, returned object, class or
alias, and signatures, parameters, returns, fields and overloads. Needs only the Python 3 standard library.

To include the pages in an mdBook, run the generator into a directory inside
the book source and list it in SUMMARY.md, for example:

    python3 .github/lua_reference.py docs/book/reference

and add `- [Lua API reference](docs/book/reference/README.md)` to the summary.
When building elsewhere, generate into the source tree first and run
`mdbook build`; generated pages are plain Markdown and link only to other
generated pages, so the directory can also be opened straight from disk on
GitHub or any Markdown viewer.
"""
import dataclasses
import pathlib
import re
import sys

META = re.compile(r"^---\s*(.*)$")
FUNCTION = re.compile(r"^function\s+([\w.:]+)\s*\((.*?)\)(?:\s+end)?\s*$")
TABLE = re.compile(r"^([\w.]+)\s*=\s*\{")
SECTION = re.compile(r"^--\s*(.+?)\s*$")
RULE = re.compile(r"^--\s*-{8,}\s*$")
OPEN = "([{<"
CLOSE = ")]}>"


@dataclasses.dataclass
class Doc:
    line: int
    text: list
    params: list = dataclasses.field(default_factory=list)
    returns: list = dataclasses.field(default_factory=list)
    overloads: list = dataclasses.field(default_factory=list)
    annotations: list = dataclasses.field(default_factory=list)

    def prose(self):
        return "\n".join(self.text).strip()


@dataclasses.dataclass
class Function:
    name: str
    signature: str
    line: int
    doc: Doc
    section: str
    owner: str | None = None
    module: str | None = None


@dataclasses.dataclass
class Class:
    name: str
    parent: str | None
    line: int
    doc: Doc
    section: str
    fields: list = dataclasses.field(default_factory=list)
    operators: list = dataclasses.field(default_factory=list)


@dataclasses.dataclass
class Alias:
    name: str
    type: str
    line: int
    doc: Doc
    section: str
    values: list = dataclasses.field(default_factory=list)


@dataclasses.dataclass
class TableDecl:
    name: str
    line: int
    section: str


@dataclasses.dataclass
class Reference:
    sections: list
    functions: list
    classes: list
    aliases: list
    tables: list


def strip_comment(text):
    """Remove a LuaLS doc comment marker, keeping indentation after it."""
    if text.startswith("---@"):
        return text[4:].strip()
    if text.startswith("---"):
        rest = text[3:]
        if rest.startswith("    ") or rest.startswith("\t"):
            return rest
        return rest.strip()
    if text.startswith("--"):
        rest = text[2:]
        return rest[1:] if rest.startswith(" ") else rest
    return text.strip()


def split_type(rest):
    """Split `NAME TYPE description` keeping types such as `string|nil` or
    `{...}` together, and accepting a `#` marker before the description."""
    rest = rest.strip()
    index, depth, quote = 0, 0, None
    while index < len(rest):
        char = rest[index]
        if quote:
            if char == quote and (index == 0 or rest[index - 1] != "\\"):
                quote = None
        elif char in "\"'":
            quote = char
        elif char in OPEN:
            depth += 1
        elif char in CLOSE:
            depth = max(0, depth - 1)
        elif char.isspace() and depth == 0:
            break
        index += 1
    name, tail = rest[:index], rest[index:].strip()
    if tail.startswith("#"):
        tail = tail[1:].strip()
    return name, tail


def parse_annotation(body, doc):
    """Turn the text after `---@` into a dictionary entry in `doc`."""
    body = body.lstrip("@").strip()
    if body.startswith("field"):
        name, tail = split_type(body[len("field"):])
        type_, description = split_type(tail) if tail else ("", "")
        optional = name.endswith("?")
        name = name.rstrip("?")
        if name.startswith("[") and name.endswith("]"):
            name = name[1:-1]
        return {"kind": "field", "name": name, "optional": optional, "type": type_, "description": description}
    if body.startswith("param"):
        name, tail = split_type(body[len("param"):])
        type_, description = split_type(tail) if tail else ("", "")
        optional = name.endswith("?")
        return {"kind": "param", "name": name.rstrip("?"), "optional": optional, "type": type_, "description": description}
    if body.startswith("return"):
        type_, description = split_type(body[len("return"):])
        return {"kind": "return", "type": type_, "description": description}
    if body.startswith("overload"):
        return {"kind": "overload", "type": body[len("overload"):].strip()}
    if body.startswith("class"):
        head = body[len("class"):].strip()
        name, _, parent = head.partition(":")
        return {"kind": "class", "name": name.strip(), "parent": parent.strip() or None}
    if body.startswith("alias"):
        head = body[len("alias"):].strip()
        name, _, type_ = head.partition(" ")
        return {"kind": "alias", "name": name.strip(), "type": type_.strip()}
    if body.startswith("operator"):
        return {"kind": "operator", "type": body[len("operator"):].strip()}
    if body.startswith("type"):
        return {"kind": "type", "type": body[len("type"):].strip()}
    if body.startswith("cast"):
        return {"kind": "cast", "type": body[len("cast"):].strip()}
    return None


def parse(source):
    lines = source.splitlines()
    ref = Reference([], [], [], [], [])
    section = "Overview"
    doc = Doc(0, [], annotations=[])
    index = 0
    in_block = False

    def reset():
        nonlocal doc
        doc = Doc(0, [], annotations=[])

    def end_block():
        nonlocal doc
        if any(a["kind"] == "class" for a in doc.annotations):
            item = next(a for a in doc.annotations if a["kind"] == "class")
            ref.classes.append(Class(item["name"], item["parent"], doc.line, doc, section,
                                     [a for a in doc.annotations if a["kind"] in ("field", "operator")]))
        elif any(a["kind"] == "alias" for a in doc.annotations):
            for item in [a for a in doc.annotations if a["kind"] == "alias"]:
                values = item.get("values", [])
                text = "|".join([item["type"]] + values) if values else item["type"]
                ref.aliases.append(Alias(item["name"], text, doc.line, doc, section, values))
        reset()

    while index < len(lines):
        raw = lines[index]
        line = raw.rstrip()
        number = index + 1
        if not line.strip():
            if in_block:
                end_block()
                in_block = False
            index += 1
            continue
        if line.startswith("--") and not line.startswith("---") and not RULE.match(line):
            title = SECTION.match(line)
            if (title and index > 0 and RULE.match(lines[index - 1].rstrip())
                    and index + 1 < len(lines) and RULE.match(lines[index + 1].rstrip())):
                if in_block:
                    end_block()
                    in_block = False
                reset()
                section = title.group(1)
                if section not in ref.sections:
                    ref.sections.append(section)
                index += 2
                continue
        if RULE.match(line):
            index += 1
            continue
        if line.startswith("--") and not line.startswith("---"):
            doc.text.append(strip_comment(line))
            doc.line = doc.line or number
            index += 1
            continue
        if line.startswith("---|"):
            value = line.split("|", 1)[1].strip()
            aliases = [a for a in doc.annotations if a["kind"] == "alias"]
            if aliases:
                aliases[-1].setdefault("values", []).append(value)
            in_block = True
            index += 1
            continue
        if line.startswith("---"):
            meta = META.match(line).group(1)
            item = parse_annotation(meta, doc)
            if item is None:
                stripped = strip_comment(line)
                if stripped:
                    doc.text.append(stripped)
                    doc.line = doc.line or number
            else:
                # @type and @cast annotate local variables, not API blocks.
                if item["kind"] in ("type", "cast"):
                    index += 1
                    continue
                if in_block and item["kind"] in ("class", "alias"):
                    end_block()
                    in_block = False
                if item["kind"] in ("class", "alias", "field", "operator"):
                    in_block = True
                doc.annotations.append(item)
            index += 1
            continue
        stripped = line.strip()
        if stripped.startswith("--@"):
            index += 1
            continue
        if stripped.startswith("function "):
            if in_block:
                end_block()
                in_block = False
            match = FUNCTION.match(stripped)
            if match:
                ref.functions.append(Function(match.group(1), stripped, number, doc, section))
            reset()
            index += 1
            continue
        table = TABLE.match(stripped)
        if table:
            ref.tables.append(TableDecl(table.group(1), number, section))
            if in_block:
                end_block()
                in_block = False
            index += 1
            continue
        if in_block:
            end_block()
            in_block = False
        index += 1
    if in_block:
        end_block()
    return ref

def anchor(text):
    """A stable GitHub/Markdown heading slug."""
    text = re.sub(r"[`*`_]", "", text).lower().strip()
    text = re.sub(r"[^\w\- ]", "", text, flags=re.UNICODE)
    text = re.sub(r"\s+", "-", text)
    return text or "section"


def page_slug_names(functions):
    """Group functions by module (mote.table) or returned object (Class:method)."""
    modules = {}
    owners = {}
    for function in functions:
        if function.owner:
            owners.setdefault(function.owner, []).append(function)
        elif ":" in function.name:
            owner, _, method = function.name.partition(":")
            function.owner = owner
            owners.setdefault(owner, []).append(function)
        else:
            module, _, _ = function.name.rpartition(".")
            function.module = module
            modules.setdefault(module, []).append(function)
    return modules, owners


def method_name(function):
    return function.name.partition(":")[2] if ":" in function.name else function.name


def page_for_module(module):
    return f"module-{module.replace('.', '-')}.md"


def page_for_type(name):
    return f"type-{name.replace('.', '-')}.md"


def markdown(text):
    """Make prose safe in a Markdown table and readable as the source wrote it."""
    return text.replace("|", "\\|").replace("\n", "<br>")


def code(text):
    return f"`{str(text).replace('|', '\\|')}`"


def type_cell(text, ref):
    """A LuaLS type for a table cell, linking known API types to their pages."""
    names = {c.name for c in ref.classes} | {a.name for a in ref.aliases}
    parts = re.split(r"([|<>?\[\]{},(): ])", text)
    linked = []
    for token in parts:
        if token in names:
            linked.append(f"[{code(token)}]({page_for_type(token)})")
        else:
            linked.append(token.replace("|", "\\|"))
    return "".join(linked)


def md_prose(text, indent="", ref=None):
    """Render prose preserving paragraphs and indented Lua examples."""
    if not text:
        return []
    out = []
    paragraph = []
    code = []

    def flush_paragraph():
        if paragraph:
            out.extend([indent + " ".join(" ".join(paragraph).split()), ""])
            paragraph.clear()

    def flush_code():
        if code:
            out.extend([indent + "```lua"] + [indent + line for line in code] + [indent + "```", ""])
            code.clear()

    for line in text.splitlines():
        if line.startswith("    ") or line.startswith("\t"):
            flush_paragraph()
            code.append(line[4:] if line.startswith("    ") else line[1:])
        elif not line.strip():
            flush_paragraph()
            flush_code()
        else:
            flush_code()
            paragraph.append(line)
    flush_paragraph()
    flush_code()
    return out


def field_table(fields, ref):
    lines = ["| Field | Type | Description |", "| --- | --- | --- |"]
    for field in fields:
        if field["kind"] != "field":
            continue
        name = f"{field['name']}{'?' if field['optional'] else ''}"
        lines.append(
            f"| {code(name)} | {type_cell(field['type'], ref)} | {markdown(field['description'])} |"
        )
    return lines


def all_fields(cls, classes, seen=None):
    """Fields of a class, including inherited classes, most derived first."""
    seen = seen or set()
    if cls.name in seen:
        return []
    seen.add(cls.name)
    fields = [f for f in cls.fields if f["kind"] == "field"]
    if cls.parent and cls.parent in classes:
        fields += all_fields(classes[cls.parent], classes, seen)
    return fields


def render_function(function, ref, heading="###", include_member=True):
    """One function's signature, prose, parameters, returns and overloads."""
    lines = [f"{heading} {code(function.signature)}", ""]
    if include_member:
        if function.owner:
            lines += [f"Member of [{function.owner}]({page_for_type(function.owner)}) · {function.section}", ""]
        elif function.module and function.module.startswith("mote"):
            lines += [f"Module [{function.module}]({page_for_module(function.module)}) · {function.section}", ""]
        else:
            lines += [f"Section {function.section}", ""]
    lines += md_prose(function.doc.prose(), ref=ref)
    params = [a for a in function.doc.annotations if a["kind"] == "param"]
    returns = [a for a in function.doc.annotations if a["kind"] == "return"]
    overloads = [a for a in function.doc.annotations if a["kind"] == "overload"]
    if params:
        lines += ["**Parameters**", "", "| Name | Type | Description |", "| --- | --- | --- |"]
        for param in params:
            name = f"{param['name']}{'?' if param['optional'] else ''}"
            lines.append(f"| {code(name)} | {type_cell(param['type'], ref)} | {markdown(param['description'])} |")
        lines.append("")
    if returns:
        lines += ["**Returns**", ""]
        if len(returns) == 1 and not returns[0]["description"]:
            lines += [type_cell(returns[0]["type"], ref), ""]
        else:
            lines += ["| Type | Description |", "| --- | --- |"]
            for value in returns:
                lines.append(f"| {type_cell(value['type'], ref)} | {markdown(value['description'])} |")
            lines.append("")
    if overloads:
        lines += ["**Overloads**", ""]
        for value in overloads:
            lines += [f"- {code(value['type'])}"]
        lines.append("")
    return lines


def build_pages(ref):
    modules, owners = page_slug_names(ref.functions)
    classes = {item.name: item for item in ref.classes}
    aliases = {item.name: item for item in ref.aliases}
    # Function entries indexed for the hand-written section overview.
    root = ["# Lua API reference", "",
            "Generated from `types/mote.lua` by `.github/lua_reference.py`. "
            "Edit the annotations in `types/mote.lua`; do not edit these pages.", "",
            "Mote runs Lua 5.4 and has no sandbox: an extension can do whatever you can. The global `mote` is the API; "
            "`mote.null` and `lua.null` are the sentinel for JSON null.", "",
            "## Modules", "", "| Module | Functions |", "| --- | ---: |"]
    for module, functions in sorted(modules.items()):
        root.append(f"| [{module}]({page_for_module(module)}) | {len(functions)} |")
    root += ["", "## Data types", "", "| Type | Kind | Fields |", "| --- | --- | ---: |"]
    for name in sorted(set(classes) | set(aliases)):
        if name in classes:
            cls = classes[name]
            inheritance = f", extends [{cls.parent}]({page_for_type(cls.parent)})" if cls.parent else ""
            kind = "class" + inheritance
            fields = len(all_fields(cls, classes))
        else:
            kind = "alias"
            fields = 0
        root.append(f"| [{name}]({page_for_type(name)}) | {kind} | {fields} |")
    root += ["", "## Object methods", "", "Methods on objects returned by the API (signatures use `:`).", ""]
    for owner, methods in sorted(owners.items()):
        root.append(f"- [{owner}]({page_for_type(owner)}): " + ", ".join(code(method_name(m)) for m in methods))
    root += ["", "## Functions by section", ""]
    for section in ref.sections:
        entries = [f for f in ref.functions if f.section == section]
        if not entries:
            continue
        root += [f"### {section}", "", "| Function | Summary |", "| --- | --- |"]
        for function in entries:
            summary = function.doc.prose().splitlines()[0] if function.doc.prose() else ""
            base = function.name.split(":", 1)[0] if ":" in function.name else function.name.rsplit(".", 1)[0]
            target = page_for_type(base) if ":" in function.name else page_for_module(base)
            root.append(f"| [{code(function.signature)}]({target}) | {markdown(summary)} |")
        root.append("")
    pages = {"README.md": "\n".join(root).rstrip() + "\n"}

    for module, functions in sorted(modules.items()):
        title = module if module.startswith("mote") else "Top-level functions"
        lines = [f"# {title}", "", "[Lua API reference](README.md)", ""]
        # Table of functions in this module.
        lines += ["| Function |", "| --- |"]
        for function in sorted(functions, key=lambda f: f.name):
            lines.append(f"| [{code(function.signature)}](#{function_anchor(function)}) |")
        lines.append("")
        current = None
        for function in sorted(functions, key=lambda f: f.name):
            if function.section != current:
                current = function.section
                lines += [f"## {current}", ""]
            anchor_id = function_anchor(function)
            lines += [f'<a id="{anchor_id}"></a>', ""]
            lines += render_function(function, ref, "###", include_member=False)
        pages[page_for_module(module)] = "\n".join(lines).rstrip() + "\n"

    for name in sorted(set(classes) | set(aliases)):
        if name in classes:
            cls = classes[name]
            lines = [f"# {name}", "", "[Lua API reference](README.md)", "",
                     f"**Class** · {cls.section}" + (f" · extends [{cls.parent}]({page_for_type(cls.parent)})" if cls.parent else ""), ""]
            lines += md_prose(cls.doc.prose(), ref=ref)
            fields = all_fields(cls, classes)
            if fields:
                lines += ["## Fields", ""] + field_table(fields, ref) + [""]
            else:
                lines += ["This class has no fields of its own; see its methods and any parent class.", ""]
            operators = [f for f in cls.fields if f["kind"] == "operator"]
            if operators:
                lines += ["## Operators", ""]
                for op in operators:
                    lines.append(f"- {code(op['type'])}")
                lines.append("")
            methods = owners.get(name, [])
            if methods:
                lines += ["## Methods", ""]
                for method in sorted(methods, key=lambda f: method_name(f)):
                    lines.append(f'<a id="{method_anchor(method)}"></a>')
                    lines.append("")
                    lines += render_function(method, ref, "###", include_member=False)
        else:
            alias = aliases[name]
            lines = [f"# {name}", "", "[Lua API reference](README.md)", "", f"**Alias** · {alias.section}", ""]
            lines += md_prose(alias.doc.prose(), ref=ref)
            if alias.values:
                lines += ["One of:", ""] + [f"- {code(v)}" for v in alias.values] + [""]
            else:
                lines += [type_cell(alias.type, ref), ""]
            methods = owners.get(name, [])
            if methods:
                lines += ["## Methods", ""]
                for method in sorted(methods, key=lambda f: method_name(f)):
                    lines.append(f'<a id="{method_anchor(method)}"></a>')
                    lines.append("")
                    lines += render_function(method, ref, "###", include_member=False)
        pages[page_for_type(name)] = "\n".join(lines).rstrip() + "\n"

    # An owner returned by an API function that has no annotation still gets
    # a page for its methods, so the index has no broken links.
    for owner, methods in sorted(owners.items()):
        if owner not in classes and owner not in aliases:
            lines = [f"# {owner}", "", "[Lua API reference](README.md)", "",
                     "Methods of an object returned by the API.", "", "## Methods", ""]
            for method in sorted(methods, key=lambda f: method_name(f)):
                lines.append(f'<a id="{method_anchor(method)}"></a>')
                lines.append("")
                lines += render_function(method, ref, "###", include_member=False)
            pages[page_for_type(owner)] = "\n".join(lines).rstrip() + "\n"
    return pages


def function_anchor(function):
    return anchor(function.name.replace(":", "-").replace(".", "-"))


def method_anchor(function):
    return anchor(method_name(function).replace(":", "-").replace(".", "-"))

def link_check(pages):
    """Every relative link in a generated page names a generated page or a
    repository file the page may point at (with `#` anchors allowed)."""
    problems = []
    pattern = re.compile(r"\]\(([^)]+)\)")
    for name, text in pages.items():
        for match in pattern.finditer(text):
            target = match.group(1).split("#", 1)[0]
            if not target or target.startswith(("http:", "https:")):
                continue
            if target not in pages:
                problems.append(f"{name}: link to missing page {target}")
    return problems


def generate(source, out_dir):
    ref = parse(source)
    pages = build_pages(ref)
    out_dir.mkdir(parents=True, exist_ok=True)
    for existing in out_dir.glob("*.md"):
        existing.unlink()
    for name, text in sorted(pages.items()):
        (out_dir / name).write_text(text, encoding="utf-8")
    return ref, pages


def main(argv):
    if len(argv) in (2, 3) and argv[1] in ("-h", "--help"):
        print("usage: lua_reference.py OUTPUT_DIR [SOURCE]")
        return 0
    if len(argv) not in (2, 3):
        print("usage: lua_reference.py OUTPUT_DIR [SOURCE]", file=sys.stderr)
        return 2
    out_dir = pathlib.Path(argv[1])
    source_path = pathlib.Path(argv[2]) if len(argv) == 3 else pathlib.Path(__file__).resolve().parent.parent / "types" / "mote.lua"
    if not source_path.exists():
        print(f"lua_reference.py: no source at {source_path}", file=sys.stderr)
        return 1
    source = source_path.read_text(encoding="utf-8")
    ref, pages = generate(source, out_dir)
    problems = link_check(pages)
    print(
        f"{len(pages)} pages: {len(ref.functions)} functions, {len(ref.classes)} classes, "
        f"{len(ref.aliases)} aliases, {len(ref.sections)} sections"
    )
    for problem in problems:
        print(problem, file=sys.stderr)
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
