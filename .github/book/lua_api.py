"""The pages of the Lua API reference, from types/mote.lua.

A page holds one table of `mote`: what its class says about it, its functions,
and the types that only they use, each under the function that takes or returns
it. Types that several pages use are on the page "Types". Every name of a type
is a link to it, wherever it stands.

What the pages say is written in the comments of types/mote.lua:

- The comment of a table's class is the start of its page. Its first sentence
  is also what lists say about it.
- A comment that stands alone and starts with `---# mote.ui: editor` starts a
  page of its own for the functions of that table below it.
- A field whose description is "Same as `other`." is listed under the table of
  fields and not in it.
- An alias without a comment is only a short way to write something. The pages
  show what it stands for in its place.

The build fails on what would otherwise go missing without a word: a tag it
does not know, a comment that belongs to nothing, and the name of a type or a
function that does not exist.
"""

import collections
import html
import re

FUNCTION = re.compile(r"function (mote[\w.]*)\((.*)\) end")
METHOD = re.compile(r"function (\w+):(\w+)\((.*)\) end")
TABLE = re.compile(r"(mote(?:\.[a-z]+)*) = \{\}")
SAME = re.compile(r"Same as `(\w+)`\.?")
SETUP = "Only during setup; raises later."
IGNORED = ("meta", "operator", "type")

TYPES_PAGE = "lua-api-types.md"


def fail(message):
    raise SystemExit(f"types/mote.lua: {message}")


# Reading --------------------------------------------------------------------


class Type:
    """A class or an alias."""

    def __init__(self, name, prose):
        self.name, self.prose = name, prose
        self.parents, self.fields, self.methods = [], [], []
        # Of an alias: what it stands for, or its choices with a word on each.
        self.stands_for, self.choices = "", []

    def mentions(self):
        """The texts in which it names types."""
        texts = [*self.parents, self.stands_for, *(kind for _, kind, _, _ in self.fields)]
        return texts + [text for method in self.methods for text in method.mentions()]

    def rewrite(self, change):
        self.stands_for = change(self.stands_for)
        self.fields = [(name, change(kind), *rest) for name, kind, *rest in self.fields]
        for method in self.methods:
            method.rewrite(change)


class Function:
    def __init__(self, name, arguments, prose):
        self.name, self.arguments, self.prose = name, arguments, prose
        self.params, self.returns, self.overloads = [], [], []

    def mentions(self):
        """The texts in which it names types."""
        found = [kind for _, kind, _, _ in self.params] + [kind for kind, _ in self.returns]
        return found + [kind for forms in self.overloads for _, kind, _ in forms]

    def rewrite(self, change):
        self.params = [(name, change(kind), *rest) for name, kind, *rest in self.params]
        self.returns = [(change(kind), about) for kind, about in self.returns]
        self.overloads = [[(name, change(kind), optional) for name, kind, optional in form] for form in self.overloads]


class Page:
    def __init__(self, title, prose):
        self.title, self.prose, self.functions = title, prose, []
        slug = re.sub(r"\W+", "-", title)
        self.address = f"lua-api-{slug}.md"


def take_type(text):
    """The type that `text` starts with, and what comes after it."""
    depth, at = 0, 0
    while at < len(text):
        char = text[at]
        if char in "\"'`":
            at = text.index(char, at + 1)
        elif char in "([{<":
            depth += 1
        elif char in ")]}>":
            depth -= 1
        elif char == " " and depth == 0:
            # `a | b` and `fun(): c` go on after a space.
            rest = text[at:].lstrip()
            if not (rest.startswith("|") or text[at - 1] in "|:,"):
                break
        at += 1
    return text[:at], text[at:].strip()


def split(text, mark):
    """`text` cut at each `mark` that is in no brackets and no quotes."""
    parts, depth, quoted, start = [], 0, False, 0
    for at, char in enumerate(text):
        if char == '"':
            quoted = not quoted
        elif quoted:
            continue
        elif char in "([{<":
            depth += 1
        elif char in ")]}>":
            depth -= 1
        elif char == mark and depth == 0:
            parts.append(text[start:at].strip())
            start = at + 1
    return [*parts, text[start:].strip()]


def union(kind):
    """The parts of `a|b`. What a function returns belongs to the function."""
    if kind.startswith("fun("):
        return [kind]
    parts = split(kind, "|")
    if len(parts) > 1:
        return [inner for part in parts for inner in union(part)]
    if kind.startswith("(") and kind.endswith(")"):
        return union(kind[1:-1])
    return parts


