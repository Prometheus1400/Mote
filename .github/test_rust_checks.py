import contextlib
import pathlib
import subprocess
import tempfile
import unittest

from rust_checks import plan, select


class RustChecks(unittest.TestCase):
    def test_instructions_and_design_need_no_build(self):
        self.assertEqual(select(["AGENTS.md", "src/tools/AGENTS.md", "docs/design/testing.md"]), "none")

    def test_executable_docs_have_their_own_checks(self):
        for path in ("README.md", "bundled/README.md", "plugins/README.md", "plugins/a/README.md",
                     "docs/book/start.md", "docs/book/writing-extensions.md"):
            with self.subTest(path=path):
                self.assertEqual(select(["docs/README.md", path, "AGENTS.md"]), "examples")

    def test_code_and_unknown_inputs_win_in_either_order(self):
        for path in ("src/lib.rs", "Cargo.toml", "plugins/a/init.lua", "plugins/a/prompt.md",
                     "third_party/themes/README.md", ".github/workflows/rust.yml", "new-input"):
            with self.subTest(path=path):
                self.assertEqual(select([path, "README.md"]), "full")
                self.assertEqual(select(["README.md", path]), "full")

    def test_unconditional_runs(self):
        for event in ("schedule", "workflow_dispatch"):
            self.assertEqual(plan(event, None), "full")
        self.assertEqual(plan("push", "0" * 40), "full")

    def test_push_includes_earlier_commits_and_both_sides_of_a_rename(self):
        def git(*args):
            subprocess.run(["git", "-c", "user.name=Test", "-c", "user.email=test@example.org", *args], check=True)

        with tempfile.TemporaryDirectory() as root, contextlib.chdir(root):
            git("init", "-q")
            pathlib.Path("old.rs").write_text("content")
            git("add", "old.rs")
            git("commit", "-qm", "base")
            git("mv", "old.rs", "AGENTS.md")
            git("commit", "-qm", "remove source")
            self.assertEqual(plan("pull_request", None), "full")
            pathlib.Path("AGENTS.md").write_text("instructions")
            git("commit", "-qam", "edit instructions")
            self.assertEqual(plan("push", "HEAD~2"), "full")
            self.assertEqual(plan("push", "HEAD^"), "none")
