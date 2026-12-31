import os
import pathlib
import subprocess
import tempfile
import unittest

import rust_size


def consts(count):
    return "".join(f"const C{i}: u32 = {i};\n" for i in range(count))


def statements(count):
    return "".join(f"    let v{i} = {i};\n" for i in range(count))


def spans(source):
    return rust_size.test_lines(rust_size.blank(source), len(source.splitlines()))


class Lexer(unittest.TestCase):
    def test_braces_in_strings_and_line_comments_do_not_count(self):
        source = 'fn f() { let s = "a\\"}{"; // }\n}\n'
        code = rust_size.blank(source)
        self.assertEqual((code.count("{"), code.count("}")), (1, 1))
        self.assertEqual(code.count("\n"), source.count("\n"))

    def test_raw_and_byte_strings(self):
        source = r'let a = [r"}", r#"{"}"#, br"{", b"}"]; let b = r"\"; }'
        code = rust_size.blank(source)
        self.assertEqual((code.count("{"), code.count("}")), (0, 1))

    def test_char_literals_and_lifetimes(self):
        source = r"""fn f<'a>(x: &'a str) -> char { let c = '{'; let q = '"'; let e = '\''; 'outer: loop { break 'outer; } }"""
        code = rust_size.blank(source)
        self.assertEqual((code.count("{"), code.count("}")), (2, 2))
        self.assertIn("'a", code)
        self.assertIn("'outer", code)

    def test_nested_block_comments(self):
        source = "/* outer /* inner } */ still { */ fn f() {}\n"
        code = rust_size.blank(source)
        self.assertEqual((code.count("{"), code.count("}")), (1, 1))


class TestSpans(unittest.TestCase):
    def test_cfg_not_test_is_shipped_code(self):
        self.assertEqual(spans("#[cfg(not(test))]\nfn shipped() {}\n"), set())

    def test_test_module_covers_its_braces(self):
        self.assertEqual(spans("#[cfg(test)]\nmod tests {\n    fn helper() {}\n}\nfn shipped() {}\n"), {1, 2, 3, 4})

    def test_semicolon_item_ends_the_span(self):
        self.assertEqual(spans("#[cfg(test)]\nuse helper::thing;\nfn shipped() {}\n"), {1, 2})

    def test_semicolons_inside_brackets_do_not_end_the_item(self):
        self.assertEqual(spans("#[test]\nconst TABLE: [u8; 2] = [0; 2];\nfn shipped() {}\n"), {1, 2})

    def test_path_attribute_ending_in_test(self):
        source = '#[tokio::test(flavor = "multi_thread")]\nasync fn t() {\n}\nfn shipped() {}\n'
        self.assertEqual(spans(source), {1, 2, 3})

    def test_file_level_cfg_test_marks_every_line(self):
        self.assertEqual(spans("#![cfg(test)]\nfn a() {}\nfn b() {}\n"), {1, 2, 3})

    def test_cfg_all_with_test_is_test(self):
        self.assertEqual(spans('#[cfg(all(test, feature = "x"))]\nfn only() {}\n'), {1, 2})

    def test_cfg_all_with_not_test_is_shipped(self):
        self.assertEqual(spans("#[cfg(all(unix, not(test)))]\nfn platform() {}\n"), set())

    def test_other_attributes_are_shipped(self):
        self.assertEqual(spans("#[derive(Debug)]\nstruct S {\n    x: u8,\n}\n"), set())

    def test_brace_in_string_inside_test_item(self):
        self.assertEqual(spans('#[cfg(test)]\nfn f() { let s = "}"; }\nfn g() {}\n'), {1, 2})


class Functions(unittest.TestCase):
    def test_declarations_and_pointer_types_are_not_functions(self):
        source = "trait T { fn f(&self) -> u8; }\ntype P = fn(u32) -> u32;\nfn g() {\n}\n"
        found = rust_size.analyze("x.rs", source).functions
        self.assertEqual(found, [rust_size.Function("g", 3, 4, False)])

    def test_test_function_is_flagged(self):
        source = "#[test]\nfn check() {\n}\n"
        self.assertTrue(rust_size.analyze("x.rs", source).functions[0].test)


