#!/usr/bin/env python3
"""Render a styled terminal capture to a PNG with headless Chrome.

The input is the HTML fragment from `rex capture --format=html`, wrapped in a
fixed-width page matching the terminal's font metrics so rows and backgrounds
stay aligned. Usage:

    python3 render_terminal.py INPUT.fragment OUTPUT.png [--background #1e1e2e]
"""

import argparse
import shutil
import subprocess
import tempfile
from pathlib import Path

CHROME_CANDIDATES = (
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    shutil.which("google-chrome") or "",
    shutil.which("chromium") or "",
)


def find_chrome(explicit: str | None) -> str:
    if explicit:
        return explicit
    for candidate in CHROME_CANDIDATES:
        if candidate:
            return candidate
    raise SystemExit("headless Chrome was not found; pass --chrome PATH")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("fragment", type=Path, help="HTML fragment from rex capture --format=html")
    parser.add_argument("png", type=Path, help="PNG image to write")
    parser.add_argument("--background", default="#1e1e2e", help="page background colour")
    parser.add_argument("--foreground", default="#cdd6f4", help="default text colour")
    parser.add_argument("--width", type=int, default=700, help="browser window width in pixels")
    parser.add_argument("--font-size", type=int, default=14, help="terminal font size in pixels")
    parser.add_argument("--line-height", type=int, default=20, help="terminal row height in pixels")
    parser.add_argument("--padding", type=int, default=12, help="page padding in pixels")
    parser.add_argument("--scale", type=int, default=2, help="device scale factor")
    parser.add_argument("--chrome", help="path to a Chrome or Chromium binary")
    args = parser.parse_args()

    html = args.fragment.read_text()
    rows = html.rstrip().split("\n")
    page_html = f"""<!doctype html><meta charset="utf-8"><style>
html,body {{ margin: 0; background: {args.background}; color: {args.foreground}; }}
body {{ box-sizing: border-box; padding: {args.padding}px; font: {args.font_size}px/{args.line_height}px Menlo, monospace; }}
div {{ line-height: inherit; font-family: inherit !important; }}
div > div[style*="display: inline"] {{ display: inline-block !important; height: {args.line_height}px; vertical-align: top; }}
</style>""" + html

    output = args.png.resolve()
    output.parent.mkdir(parents=True, exist_ok=True)
    height = len(rows) * args.line_height + 2 * args.padding
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp)
        page = root / "page.html"
        page.write_text(page_html)
        subprocess.run(
            [
                find_chrome(args.chrome),
                "--headless",
                "--hide-scrollbars",
                "--no-first-run",
                f"--user-data-dir={root / 'chrome'}",
                f"--force-device-scale-factor={args.scale}",
                f"--window-size={args.width},{height}",
                f"--screenshot={output}",
                page.as_uri(),
            ],
            check=True,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )


if __name__ == "__main__":
    main()