def named(text):
    """`name? type description` as (name, type, optional, description)."""
    name, _, rest = text.strip().partition(" ")
    kind, about = take_type(rest.strip())
    optional = name.endswith("?") or kind.endswith("?")
    return name.rstrip("?"), kind.rstrip("?"), optional, about.lstrip("# ")


def closing(text, start):
    """Where the bracket that opens at `start` closes."""
    depth = 0
    for at in range(start, len(text)):
        depth += (text[at] == "(") - (text[at] == ")")
        if depth == 0:
            return at
    fail(f"a bracket stays open in {text}")


def overload(text):
    """The parameters of `fun(a: X, b?: Y): Z` as (name, type, optional)."""
    inside = text[len("fun(") : closing(text, len("fun"))]
    found = []
    for part in split(inside, ",") if inside else []:
        name, _, kind = part.partition(":")
        found.append((name.strip().rstrip("?"), kind.strip(), name.strip().endswith("?")))
    return found


def blocks(source):
    """Each comment of `source` with the line of code below it, if any."""
    comment = []
    for line in source.split("\n"):
        if line.startswith("---") and not line.startswith("----"):
            comment.append(line[3:])
        elif line.startswith("--"):
            continue
        else:
            if comment or line:
                yield comment, line
            comment = []
    if comment:
        yield comment, ""


def text_of(lines):
    """The comment `lines` without the space that all may start with."""
    spaced = all(line.startswith(" ") for line in lines if line)
    return [line[1:] for line in lines] if spaced else lines


class Reader:
    """Everything types/mote.lua declares."""

    def __init__(self, source):
        self.types, self.functions, self.tables, self.sections = {}, {}, {}, []
        classes = {}
        section = None
        for comment, code in blocks(source):
            if comment and comment[0].startswith("# "):
                section = Page(comment[0][2:], text_of(comment[1:]))
                self.sections.append(section)
                continue
            if code == "" and comment and not any("@" in line[:1] for line in comment):
                fail(f"a comment belongs to nothing: {comment[0].strip()}")
            last, function = self.read(comment, code)
            if match := TABLE.fullmatch(code):
                self.tables[match[1]] = Page(match[1], last.prose if last else text_of(comment))
                classes[match[1]] = last
            elif function and "." in function.name:
                table = function.name.rpartition(".")[0]
                owner = section if section and section.title.startswith(f"{table}: ") else None
                (owner or self.tables[table]).functions.append(function)
        # What describes a table is the start of its page, and no type.
        for found in classes.values():
            if found:
                del self.types[found.name]
        self.write_out_aliases()
        written = len(re.findall(r"^function ", source, re.M))
        read = len(self.functions) + sum(len(kind.methods) for kind in self.types.values())
        if read != written:
            fail(f"{written} functions are written, {read} were read")

    def write_out_aliases(self):
        """Put what an alias without a comment stands for in its place."""
        short = {
            name: kind.stands_for
            for name, kind in self.types.items()
            if kind.stands_for and not kind.prose and not kind.choices
        }
        # The first function or type that uses each, which its name leads to.
        self.short_for = {}

        def change_for(user, inside=()):
            def put(match):
                name = match[0]
                if name not in short:
                    return name
                if name in inside:
                    fail(f"{name} stands for itself. Give it a comment")
                self.short_for.setdefault(name, user)
                return f"({change_for(user, (*inside, name))(short[name])})"

            return lambda text: re.sub(r"\bMote\w+", put, text)

        for user in [*self.functions.values(), *(kind for name, kind in self.types.items() if name not in short)]:
            user.rewrite(change_for(user.name))
        for name in short:
            if name not in self.short_for:
                fail(f"nothing uses {name}")
            del self.types[name]

    def read(self, comment, code):
        """Keep what one comment declares. Returns its last type and its function."""
        prose, last, function, fenced = [], None, None, False
        if match := FUNCTION.fullmatch(code):
            function = Function(match[1], match[2], prose)
            self.functions[match[1]] = function
        elif match := METHOD.fullmatch(code):
            function = Function(f"{match[1]}:{match[2]}", match[3], prose)
            self.types[match[1]].methods.append(function)
        for line in comment:
            if line.strip().startswith("```"):
                fenced = not fenced
            if line.startswith("|") and last and not fenced:
                last.choices.append(take_type(line[1:].strip()))
                continue
            if not line.startswith("@") or fenced:
                prose.append(line)
                continue
            tag, _, rest = line[1:].partition(" ")
            if tag in ("class", "alias"):
                name, _, rest = rest.partition(":" if tag == "class" else " ")
                last = Type(name.strip(), text_of(prose))
                prose, rest = [], rest.strip()
                if tag == "class":
                    last.parents = [rest] if rest else []
                else:
                    last.stands_for, about = take_type(rest)
                    last.prose += [Writer.sentence(about)] if about else []
                self.types[last.name] = last
            elif tag == "field":
                last.fields.append(named(rest))
            elif tag == "param":
                function.params.append(named(rest))
            elif tag == "return":
                kind, about = take_type(rest)
                kind = re.sub(r"\?$", "|nil", kind)
                # A lone word is a name for the value, which says little.
                function.returns.append((kind, about.lstrip("# ") if " " in about else ""))
            elif tag == "overload":
                function.overloads.append(overload(rest))
            elif tag not in IGNORED:
                fail(f"no page shows the tag @{tag}")
        if function:
            function.prose = text_of(prose)
        elif any(line.strip() for line in prose) and last:
            fail(f"a comment stands after the type it is about: {prose[0].strip()}")
        return last, function