class Thresholds(unittest.TestCase):
    def level(self, before, after):
        request = rust_size.file_request(before, after)
        return request[0] if request else None

    def test_one_thousand(self):
        self.assertIsNone(self.level(0, 1000))
        self.assertEqual(self.level(0, 1001), 1)
        self.assertEqual(self.level(1000, 1001), 1)
        self.assertIsNone(self.level(1001, 1002))

    def test_one_thousand_five_hundred(self):
        self.assertEqual(self.level(1000, 1500), 1)
        self.assertEqual(self.level(1000, 1501), 2)
        self.assertEqual(self.level(1500, 1501), 2)
        self.assertIsNone(self.level(1500, 1500))

    def test_two_thousand_five_hundred(self):
        self.assertEqual(self.level(2000, 2500), 2)
        self.assertEqual(self.level(2000, 2501), 3)
        self.assertEqual(self.level(0, 2501), 3)
        self.assertIsNone(self.level(2501, 2501))
        self.assertIsNone(self.level(2600, 2550))


class Report(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        previous = os.getcwd()
        os.chdir(tmp.name)
        self.addCleanup(os.chdir, previous)
        self.git("init", "-q")

    def git(self, *args):
        subprocess.run(["git", "-c", "user.name=Test", "-c", "user.email=test@example.org",
                        "-c", "commit.gpgsign=false", *args], check=True)

    def commit(self, files):
        """Write each path, or delete it when its text is None, then commit."""
        for path, text in files.items():
            if text is None:
                os.remove(path)
                continue
            pathlib.Path(path).parent.mkdir(parents=True, exist_ok=True)
            pathlib.Path(path).write_text(text)
        self.git("add", "-A")
        self.git("commit", "-qm", "change")

    def report(self):
        return rust_size.report("HEAD~1", "HEAD")

    def test_rename_without_change_is_silent(self):
        self.commit({"old.rs": consts(1600)})
        self.commit({"old.rs": None, "new.rs": consts(1600)})
        self.assertIn("No Rust file or new function needs attention.", self.report())

    def test_rename_with_growth_is_reported_against_old_path(self):
        self.commit({"old.rs": consts(1400)})
        self.commit({"old.rs": None, "new.rs": consts(1600)})
        out = self.report()
        self.assertIn("| `new.rs` | 1,400 → 1,600 |", out)

    def test_moved_function_is_not_new(self):
        body = statements(250)
        self.commit({"a.rs": f"fn moved() {{\n{body}}}\n"})
        self.commit({"a.rs": "fn kept() {}\n", "b.rs": f"fn moved() {{\n{body}}}\n"})
        self.assertIn("No Rust file or new function needs attention.", self.report())

    def test_function_moved_out_of_a_deleted_file_is_not_new(self):
        body = statements(250)
        self.commit({"whole.rs": f"fn moved() {{\n{body}}}\n" + consts(900)})
        self.commit({"whole.rs": None, "part.rs": f"fn moved() {{\n{body}}}\n"})
        self.assertIn("No Rust file or new function needs attention.", self.report())

    def test_new_long_function_is_reported(self):
        self.commit({"lib.rs": "fn small() {}\n"})
        self.commit({"lib.rs": f"fn small() {{}}\nfn huge() {{\n{statements(205)}}}\n"})
        out = self.report()
        self.assertIn("### New functions over 200 lines", out)
        self.assertIn("| `huge` | `lib.rs` | 207 |", out)

    def test_long_test_function_is_not_reported(self):
        self.commit({"lib.rs": "fn a() {}\n"})
        self.commit({"lib.rs": f"fn a() {{}}\n#[test]\nfn long_check() {{\n{statements(250)}}}\n"})
        self.assertIn("No Rust file or new function needs attention.", self.report())

    def test_unchanged_oversized_file_is_not_listed(self):
        self.commit({"big.rs": consts(3000), "small.rs": "fn a() {}\n"})
        self.commit({"small.rs": "fn a() {}\nfn b() {}\n"})
        out = self.report()
        self.assertNotIn("big.rs", out)
        self.assertIn("No Rust file or new function needs attention.", out)

    def test_new_file_crossing_one_thousand_is_listed(self):
        self.commit({"base.rs": "fn a() {}\n"})
        self.commit({"fresh.rs": consts(1100)})
        self.assertIn("| `fresh.rs` | 0 → 1,100 |", self.report())

    def test_generated_file_is_skipped(self):
        self.commit({"base.rs": "fn a() {}\n"})
        self.commit({"gen.rs": "// @generated\n" + consts(3000)})
        self.assertIn("No Rust file or new function needs attention.", self.report())


if __name__ == "__main__":
    unittest.main()
