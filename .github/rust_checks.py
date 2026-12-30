"""Select Rust jobs. Only known non-code inputs can skip the full checks."""

import os
import subprocess
from fnmatch import fnmatchcase


EXAMPLES = ("README.md", "bundled/README.md", "plugins/README.md", "plugins/*/README.md", "docs/book/*.md")
PROSE = (
    "AGENTS.md", "*/AGENTS.md", "CHANGELOG.md", "docs/*.md", "experiments/*.md",
    "docs/book/book.css", "docs/book/book.toml", ".agents/skills/*.md",
    ".github/ISSUE_TEMPLATE/*", ".github/book/*", ".github/actions/book/*",
    ".github/check_docs.py", ".github/test_check_docs.py", ".github/workflows/docs.yml",
    ".github/workflows/site.yml", ".github/workflows/pr-title.yml",
)


def select(paths):
    # fnmatch treats slashes like any other character. A manual chapter also
    # matches docs/*.md, so look for executable examples first.
    checks = "none"
    for path in paths:
        if any(fnmatchcase(path, pattern) for pattern in EXAMPLES):
            checks = "examples"
        elif not any(fnmatchcase(path, pattern) for pattern in PROSE):
            return "full"
    return checks


def plan(event, before):
    if event == "pull_request":
        # Checkout is the test merge. Its first parent is the exact base tested.
        before = "HEAD^1"
    elif event != "push" or not before or not before.strip("0"):
        return "full"
    # Include both sides of renames, even for large changes and unusual names.
    names = subprocess.check_output(["git", "diff", "--name-only", "--no-renames", "-z", before, "HEAD"])
    return select(os.fsdecode(path) for path in names.split(b"\0") if path)


if __name__ == "__main__":
    print("checks=" + plan(os.environ["GITHUB_EVENT_NAME"], os.environ.get("BEFORE")))
