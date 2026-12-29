---
name: tui-pr-screenshot
description: Capture and attach screenshots to Mote PR descriptions when changes affect what users see in the terminal, such as layouts, themes, widgets, prompts, or visible interaction states.
---

# Attach a TUI screenshot to a PR

1. Read the PR diff and pick a state that shows the visible change. Use one screenshot when the result stands on its own. Use labeled Before and After images when the difference is easier to see side by side, with the same terminal dimensions, theme, and inputs except where the change requires otherwise. Skip screenshots when the diff has no visible effect.
2. Run Mote from the PR worktree in a dedicated terminal. Use the PR base for the Before capture. Use temporary XDG config, data, and cache directories and synthetic inputs so the capture stays reproducible and contains no personal data. If the state needs a model reply, drive it with the offline fixture approach in [Testing](../../../docs/design/testing.md#the-built-program). Capture the actual terminal as a readable PNG with the relevant state in view. On macOS, a terminal region can be captured with `screencapture -i /absolute/path/after.png`. Inspect each image for private prompts, credentials, paths, and unrelated panes before uploading.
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
