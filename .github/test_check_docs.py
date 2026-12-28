"""Checks of `check_docs.py`, on small repositories written to a temporary folder."""
import contextlib
import io
import json
import pathlib
import tempfile
import unittest

from check_docs import check, check_links, check_plugins, headings, main, markdown, scan, slug

MANIFEST = {
    "api": 1,
    "plugins": {
        "mote.one": {"path": "plugins/one", "description": "First"},
        "mote.two": {"path": "plugins/two", "description": "Second"},
    },
}

README = """# Plugins

| Path | Plugin | What it does |
| --- | --- | --- |
| `one/` | `mote.one` | First. See [its README](one/README.md) |
| `two/` | `mote.two` | Second. See [its README](two/README.md) |
"""


def write(root, name, text):
    path = root / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)
    return path


def repo(folder, **changes):
    """A small repository with two plugins, then `changes` replacing files."""
    files = {
        "mote-plugins.json": json.dumps(MANIFEST, indent=2) + "\n",
        "plugins/README.md": README,
        "plugins/one/init.lua": "",
        "plugins/one/README.md": "# mote.one\n",
        "plugins/two/init.lua": "",
        "plugins/two/README.md": "# mote.two\n",
    }
    files.update(changes)
    for name, text in files.items():
        if text is not None:
            write(folder, name, text)
    return [path for path in sorted(folder.rglob("*.md"))]


class Slugs(unittest.TestCase):
    def test_headings_become_github_anchors(self):
        self.assertEqual(slug("Start in `init.lua`"), "start-in-initlua")
        self.assertEqual(slug("`mote.ui.set_look(build | nil)`"), "moteuiset_lookbuild--nil")
        self.assertEqual(slug("0039. Keep Code Mode throughout a script\u2019s calls"), "0039-keep-code-mode-throughout-a-scripts-calls")
        self.assertEqual(slug("Order and visibility"), "order-and-visibility")

    def test_a_repeated_heading_has_a_numbered_anchor(self):
        text = "# Title\n\n## Notes\n\n## Notes\n\n```\n# Not a heading\n```\n"
        self.assertEqual(headings(text), ["title", "notes", "notes-1"])


class Links(unittest.TestCase):
    def s(self, text):
        return [address for _, address in scan(text)]

    def test_only_links_are_read(self):
        text = (
            "See [one](one.md) and [two](two.md#part).\n\n"
            "`[code](code.md)` and ![image](image.png)\n\n"
            "```\n[fenced](fenced.md)\n```\n\n"
            "    [indented](indented.md)\n\n"
            "[after](after.md)\n"
        )
        self.assertEqual(self.s(text), ["one.md", "two.md#part", "after.md"])

    def test_a_link_can_span_lines_and_wrap_its_label(self):
        text = "See [the wrapped\nlabel](\nwrapped.md#part) and [soon\n](soon.md).\n"
        self.assertEqual(self.s(text), ["wrapped.md#part", "soon.md"])

    def test_a_title_is_not_part_of_the_address(self):
        self.assertEqual(self.s('[a](a.md "a title") and [b](<b c.md>)\n'), ["a.md", "b c.md"])

    def test_a_reference_definition_is_a_link(self):
        self.assertEqual(self.s("[text][name]\n\n[name]: target.md\n"), ["target.md"])

    def test_an_escaped_bracket_is_not_a_link(self):
        self.assertEqual(self.s("literal \\[not a link](x.md) and [a link](y.md)\n"), ["y.md"])

    def test_remote_and_rooted_links_are_ignored(self):
        text = "[a](https://example.com/x) [b](mailto:a@b) [c](/absolute.md)\n"
        self.assertEqual(self.s(text), ["https://example.com/x", "mailto:a@b", "/absolute.md"])


class LinksInFiles(unittest.TestCase):
    def problems(self, **changes):
        with tempfile.TemporaryDirectory() as folder:
            root = pathlib.Path(folder).resolve()
            paths = repo(root, **changes)
            return check_links(root, paths)

    def test_a_good_link_and_anchor_pass(self):
        self.assertEqual(self.problems(**{"plugins/one/README.md": "# mote.one\n\n## Options\n\n[two](../two/README.md#motetwo)\n"}), [])

    def test_a_link_to_no_file_fails(self):
        problems = self.problems(**{"plugins/one/README.md": "See [gone](missing.md).\n"})
        self.assertEqual(problems, ["plugins/one/README.md:1: 'missing.md' names no file or folder"])

    def test_a_link_to_no_heading_fails(self):
        problems = self.problems(**{"plugins/one/README.md": "See [two](../two/README.md#no-such-heading).\n"})
        self.assertEqual(problems, ["plugins/one/README.md:1: '../two/README.md#no-such-heading' names no heading in plugins/two/README.md"])

    def test_a_link_to_a_folder_passes(self):
        self.assertEqual(self.problems(**{"plugins/one/README.md": "See [two](../two).\n"}), [])

    def test_links_in_code_do_not_fail(self):
        text = "`[gone](missing.md)`\n\n```\n[gone](missing.md)\n```\n\n    [gone](missing.md)\n"
        self.assertEqual(self.problems(**{"plugins/one/README.md": text}), [])

    def test_an_encoded_space_and_a_heading_with_code_in_it(self):
        text = "See [the file](../one/my%20guide.md#start-in-initlua).\n"
        changes = {"plugins/one/README.md": text, "plugins/one/my guide.md": "## Start in `init.lua`\n"}
        self.assertEqual(self.problems(**changes), [])

    def test_a_link_split_over_lines_still_fails(self):
        problems = self.problems(**{"plugins/one/README.md": "See [the wrapped\nlabel](missing.md).\n"})
        self.assertEqual(problems, ["plugins/one/README.md:1: 'missing.md' names no file or folder"])


