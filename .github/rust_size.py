"""Report Rust files and functions that grow past the audit's size limits.

Advisory only: the report goes to the job summary and never fails a build.
Usage: python3 -B .github/rust_size.py BASE [HEAD]
"""

import re
import subprocess
import sys
from dataclasses import dataclass

IMPLEMENTATION_WARNING = 1000
LONG_FILE = 1500
SPLIT_FILE = 2500
LONG_FUNCTION = 200

RAW_STRING = re.compile(r"[bc]?r(#*)\"")
FUNCTION = re.compile(r"\bfn\s+([A-Za-z_]\w*)")
ATTRIBUTE = re.compile(r"#(!?)\[")


@dataclass
class Function:
    name: str
    start: int
    end: int
    test: bool


@dataclass
class Source:
    implementation: int
    test: int
    functions: list[Function]


def git(*args):
    return subprocess.run(["git", *args], check=True, capture_output=True).stdout


def read(rev, path):
    """The file at REV, or None when it does not exist there."""
    result = subprocess.run(["git", "show", f"{rev}:{path}"], capture_output=True)
    if result.returncode:
        return None
    return result.stdout.decode("utf-8", "replace")


def changed_rust_files(base, head):
    """(old path, new path) for each changed Rust file. One side is None for an
    added or a deleted file."""
    tokens = git("diff", "--name-status", "-z", "-M", base, head).decode().split("\0")
    files = []
    i = 0
    while i < len(tokens) and tokens[i]:
        status = tokens[i][0]
        if status in "RC":
            old, new = tokens[i + 1], tokens[i + 2]
            i += 3
        else:
            old = new = tokens[i + 1]
            i += 2
        if not new.endswith(".rs") or new.startswith("third_party/"):
            continue
        files.append((None if status == "A" else old, None if status == "D" else new))
    return files


def generated(text):
    return any("@generated" in line for line in text.splitlines()[:5])


def block_comment_end(text, i):
    depth = 0
    while i < len(text):
        if text.startswith("/*", i):
            depth += 1
            i += 2
        elif text.startswith("*/", i):
            depth -= 1
            i += 2
            if depth == 0:
                return i
        else:
            i += 1
    return len(text)


def string_end(text, i):
    """Index after the closing quote of the string whose opening quote is at I."""
    i += 1
    while i < len(text) and text[i] != '"':
        i += 2 if text[i] == "\\" else 1
    return min(i + 1, len(text))


def char_end(text, i):
    """Index after the char literal at I, or None when it is a lifetime or label."""
    if text.startswith("\\", i + 1):
        j = i + 3
        while j < len(text) and text[j] not in "'\n":
            j += 1
        return min(j + 1, len(text))
    if text.startswith("'", i + 2):
        return i + 3
    return None


def blank(text):
    """Text with comments and literals blanked to spaces. Newlines stay."""
    chars = list(text)

    def hide(start, stop):
        for k in range(start, stop):
            if chars[k] != "\n":
                chars[k] = " "

    i = 0
    while i < len(text):
        c = text[i]
        raw = RAW_STRING.match(text, i) if c in "rbc" and (i == 0 or not _word(text[i - 1])) else None
        if text.startswith("//", i):
            end = text.find("\n", i)
            end = len(text) if end < 0 else end
        elif text.startswith("/*", i):
            end = block_comment_end(text, i)
        elif raw:
            closer = '"' + raw.group(1)
            end = text.find(closer, raw.end())
            end = len(text) if end < 0 else end + len(closer)
        elif c == '"':
            end = string_end(text, i)
        elif c == "'":
            end = char_end(text, i)
            if end is None:
                i += 1
                continue
        else:
            i += 1
            continue
        hide(i, end)
        i = end
    return "".join(chars)


def _word(c):
    return c.isalnum() or c == "_"


def line_of(code, offset):
    return code.count("\n", 0, offset) + 1


def close_of(code, start):
    """Index of the bracket that closes the one at START."""
    depth = 0
    for i in range(start, len(code)):
        if code[i] in "([{":
            depth += 1
        elif code[i] in ")]}":
            depth -= 1
            if depth == 0:
                return i
    return len(code) - 1


def item_end(code, start):
    """Index of the semicolon or closing brace that ends the item at START."""
    depth = 0
    for i in range(start, len(code)):
        c = code[i]
        if depth == 0 and c == ";":
            return i
        if depth == 0 and c == "{":
            return close_of(code, i)
        if c in "([{":
            depth += 1
        elif c in ")]}":
            depth -= 1
            if depth < 0:
                return i - 1
    return len(code) - 1


