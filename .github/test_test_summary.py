"""Checks of the summary, on output as Cargo and Mote's Lua runner write it."""
import unittest

from test_summary import summary

OK = "test result: ok. 3 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 1.50s\n"
BAD = "test result: FAILED. 2 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 2.00s\n"


def running(source):
    return f"     Running {source} (target/debug/deps/x-1)\n"


def whole(**other):
    parts = {"lib": running("unittests src/lib.rs") + OK, "bin": running("unittests src/main.rs") + OK,
             "agent": running("tests/suites/agent.rs") + OK, "plugins": running("tests/suites/plugins.rs") + OK,
             "ui": running("tests/suites/ui.rs") + OK, "doc": "   Doc-tests mote\n" + OK}
    return "".join({**parts, **other}.values())


class Summary(unittest.TestCase):
    def test_a_clean_run(self):
        text, complete = summary(whole(), ["build=61", "tests=30"])
        self.assertTrue(complete)
        self.assertIn("| `tests/suites/ui.rs` | ok | 3 | 0 | 1 | 1.50 |", text)
        self.assertIn("| build | 61 |", text)
        self.assertNotIn("Failed\n", text.split("| Target |")[0])
        self.assertNotIn("### Failed", text)

    def test_a_failure_of_one_target_does_not_hide_the_others(self):
        log = whole(agent=running("tests/suites/agent.rs") + "test retry::waits ... FAILED\n" + BAD)
        text, complete = summary(log, [])
        self.assertTrue(complete)
        self.assertIn("cargo test --locked --test agent -- --exact retry::waits", text)
        self.assertIn("| `tests/suites/ui.rs` | ok |", text)

    def test_a_lua_failure_names_its_case(self):
        log = whole(plugins=running("tests/suites/plugins.rs")
                    + "test plugin_tests::every_plugins_own_tests_pass ... FAILED\n"
                    "2 of 9 cases failed:\n\nvim/keys: it's off\n    runtime error: a/b: c\n    stack traceback:\n\n"
                    "memory/fold/a: two\n    runtime error: no\nnote: run with `RUST_BACKTRACE=1`\n" + BAD)
        text, _ = summary(log, [])
        self.assertIn("""MOTE_LUA_TESTS='vim/keys: it'"'"'s off' cargo test --locked --test plugins plugin_tests""", text)
        self.assertIn("- memory/fold/a: two", text)
        self.assertNotIn("every_plugins", text)
        self.assertEqual(text.count("```sh"), 2)

    def test_a_run_that_stopped_early_is_not_complete(self):
        for log in ("", "error: could not compile\n", whole(ui=running("tests/suites/ui.rs"))):
            text, complete = summary(log, [])
            self.assertFalse(complete)
            self.assertIn("tests/suites/ui.rs", text.split("Without a result")[1])


if __name__ == "__main__":
    unittest.main()
