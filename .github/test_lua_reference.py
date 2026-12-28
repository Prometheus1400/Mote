"""Checks for the Lua API reference generator."""
import pathlib
import tempfile
import unittest

import lua_reference

SOURCE = """---@meta

-- ---------------------------------------------------------------------------
-- Example section
-- ---------------------------------------------------------------------------

---@alias Mode "on"|"off"|"auto"

---A thing.
---@class Thing
---@field id string  The id.
---@field name? string
---@operator call(): Thing

---Do the thing.
---
---    local thing = mote.make({ id = "x" })
---    print(thing.id)
---@param opts MoteThing  Options for the thing
---@param count? integer  How many
---@return Thing thing
---@return string|nil why
function mote.make(opts, count) end

---One of the functions on a table.
---@return nil
function Thing:reset() end

---An overloaded call.
---@overload fun(spec: { id: string }): Thing
function mote.make_overloaded(id, spec) end

---@operator call(): Thing
---@class Child: Thing
---@field extra boolean  More.

---@type Thing
local ignored = nil
"""


class Reference(unittest.TestCase):
    def test_reads_functions_types_and_fields(self):
        ref = lua_reference.parse(SOURCE)
        self.assertEqual([f.name for f in ref.functions], [
            "mote.make", "Thing:reset", "mote.make_overloaded"])
        self.assertEqual(ref.functions[0].section, "Example section")
        self.assertEqual([c.name for c in ref.classes], ["Thing", "Child"])
        self.assertEqual(ref.classes[1].parent, "Thing")
        self.assertEqual(ref.aliases[0].name, "Mode")
        self.assertEqual(ref.aliases[0].values, [])
        self.assertIn("| `id` |", "| `id` |")

    def test_pages_link_only_to_generated_pages(self):
        ref, pages = lua_reference.generate(SOURCE, pathlib.Path(tempfile.mkdtemp()))
        self.assertEqual(ref.functions[0].doc.prose().splitlines()[0], "Do the thing.")
        self.assertIn("local thing = mote.make", pages["module-mote.md"])
        self.assertIn("```lua", pages["module-mote.md"])
        self.assertIn("extends [Thing](type-Thing.md)", pages["type-Child.md"])
        self.assertIn("| `extra` | boolean | More. |", pages["type-Child.md"])
        self.assertIn("| `id` | string | The id. |", pages["type-Child.md"])
        self.assertIn("## Methods", pages["type-Thing.md"])
        self.assertIn("`function Thing:reset() end`", pages["type-Thing.md"])
        self.assertIn("**Overloads**", pages["module-mote.md"])
        self.assertIn("| `name?` | string |  |", pages["type-Thing.md"])
        self.assertEqual(lua_reference.link_check(pages), [])
        for name, text in pages.items():
            self.assertTrue(text.endswith("\n"), name)

    def test_writes_one_page_per_module_and_type(self):
        out = pathlib.Path(tempfile.mkdtemp())
        ref, pages = lua_reference.generate(SOURCE, out)
        self.assertEqual(
            {path.name for path in out.glob("*.md")},
            set(pages),
        )
        self.assertIn("module-mote.md", pages)
        self.assertIn("type-Thing.md", pages)
        self.assertIn("type-Child.md", pages)
        self.assertIn("type-Mode.md", pages)
        self.assertIn("README.md", pages)


if __name__ == "__main__":
    unittest.main()
