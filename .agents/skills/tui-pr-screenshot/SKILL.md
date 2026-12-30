---
name: tui-pr-screenshot
description: Capture and attach screenshots to Mote PR descriptions when changes affect what users see in the terminal, such as layouts, themes, widgets, prompts, or visible interaction states.
---

# Attach a TUI screenshot to a PR

1. Read the PR diff and pick a state that shows the visible change. Use one screenshot when the result stands on its own. Use labeled Before and After images when the difference is easier to see side by side, with the same terminal dimensions, theme, and inputs except where the change requires otherwise. Skip screenshots when the diff has no visible effect.
2. Run Mote from the PR worktree in a dedicated terminal. Use the PR base for the Before capture. Use temporary XDG config, data, and cache directories and synthetic inputs so the capture stays reproducible and contains no personal data. If the state needs a model reply, drive it with the offline fixture approach in [Testing](../../../docs/design/testing.md#the-built-program). Capture the actual terminal as a readable PNG with the relevant state in view. On macOS, a terminal region can be captured directly with `screencapture -i /absolute/path/after.png` when Screen Recording permission is available. Inspect each image for private prompts, credentials, paths, and unrelated panes before uploading.

   If `screencapture` fails (for example `could not create image from window`) or the terminal is Rex, capture the terminal's styled HTML and render it to PNG with headless Chrome:

   Set up the fixture model and `init.lua` in `/tmp/shot/home/cfg/mote` as Testing describes. Keep `dir` in `init.lua` pointing at the plugin checkout to capture: the PR worktree for After, the PR base checkout for Before. When only Lua, docs, or plugins change, the same built binary can load either checkout through `dir`.

   ```sh
   rex new screenshot --shell=none --cwd /tmp/shot/work --json \
     --env HOME=/tmp/shot/home \
     --env XDG_CONFIG_HOME=/tmp/shot/home/cfg \
     --env XDG_DATA_HOME=/tmp/shot/home/data \
     --env XDG_CACHE_HOME=/tmp/shot/home/cache \
     --env MOTE_UPDATE_CHECK=off \
     -- /path/to/mote --dir /tmp/shot/work --store /tmp/shot/store \
     --connection fixture --model m
   # Drive Mote, then capture its block as styled HTML.
   rex send -s SESSION -b BLOCK --submit 'PROMPT'
   rex capture -s SESSION -b BLOCK --trim --format=html > /tmp/shot/after.fragment
   rex kill screenshot
   ```

   Render each fragment with headless Chrome, keeping the font and line height fixed so wrapping and backgrounds match the terminal:

   ```python
   from pathlib import Path
   import subprocess

   root = Path("/tmp/shot")
   chrome = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
   for name in ("before", "after"):
       html = (root / f"{name}.fragment").read_text()
       assert "/tmp/" not in html and "/Users/" not in html
       rows = html.rstrip().split("\n")
       page = root / f"{name}.html"
       page.write_text("""<!doctype html><meta charset="utf-8"><style>
   html,body { margin: 0; background: #1e1e2e; color: #cdd6f4; }
   body { box-sizing: border-box; padding: 12px; font: 14px/20px Menlo, monospace; }
   div { line-height: inherit; font-family: inherit !important; }
   div > div[style*="display: inline"] { display: inline-block !important; height: 20px; vertical-align: top; }
   </style>""" + html)
       subprocess.run([
           chrome, "--headless", "--hide-scrollbars", "--no-first-run",
           f"--user-data-dir={root}/chrome", "--force-device-scale-factor=2",
           f"--window-size=700,{len(rows) * 20 + 24}",
           f"--screenshot={root}/{name}.png", page.as_uri(),
       ], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
   ```

   Use `#1e1e2e` as the page background for the default-dark theme, or the matching theme background otherwise. View the resulting PNGs before attaching them.
3. Place an image reference with descriptive alt text in the PR body where reviewers need it, above any `BREAKING CHANGE:` footer. Save the body and PNGs outside the worktree. Use the same absolute PNG path in the Markdown image reference and in `--attach` so GitHub CLI substitutes the hosted URL in place. Repeat the flag for multiple images.

   ```markdown
   ![Mote composer showing the queued prompt above the input](/absolute/path/after.png)
   ```

   ```sh
   gh pr create --title "TITLE" --body-file /absolute/path/pr.md --attach /absolute/path/after.png
   gh pr edit PR_NUMBER --body-file /absolute/path/pr.md --attach /absolute/path/after.png
   ```

   Use the command for the PR's current state. When editing, start with the existing body and preserve its relevant text and images. If the installed CLI lacks `--attach`, upload the PNG in GitHub's PR description editor and place the generated image markup in the same spot. See [CLI attachments](https://docs.github.com/en/github-cli/github-cli/attaching-files-with-github-cli) and [browser attachments](https://docs.github.com/en/get-started/writing-on-github/working-with-advanced-formatting/attaching-files).
4. Check the saved PR description for the hosted image and confirm it renders. If capture or upload is blocked, give reviewers the terminal steps to see the change and report the blocker to Kaleb.
