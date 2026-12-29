"""Tests of lua_api.py: python3 -m unittest test_lua_api"""

import unittest

import lua_api

SOURCE = '''---@meta

---Where it goes.
---@alias MotePlace "up"|"down"
---@alias MoteMark "a"|"b"
---@alias MoteDraw fun(ctx: MoteCtx): MoteRow|nil

---@class MoteRow
---@field text string what it says
---@field label? string Same as `text`.

---@class MoteCtx
---@field width number

---@class MoteOnly
---@field mark? MoteMark

---Draw things. More of this.
---@class MoteUiApi
mote.ui = {}

---Show a row.
---@param row MoteRow
---@param place? MotePlace
---@return boolean shown
function mote.ui.show(row, place) end

---# mote.ui: look
---
---How it looks.

---Only during setup; raises later.
---@param draw MoteDraw
---@return nil
---@overload fun(draw: MoteDraw, only?: MoteOnly): nil
function mote.ui.register(draw) end
'''

OVERVIEW = "`mote.ui: look` and `mote.ui`"


def build(source=SOURCE, overview=OVERVIEW):
    pages, names = lua_api.pages(source, overview)
    return {title: text for title, _, text in pages}, [title for title, *_ in pages], names


class Reading(unittest.TestCase):
    def test_a_type_ends_where_its_description_starts(self):
        for text, kind, about in [
            ("string", "string", ""),
            ("string  what it is", "string", "what it is"),
            ("fun(a: X, b?: Y): Z|nil then", "fun(a: X, b?: Y): Z|nil", "then"),
            ("{ a: X, b?: Y } both", "{ a: X, b?: Y }", "both"),
            ('"a b"|"c" one', '"a b"|"c"', "one"),
            ("table<string, X[]> all", "table<string, X[]>", "all"),
        ]:
            self.assertEqual(lua_api.take_type(text), (kind, about))

    def test_what_a_function_returns_is_no_part_of_a_union(self):
        self.assertEqual(lua_api.union("a|(b|c)|nil"), ["a", "b", "c", "nil"])
        self.assertEqual(lua_api.union("fun(): a|b"), ["fun(): a|b"])
        self.assertEqual(lua_api.union("(fun(): a|b)|c"), ["fun(): a|b", "c"])

    def test_an_overload_may_take_a_function(self):
        listener = ("listener", "fun(x: X): nil", False)
        for end in ("", ": nil"):
            found = lua_api.overload(f'fun(event: "a", listener: fun(x: X): nil){end}')
            self.assertEqual(found, [("event", '"a"', False), listener])

    def refuses(self, old, new, words):
        self.assertIn(old, SOURCE)
        with self.assertRaisesRegex(SystemExit, words):
            build(SOURCE.replace(old, new))

    def test_nothing_goes_missing_without_a_word(self):
        self.refuses("row MoteRow", "row MoteRaw", "MoteRaw is used and not declared")
        self.refuses("Show a row.", "Show a `MoteRaw`.", "`MoteRaw` does not exist")
        self.refuses("Show a row.", "See `mote.ui.hide`.", "`mote.ui.hide` does not exist")
        self.refuses("---@meta", "---Alone.", "belongs to nothing")
        self.refuses("---@return boolean shown", "---@deprecated", "@deprecated")

    def test_the_overview_mentions_every_table(self):
        with self.assertRaisesRegex(SystemExit, "does not mention `mote.ui: look`"):
            build(overview="`mote.ui`")


class Writing(unittest.TestCase):
    def test_pages_follow_the_overview(self):
        self.assertEqual(build()[1], ["mote.ui: look", "mote.ui", "Types"])

    def test_a_type_stands_where_it_is_used(self):
        pages, _, names = build()
        # By one function, by several pages, and an alias without a comment.
        self.assertEqual(names["MotePlace"], "lua-api-mote-ui.md#moteplace")
        self.assertEqual(names["MoteOnly"], "lua-api-mote-ui-look.md#moteonly")
        self.assertEqual(names["MoteRow"], "lua-api-types.md#moterow")
        self.assertEqual(names["MoteDraw"], "lua-api-mote-ui-look.md#moteuiregister")
        self.assertIn("### `MotePlace`\n\nWhere it goes.", pages["mote.ui"])
        self.assertNotIn("## `MoteMark`", "".join(pages.values()))
        self.assertIn("<code>&quot;a&quot;</code> or <code>&quot;b&quot;</code>", pages["mote.ui: look"])

    def test_names_of_types_are_links(self):
        pages, _, _ = build()
        self.assertIn('<a href="lua-api-types.html#moterow">MoteRow</a>', pages["mote.ui"])
        self.assertIn('function(ctx: <a href="lua-api-mote-ui-look.html#motectx">MoteCtx</a>)', pages["mote.ui: look"])

    def test_a_function_shows_each_way_to_call_it(self):
        pages, _, _ = build()
        self.assertIn("```lua\nmote.ui.show(row, place?)\n```", pages["mote.ui"])
        self.assertIn("mote.ui.register(draw)\nmote.ui.register(draw, only?)", pages["mote.ui: look"])
        self.assertIn("lua-api.md#when-a-function-can-be-called", pages["mote.ui: look"])
        self.assertIn("**Returns** <code>boolean</code>\n", pages["mote.ui"])

    def test_another_name_for_a_field_is_no_row(self):
        types = build()[0]["Types"]
        self.assertIn("Other names that work: `label` for `text`.", types)
        self.assertNotIn("| `label", types)

    def test_only_the_reference_links_a_table(self):
        names = build()[2]
        text = "`mote.ui` and `mote.ui.show(row)`, [`mote.ui.show`](x.md)\n```lua\n`mote.ui.show`\n```"
        linked = text.replace("`mote.ui.show(row)`", "[`mote.ui.show(row)`](lua-api-mote-ui.md#moteuishow)")
        self.assertEqual(lua_api.link_names(text, names, tables=False), linked)


if __name__ == "__main__":
    unittest.main()