# Writing --------------------------------------------------------------------


def anchor(name):
    """The id mdBook gives the heading `name`."""
    return re.sub(r"[^\w\- ]", "", name).lower().replace(" ", "-")


def first_sentence(prose):
    text = " ".join(" ".join(prose).split("```")[0].split())
    return re.split(r"(?<=[.!?])\s(?=[A-Z`])", text)[0]


class Writer:
    def __init__(self, reader, order):
        self.types, self.functions = reader.types, reader.functions
        pages = {page.title: page for page in [*reader.tables.values(), *reader.sections]}
        for title in pages:
            if title not in order:
                fail(f"docs/book/lua-api.md does not mention `{title}`")
        self.pages = [pages[title] for title in order if title in pages]
        self.place_types()
        # Where each name leads: tables, functions, methods and types.
        self.names = {page.title: page.address for page in self.pages}
        for page in self.pages:
            for function in page.functions:
                self.names[function.name] = f"{page.address}#{anchor(function.name)}"
        for name, kind in self.types.items():
            self.names[name] = f"{self.home[name]}#{anchor(name)}"
            for method in kind.methods:
                self.names[method.name] = f"{self.home[name]}#{anchor(method.name)}"
        for name, user in reader.short_for.items():
            self.names[name] = self.names[user]

    def named_in(self, texts):
        """The types that `texts` name, in order, and each once."""
        found = dict.fromkeys(name for text in texts for name in re.findall(r"\bMote\w+", text))
        for name in found:
            if name not in self.types:
                fail(f"{name} is used and not declared")
        return list(found)

    def place_types(self):
        """Put a type under the only function that leads to it, else on the
        only page that does, else on the page of shared types."""
        leads, self.used_by = collections.defaultdict(list), collections.defaultdict(list)
        for name, kind in self.types.items():
            for used in self.named_in(kind.mentions()):
                if used != name:
                    self.used_by[used].append(name)
        for page in self.pages:
            for function in page.functions:
                waiting = self.named_in(function.mentions())
                for name in waiting:
                    self.used_by[name].insert(0, function.name)
                seen = []
                while waiting:
                    name = waiting.pop(0)
                    if name not in seen:
                        seen.append(name)
                        leads[name].append((page, function))
                        waiting += self.named_in(self.types[name].mentions())
        self.home, self.under = {}, collections.defaultdict(list)
        # In the order in which a reader meets them, which `leads` has.
        for name in [*leads, *(name for name in self.types if name not in leads)]:
            pages = {page.address for page, _ in leads[name]}
            self.home[name] = pages.pop() if len(pages) == 1 else TYPES_PAGE
            if len(leads[name]) == 1:
                self.under[leads[name][0][1].name].append(name)
            else:
                self.under[self.home[name]].append(name)

    # Types in text

    def code(self, kind):
        """The type `kind` as code, with a link on each name of a type."""
        # Brackets around the whole of what a function returns say nothing.
        kind = re.sub(r"(\): )\(((?:[^()]|\([^()]*\))*)\)$", r"\1\2", kind)
        # Entities, because plain quotes would become curly ones.
        text = html.escape(kind.replace("fun(", "function("))
        # A bar would end the cell of a table, and brackets could make a link.
        text = text.replace("|", "&#124;<wbr>").replace("[", "&#91;").replace("]", "&#93;")
        link = lambda match: f'<a href="{self.address(match[0])}">{match[0]}</a>'
        return f"<code>{re.sub(r'Mote[A-Z]\w+', link, text)}</code>"

    def address(self, name):
        return self.names[name].replace(".md", ".html")

    def kind(self, kind, optional=False):
        """`kind` in words: `a`, `b` or nothing."""
        parts = list(dict.fromkeys(union(kind)))
        nothing = "nil" in parts
        shown = [self.code(part) for part in parts if part != "nil"]
        if nothing and not optional:
            shown.append("<code>nil</code>")
        return shown[0] if len(shown) == 1 else f"{', '.join(shown[:-1])} or {shown[-1]}"

    # Parts of a page

    def fields(self, rows, heading):
        """A table of parameters or fields."""
        same, shown = collections.defaultdict(list), []
        for name, kind, optional, about in rows:
            if match := SAME.fullmatch(about):
                same[match[1]].append(f"`{name}`")
            else:
                shown.append((name, kind, optional, about))
        if not shown:
            return []
        described = any(about for *_, about in shown)
        lines = [f"| {heading} | Type |{' |' if described else ''}", f"| --- | --- |{' --- |' if described else ''}"]
        for name, kind, optional, about in shown:
            name = name.strip('[]"')
            mark = "?" if optional or "nil" in union(kind) else ""
            row = f"| `{name}{mark}` | {self.kind(kind, optional=True)} |"
            lines.append(row + (f" {self.sentence(about)} |" if described else ""))
        if same:
            also = "; ".join(f"{', '.join(names)} for `{name}`" for name, names in same.items())
            lines += ["", f"Other names that work: {also}."]
        return ['<div class="api-fields">', "", *lines, "", "</div>", ""]

    @staticmethod
    def sentence(about):
        """A description as a sentence, for the cell of a table."""
        if not about:
            return ""
        about = about if re.match(r"\w+_\w+|`", about) else about[0].upper() + about[1:]
        return about.replace("|", "\\|") + ("" if about[-1] in ".:!?" else ".")

    def paragraphs(self, prose):
        return [*"\n".join(prose).strip("\n").split("\n"), ""] if any(prose) else []

    def forms(self, function):
        """The ways to call a function, one a line."""
        found = [", ".join(name + ("?" if self.optional(function, name) else "") for name in split(function.arguments, ",") if name)]
        for form in function.overloads:
            found.append(", ".join(name + ("?" if optional else "") for name, _, optional in form))
        return [f"{function.name}({form})" for form in dict.fromkeys(found)]

    @staticmethod
    def optional(function, name):
        return any(name == known and optional for known, _, optional, _ in function.params)

    def events(self, function):
        """Overloads that differ only in their types, as a table: what the
        others get for each value of the first."""
        names = [name for name, *_ in function.params]
        if not function.overloads or any([name for name, *_ in form] != names for form in function.overloads):
            return []
        lines = ["| " + " | ".join(f"`{name}`" for name in names) + " |", "|" + " --- |" * len(names)]
        for form in function.overloads:
            lines.append("| " + " | ".join(self.kind(kind) for _, kind, _ in form) + " |")
        return ['<div class="api-fields">', "", *lines, "", "</div>", ""]

    def function(self, function, level):
        lines = [f"{'#' * level} `{function.name}`", ""]
        lines += ["```lua", *self.forms(function), "```", ""]
        prose = "\n".join(function.prose)
        limited = SETUP in prose
        lines += self.paragraphs(prose.replace(SETUP, "").rstrip().split("\n"))
        if limited:
            lines += ["Call it only [during `setup`](lua-api.md#when-a-function-can-be-called). It raises an error later.", ""]
        events = self.events(function)
        params = list(function.params)
        if not events:
            known = {name for name, *_ in params}
            for form in function.overloads:
                params += [(name, kind, optional, "") for name, kind, optional in form if name not in known]
                known |= {name for name, *_ in form}
        lines += events + self.fields(params, "Parameter")
        returns = [(kind, about) for kind, about in function.returns if kind != "nil"]
        for index, (kind, about) in enumerate(returns):
            word = "Returns" if index == 0 else "Then"
            about = f": {about}" if about else ""
            lines += [f"**{word}** {self.kind(kind)}{about}", ""]
        for name in self.under[function.name]:
            lines += self.type(name, level + 1)
        return lines

    def type(self, name, level, uses=False):
        kind = self.types[name]
        lines = [f"{'#' * level} `{name}`", ""]
        lines += self.paragraphs(kind.prose)
        for parent in kind.parents:
            lines += [f"Has the fields of {self.code(parent)}" + (", and these:" if kind.fields else "."), ""]
        if kind.stands_for:
            lines += [f"{'One of' if len(union(kind.stands_for)) > 1 else 'This is'} {self.kind(kind.stands_for)}.", ""]
        if kind.choices:
            described = any(about for _, about in kind.choices)
            if described:
                lines += [f"- `{choice}`" + (f": {about}" if about else "") for choice, about in kind.choices]
            else:
                lines.append(", ".join(f"`{choice}`" for choice, _ in kind.choices) + ".")
            lines.append("")
        lines += self.fields(kind.fields, "Field")
        used = [f"`{user}`" for user in self.used_by[name]]
        if uses and used:
            more = f" and {len(used) - 6} more" if len(used) > 6 else ""
            lines += [f'<p class="api-uses">Used by {", ".join(self.linked(use) for use in used[:6])}{more}.</p>', ""]
        for method in kind.methods:
            lines += self.function(method, level + 1)
        return lines

    def linked(self, name):
        name = name.strip("`")
        return f'<a href="{self.address(name)}"><code>{name}</code></a>'

    # Pages

    def page(self, page):
        lines = [f"# `{page.title}`", "", *self.paragraphs(page.prose)]
        if len(page.functions) > 1:
            lines += ["| Function | |", "| --- | --- |"]
            for function in page.functions:
                about = first_sentence(function.prose).replace(SETUP, "").replace("|", "\\|")
                lines.append(f"| `{function.name}` | {about} |")
            lines.append("")
        for function in page.functions:
            lines += self.function(function, 2)
        if self.under[page.address]:
            lines += ["## Types", "", "These belong to more than one function of this page.", ""]
            for name in self.under[page.address]:
                lines += self.type(name, 3, uses=True)
        return lines

    def shared(self):
        lines = ["# Types", "", "The types that several parts of the API use. A type that only one page needs is on that page, and [the list at the end](#every-type) leads to each.", ""]
        for name in sorted(self.under[TYPES_PAGE]):
            lines += self.type(name, 2, uses=True)
        lines += ["## Every type", "", ", ".join(f"`{name}`" for name in sorted(n for n in self.names if n.startswith("Mote") and ":" not in n)), ""]
        return lines

    def link_names(self, text, tables):
        """`text` with a link on each `name` of the API that is in backticks."""
        return link_names(text, self.names, tables, strict=True)