class Plugins(unittest.TestCase):
    def problems(self, **changes):
        with tempfile.TemporaryDirectory() as folder:
            root = pathlib.Path(folder).resolve()
            repo(root, **changes)
            return check_plugins(root)

    def test_a_consistent_manifest_and_table_pass(self):
        self.assertEqual(self.problems(), [])

    def test_a_folder_the_manifest_leaves_out_fails(self):
        problems = self.problems(**{"plugins/three/init.lua": "", "plugins/three/README.md": "# mote.three\n"})
        self.assertEqual(problems, ["mote-plugins.json: plugins/three is not listed", "plugins/three: no row in plugins/README.md"])

    def test_a_row_the_manifest_leaves_out_fails(self):
        readme = README + "| `three/` | `mote.three` | Third |\n"
        problems = self.problems(**{"plugins/README.md": readme})
        self.assertEqual(problems, ["plugins/README.md:7: mote.three is not in mote-plugins.json"])

    def test_a_manifest_entry_with_no_folder_fails(self):
        manifest = json.loads(json.dumps(MANIFEST))
        manifest["plugins"]["mote.gone"] = {"path": "plugins/gone", "description": "Gone"}
        problems = self.problems(**{"mote-plugins.json": json.dumps(manifest)})
        self.assertEqual(
            problems,
            ["mote-plugins.json: mote.gone names 'plugins/gone', which is not a plugin folder", "plugins/README.md: mote.gone has no row"],
        )

    def test_a_plugin_without_a_readme_or_description_fails(self):
        manifest = json.loads(json.dumps(MANIFEST))
        del manifest["plugins"]["mote.two"]["description"]
        problems = self.problems(**{"mote-plugins.json": json.dumps(manifest), "plugins/two/README.md": None})
        self.assertEqual(problems, ["plugins/two: no README.md", "mote-plugins.json: mote.two has no description"])

    def test_a_folder_that_disagrees_with_the_table_fails(self):
        manifest = json.loads(json.dumps(MANIFEST))
        manifest["plugins"]["mote.two"]["path"] = "plugins/one"
        problems = self.problems(**{"mote-plugins.json": json.dumps(manifest)})
        self.assertIn("mote-plugins.json: plugins/two is not listed", problems)
        self.assertIn("plugins/README.md:6: mote.two is in plugins/two, but mote-plugins.json says 'plugins/one'", problems)

    def test_a_header_without_a_row_or_manifest_fails(self):
        manifest = json.loads(json.dumps(MANIFEST))
        del manifest["plugins"]["mote.two"]
        problems = self.problems(**{"mote-plugins.json": json.dumps(manifest)})
        self.assertIn("mote-plugins.json: plugins/two is not listed", problems)
        self.assertIn("plugins/README.md:6: mote.two is not in mote-plugins.json", problems)


class Runs(unittest.TestCase):
    def test_a_clean_repository_passes(self):
        with tempfile.TemporaryDirectory() as folder:
            root = pathlib.Path(folder).resolve()
            repo(root)
            self.assertEqual(check(root, markdown(root, root)), [])

    def test_a_broken_repository_fails_and_prints_each_problem(self):
        with tempfile.TemporaryDirectory() as folder:
            root = pathlib.Path(folder).resolve()
            repo(root, **{"plugins/one/README.md": "See [gone](missing.md).\n"})
            self.assertEqual(len(check(root, markdown(root, root))), 1)

    def test_a_clean_tree_skips_target_and_third_party(self):
        with tempfile.TemporaryDirectory() as folder:
            root = pathlib.Path(folder).resolve()
            repo(root, **{"target/x.md": "[gone](missing.md)\n", "third_party/y.md": "[gone](missing.md)\n"})
            self.assertEqual([p.name for p in markdown(root, root)], ["README.md", "README.md", "README.md"])

    def run_main(self, root, *args):
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            status = main(["check_docs.py", *args], root=root)
        return status, out.getvalue()

    def test_main_prints_the_problem_and_exits_one(self):
        with tempfile.TemporaryDirectory() as folder:
            root = pathlib.Path(folder).resolve()
            repo(root, **{"plugins/one/README.md": "See [gone](missing.md).\n"})
            status, text = self.run_main(root, str(root / "plugins/one/README.md"))
            self.assertEqual(status, 1)
            self.assertIn("plugins/one/README.md:1: 'missing.md' names no file or folder", text)

    def test_main_passes_a_clean_repository(self):
        with tempfile.TemporaryDirectory() as folder:
            root = pathlib.Path(folder).resolve()
            repo(root)
            status, text = self.run_main(root)
            self.assertEqual(status, 0)
            self.assertIn("Checked 3 Markdown file(s)", text)


if __name__ == "__main__":
    unittest.main()
