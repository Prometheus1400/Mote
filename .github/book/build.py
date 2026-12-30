#!/usr/bin/env python3
"""Build the manual: build.py [--root DIR] [--title T] [--ref REF] [--url PATH] OUT

The pages are the files GitHub already shows: docs/book/*.md, the plugin
guide, the README of each plugin in mote-plugins.json, the guide to writing
extensions and the changelog, and the Lua API reference, which lua_api.py makes
from types/mote.lua. Only those are written to the folder mdBook reads, each
under the name its page gets, so the address of a page does not change when
another page is added.

A link from a page to another page stays a link between pages. A link to any
other file of the repository goes to that file on GitHub, at REF. After the
build, every link between pages must name a page and a heading that exist. A
function or type of the API that stands in backticks becomes a link to its
place in the reference.

Needs mdBook 0.5, or the path of one in MDBOOK.
"""

import argparse
import json
import os
import pathlib
import posixpath
import re
import shutil
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True
import lua_api  # noqa: E402

GITHUB = "https://github.com/Prometheus1400/Mote"

OVERVIEW = "docs/book/lua-api.md"

LINK = re.compile(r"\]\(([^)\s]+)\)")


def pages(root):
    """(title, source, page, depth) of each page, in the order of the sidebar."""
    manifest = json.loads((root / "mote-plugins.json").read_text())
    plugins = [
        (name, f"{plugin['path']}/README.md", f"plugin-{posixpath.basename(plugin['path'])}.md", 1)
        for name, plugin in sorted(manifest["plugins"].items())
    ]
    return [
        # The first page is also the one at the address of the site.
        ("Why Mote exists", "docs/book/why.md", "why.md", 0),
        ("Install and connect", "docs/book/start.md", "start.md", 0),
        ("Using Mote", "docs/book/usage.md", "usage.md", 0),
        ("Recipes", "docs/book/recipes.md", "recipes.md", 0),
        ("Providers and models", "docs/book/providers.md", "providers.md", 0),
        ("Configuration", "docs/book/configuration.md", "configuration.md", 0),
        ("Automation", "docs/book/automation.md", "automation.md", 0),
        ("Plugins", "plugins/README.md", "plugins.md", 0),
        *plugins,
        ("Write an extension", "docs/book/writing-extensions.md", "writing-extensions.md", 0),
        # The pages of the reference follow this one.
        ("Lua API", OVERVIEW, "lua-api.md", 0),
        ("Release notes", "CHANGELOG.md", "changelog.md", 0),
    ]


def rewrite(text, source, names, ref):
    """`text` of the file `source`, with its links as the book needs them."""

    def link(match):
        target = match[1]
        if re.match(r"[a-z][a-z0-9+.-]*:|#", target):
            return match[0]
        path, mark, fragment = target.partition("#")
        path = posixpath.normpath(posixpath.join(posixpath.dirname(source), path))
        page = names.get(path)
        # The overview of the API means the file, and not itself.
        if not page or path != source and page == names[source]:
            page = f"{GITHUB}/blob/{ref}/{path}"
        return f"]({page}{mark}{fragment})"

    lines, fenced = [], False
    for line in text.split("\n"):
        if line.lstrip().startswith("```"):
            fenced = not fenced
        lines.append(line if fenced else LINK.sub(link, line))
    return "\n".join(lines)


def broken_links(site):
    """Links between the built pages that lead nowhere."""
    ids = {}

    def ids_of(page):
        if page not in ids:
            ids[page] = set(re.findall(r'\bid="([^"]*)"', page.read_text()))
        return ids[page]

    found = []
    for page in sorted(site.glob("*.html")):
        # One page of every chapter, and one served from any address.
        if page.name in ("print.html", "404.html", "toc.html"):
            continue
        for address in re.findall(r'<a [^>]*href="([^"]*)"', page.read_text()):
            if re.match(r"[a-z][a-z0-9+.-]*:", address):
                continue
            name, _, fragment = address.partition("#")
            target = site / name if name else page
            if not target.is_file():
                found.append(f"{page.name}: {address} names no page")
            elif fragment and fragment not in ids_of(target):
                found.append(f"{page.name}: {address} names no heading")
    return found


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("out", type=pathlib.Path, help="a folder that does not exist yet")
    parser.add_argument("--root", type=pathlib.Path, default=pathlib.Path(__file__).parents[2])
    parser.add_argument("--title", default="Mote", help="shown above every page")
    parser.add_argument("--ref", default="main", help="where links to GitHub lead")
    parser.add_argument("--url", default="/Mote/", help="the path the site is served at")
    options = parser.parse_args()
    root, out = options.root.resolve(), options.out.resolve()
    if out.exists():
        sys.exit(f"{out} exists already")

    book = pages(root)
    names = {source: page for _, source, page, _ in book}
    names["types/mote.lua"] = names[OVERVIEW]
    overview = (root / OVERVIEW).read_text()
    reference, api = lua_api.pages((root / "types/mote.lua").read_text(), overview)
    with tempfile.TemporaryDirectory() as work:
        source_dir = pathlib.Path(work) / "src"
        source_dir.mkdir()
        summary = ["# Summary", ""]
        for title, source, page, depth in book:
            text = rewrite((root / source).read_text(), source, names, options.ref)
            if source == "docs/book/start.md" and re.fullmatch(r"v[0-9]+\.[0-9]+\.[0-9]+", options.ref):
                text = text.replace(
                    "/Mote/main/install.sh | sh",
                    f"/Mote/{options.ref}/install.sh | MOTE_VERSION={options.ref[1:]} sh",
                ).replace(
                    "This puts the newest [release](https://github.com/Prometheus1400/Mote/releases)",
                    f"This puts [Mote {options.ref[1:]}]({GITHUB}/releases/tag/{options.ref})",
                )
            # Elsewhere, `mote.tools` can be the plugin of that name.
            text = lua_api.link_names(text, api, tables=source == OVERVIEW)
            (source_dir / page).write_text(text)
            summary.append(f"{'  ' * depth}- [{title}]({page})")
            if source == OVERVIEW:
                for title, page, text in reference:
                    (source_dir / page).write_text(text)
                    summary.append(f"  - [{title}]({page})")
        (source_dir / "SUMMARY.md").write_text("\n".join(summary) + "\n")
        for name in ("book.toml", "book.css"):
            (pathlib.Path(work) / name).write_bytes((root / "docs/book" / name).read_bytes())
        # The favicons. mdBook takes what is in `theme/` over its own.
        shutil.copytree(root / "docs/book/theme", pathlib.Path(work) / "theme")

        environment = dict(
            os.environ,
            MDBOOK_BOOK__TITLE=options.title,
            MDBOOK_OUTPUT__HTML__SITE_URL=options.url,
        )
        command = [os.environ.get("MDBOOK", "mdbook"), "build", work, "--dest-dir", str(out)]
        subprocess.run(command, check=True, env=environment)

    broken = broken_links(out)
    if broken:
        sys.exit("\n".join(broken))
    print(f"Built {len(book) + len(reference)} pages in {out}")


if __name__ == "__main__":
    main()
