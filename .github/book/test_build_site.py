"""Tests of build_site.py: python3 -m unittest test_build_site"""

import json
import pathlib
import subprocess
import tempfile
import unittest

import build_site


class Site(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.work = pathlib.Path(work.name)

    def test_releases_go_by_number_and_leave_out_the_rest(self):
        tags = ["v0.9.0", "v0.10.0", "v0.10.0-rc1", "v1.0", "v0.2.11", "v0.2.2", "vim"]
        self.assertEqual(build_site.newest_first(tags), ["v0.10.0", "v0.9.0", "v0.2.11", "v0.2.2"])

    def test_a_release_without_a_manual_has_no_pages(self):
        def git(*arguments):
            who = ["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false"]
            subprocess.run(["git", "-C", self.work, *who, *arguments], check=True, stdout=subprocess.DEVNULL)

        git("init", "--quiet")
        git("commit", "--quiet", "--allow-empty", "--message", "one")
        git("tag", "v0.1.0")
        (self.work / "docs/book").mkdir(parents=True)
        (self.work / "docs/book/book.toml").write_text("")
        git("add", ".")
        git("commit", "--quiet", "--message", "two")
        git("tag", "v0.2.0")
        self.assertEqual(build_site.releases(self.work), ["v0.2.0"])

    def test_every_page_gets_the_versions(self):
        for name in ["index.html", "404.html", "v0.2.0/index.html", "v0.2.0/usage.html", "dev/index.html"]:
            page = self.work / name
            page.parent.mkdir(exist_ok=True)
            page.write_text("<html><head></head><body></body></html>")
        (self.work / "toc.html").write_text("<head></head>")
        build_site.add_versions(self.work, [("v0.2.0", "0.2.0"), ("dev", "unreleased")])
        for page in self.work.rglob("*.html"):
            self.assertEqual("/Mote/versions.js" in page.read_text(), page.name != "toc.html", page)
        first = (self.work / "versions.js").read_text().split("\n")[0]
        data = json.loads(first.removeprefix("const MOTE_DOCS = ").removesuffix(";"))
        self.assertEqual(data["versions"][0], {"path": "v0.2.0", "name": "0.2.0", "pages": ["index.html", "usage.html"]})


if __name__ == "__main__":
    unittest.main()