def split_top(expr):
    parts, depth, start = [], 0, 0
    for i, c in enumerate(expr):
        if c in "([":
            depth += 1
        elif c in ")]":
            depth -= 1
        elif c == "," and depth == 0:
            parts.append(expr[start:i])
            start = i + 1
    return parts + [expr[start:]]


def cfg_has_test(expr):
    """Whether a cfg predicate, with spaces removed, holds only while testing."""
    if expr == "test":
        return True
    return expr.startswith("all(") and any(cfg_has_test(arg) for arg in split_top(expr[4:-1]))


def is_test_attribute(content):
    """CONTENT is the text between #[ and ], with spaces removed."""
    if re.fullmatch(r"(\w+::)*test(\(.*\))?", content):
        return True
    return content.startswith("cfg(") and cfg_has_test(content[4:-1])


def test_lines(code, total):
    """Line numbers of test code: marked items, and everything under a file-level cfg."""
    lines = set()
    for match in ATTRIBUTE.finditer(code):
        close = close_of(code, match.end() - 1)
        if not is_test_attribute(re.sub(r"\s", "", code[match.end():close])):
            continue
        if match.group(1):
            return set(range(1, total + 1))
        end = item_end(code, close + 1)
        lines.update(range(line_of(code, match.start()), line_of(code, end) + 1))
    return lines


def functions(code, test):
    found = []
    for match in FUNCTION.finditer(code):
        end = item_end(code, match.end())
        if code[end] != "}":
            continue  # A declaration without a body, such as a trait method.
        start = line_of(code, match.start())
        found.append(Function(match.group(1), start, line_of(code, end), start in test))
    return found


def analyze(path, text):
    code = blank(text)
    total = len(text.splitlines())
    if path.startswith("tests/"):
        test = set(range(1, total + 1))
    else:
        test = test_lines(code, total)
    return Source(total - len(test), len(test), functions(code, test))


def file_request(before, after):
    """(strength, advice) when a file needs attention, else None."""
    grew = after > before
    if grew and after > SPLIT_FILE:
        return 3, "Above 2,500: split it, or say in the pull request why it stays together."
    if grew and after > LONG_FILE:
        return 2, "Above 1,500: name its one job in the pull request."
    if before <= IMPLEMENTATION_WARNING < after:
        return 1, "Crossed 1,000: check that it still has one job."
    return None


def report(base, head):
    sources = []
    base_names = set()
    for old, new in changed_rust_files(base, head):
        head_text = read(head, new) if new is not None else None
        if head_text is not None and generated(head_text):
            continue
        before = None
        if old is not None and (base_text := read(base, old)) is not None:
            before = analyze(old, base_text)
            base_names.update(f.name for f in before.functions)
        if head_text is not None:
            sources.append((new, before, analyze(new, head_text)))

    files, new_functions = [], []
    for path, before, after in sources:
        before_impl = before.implementation if before else 0
        request = file_request(before_impl, after.implementation)
        if request:
            before_test = before.test if before else 0
            files.append((request[0], path, before_impl, after.implementation, before_test, after.test, request[1]))
        for f in after.functions:
            if not f.test and f.name not in base_names and f.end - f.start + 1 > LONG_FUNCTION:
                new_functions.append((path, f))

    lines = ["## Rust size report", "", f"Base `{base}`, head `{head}`. Advisory: this report never fails a build.", ""]
    if not files and not new_functions:
        return "\n".join(lines + ["No Rust file or new function needs attention."]) + "\n"
    if files:
        lines += ["### Files", "", "| File | Implementation lines | Test lines | Request |", "| --- | ---: | ---: | --- |"]
        for _, path, bi, hi, bt, ht, advice in sorted(files, key=lambda row: (-row[0], row[1])):
            lines.append(f"| `{path}` | {bi:,} → {hi:,} | {bt:,} → {ht:,} | {advice} |")
        lines.append("")
    if new_functions:
        lines += ["### New functions over 200 lines", "", "| Function | File | Lines |", "| --- | --- | ---: |"]
        for path, f in new_functions:
            lines.append(f"| `{f.name}` | `{path}` | {f.end - f.start + 1:,} |")
        lines.append("")
    return "\n".join(lines)


def main(argv):
    if len(argv) not in (2, 3):
        sys.exit("usage: rust_size.py BASE [HEAD]")
    sys.stdout.write(report(argv[1], argv[2] if len(argv) == 3 else "HEAD"))


if __name__ == "__main__":
    main(sys.argv)