def link_names(text, names, tables, strict=False):
    """`text` with a link on each function and type that stands in backticks,
    and with `tables` also on each table. The name of a table can be that of a
    plugin, so only the reference links those.

    `strict` refuses a name that looks like one of the API and is not."""

    def link(match):
        shown, name = match[1], match[2]
        if name in names and (tables or "." in name[5:] or not name.startswith("mote.")):
            return f"[`{shown}`]({names[name]})"
        table = name.rpartition(".")[0]
        wrong = name.startswith("Mote") or table != "mote" and table in names and name.islower()
        if strict and wrong and not shown.endswith("*"):
            fail(f"`{shown}` does not exist")
        return match[0]

    # Not in a link, which cannot hold another one.
    pattern = re.compile(r"\[[^\]]*\]\([^)]*\)|`((mote[\w.:]*(?: \w+)*|Mote\w+(?::\w+)?)(?:\([^`]*\)|\*)?)`")
    lines, fenced = [], False
    for line in text.split("\n"):
        if line.lstrip().startswith("```"):
            fenced = not fenced
        if fenced or line.startswith("#"):
            lines.append(line)
        else:
            lines.append(pattern.sub(lambda match: link(match) if match[1] else match[0], line))
    return "\n".join(lines)


def pages(source, overview):
    """The pages of the reference as (title, page name, text), in the order in
    which `overview` mentions them, and where each name of the API leads."""
    order = dict.fromkeys(re.findall(r"`(mote(?:\.\w+)*(?:: [\w ]+)?)`", overview))
    writer = Writer(Reader(source), list(order))
    found = [(page.title, page.address, writer.page(page)) for page in writer.pages]
    found.append(("Types", TYPES_PAGE, writer.shared()))
    return [(title, name, writer.link_names("\n".join(lines), tables=True)) for title, name, lines in found], writer.names
