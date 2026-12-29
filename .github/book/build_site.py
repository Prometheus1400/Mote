#!/usr/bin/env python3
"""Build the whole site: build_site.py [--root DIR] OUT

    OUT/            the newest release
    OUT/v0.2.0/     each release that has a manual, by its tag
    OUT/dev/        the working tree, which on the site is `main`

The newest release is there twice, so that an address without a version always
leads to it, and one with a version always says the same. Until a release has a
manual, the root is the working tree.

Each release is built by its own build.py, which knows the pages it has. What
all versions share is added here afterwards, so that an old release also gets
it: versions.js, with a list to switch versions and a note on every page that
is not of the newest release.

Needs git with the tags, and what build.py needs.
"""

import argparse
import json
import pathlib
import re
import subprocess
import sys
import tarfile
import tempfile

BUILD = ".github/book/build.py"
SCRIPT = pathlib.Path(__file__).with_name("versions.js")
URL = "/Mote/"
RELEASE = re.compile(r"v(\d+)\.(\d+)\.(\d+)")


def newest_first(tags):
    """Those of `tags` that are a release. A pre-release such as v1.0.0-rc1 is none."""
    found = [(match, tag) for tag in tags if (match := RELEASE.fullmatch(tag))]
    return [tag for match, tag in sorted(found, key=lambda item: [int(part) for part in item[0].groups()], reverse=True)]


def git(root, *arguments):
    return subprocess.run(["git", "-C", root, *arguments], check=True, stdout=subprocess.PIPE).stdout


def releases(root):
    """The tags of the releases with a manual, the newest first."""
    tags = newest_first(git(root, "tag", "--list", "v*").decode().split())
    return [tag for tag in tags if git(root, "ls-tree", "--name-only", tag, "docs/book/book.toml")]


def build(root, out, url, *options):
    subprocess.run([sys.executable, "-B", root / BUILD, "--url", url, *options, out], check=True)


def pages(folder):
    return sorted(page.name for page in folder.glob("*.html") if page.name not in ("404.html", "toc.html"))


def add_versions(out, versions):
    """Give every page of `out` the script. `versions` has (folder, name) of
    each version, in the order of the list. The first is the newest release."""
    listed = [{"path": folder, "name": name, "pages": pages(out / folder)} for folder, name in versions]
    data = json.dumps({"root": URL, "versions": listed}, separators=(",", ":"))
    (out / "versions.js").write_text(f"const MOTE_DOCS = {data};\n{SCRIPT.read_text()}")
    tag = f'<script defer src="{URL}versions.js"></script>'
    for page in out.rglob("*.html"):
        text = page.read_text()
        head, end, rest = text.partition("</head>")
        # toc.html is only a part of a page.
        if end and page.name != "toc.html":
            page.write_text(f"{head}{tag}\n    {end}{rest}")


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("out", type=pathlib.Path, help="a folder that does not exist yet")
    parser.add_argument("--root", type=pathlib.Path, default=pathlib.Path(__file__).parents[2])
    options = parser.parse_args()
    root, out = options.root.resolve(), options.out.resolve()

    unreleased = "Mote, unreleased"
    versions = []
    tags = releases(root)
    if not tags:
        build(root, out, URL, "--title", unreleased)
    with tempfile.TemporaryDirectory() as work:
        for tag in tags:
            source = pathlib.Path(work) / tag
            source.mkdir()
            archive = source.with_suffix(".tar")
            git(root, "archive", "--output", archive, tag)
            with tarfile.open(archive) as files:
                files.extractall(source, filter="data")
            title = ["--title", f"Mote {tag[1:]}", "--ref", tag]
            if tag == tags[0]:
                build(source, out, URL, *title)
            build(source, out / tag, f"{URL}{tag}/", *title)
            versions.append((tag, tag[1:]))
    build(root, out / "dev", f"{URL}dev/", "--title", unreleased)
    versions.append(("dev", "unreleased"))
    add_versions(out, versions)
    print(f"Built {', '.join(name for _, name in versions)} in {out}")


if __name__ == "__main__":
    main()
