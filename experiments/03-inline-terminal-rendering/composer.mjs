// Run with the Pi installation and dotfiles checkout described in composer.md.
import assert from "node:assert/strict";
import { realpathSync } from "node:fs";
import { createRequire } from "node:module";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const modules = process.argv[2];
const plugin = process.argv[3];
if (!modules || !plugin) throw Error("Expected the Pi node_modules directory and pi-vim entry point");
const entry = name => realpathSync(join(modules, "@earendil-works", name, "dist", "index.js"));
const agent = entry("pi-coding-agent");
const tuiModule = entry("pi-tui");
const { CustomEditor } = await import(pathToFileURL(agent));
const { KeybindingsManager } = await import(new URL("./core/keybindings.js", pathToFileURL(agent)));
const { setKeybindings } = await import(pathToFileURL(tuiModule));
const { createJiti } = createRequire(agent)("jiti");
const loader = createJiti(agent, {
  fsCache: false,
  alias: { "@earendil-works/pi-coding-agent": agent, "@earendil-works/pi-tui": tuiModule },
});
const { ModalEditor } = await loader.import(realpathSync(plugin));
const keys = new KeybindingsManager();
setKeybindings(keys);
const tui = { requestRender() {}, terminal: { rows: 24, columns: 80 } };
const theme = { borderColor: s => s, selectList: new Proxy({}, { get: () => s => s }) };
const esc = "\x1b";

function editor(Editor) {
  const e = new Editor(tui, theme, keys);
  e.focused = true;
  e.setClipboardFn?.(() => {});
  e.setClipboardReadFn?.(async () => "");
  return e;
}

function check(text, steps, expectedSubmissions = []) {
  const e = editor(ModalEditor);
  const sent = [];
  e.onSubmit = value => sent.push(value);
  e.setText(text);
  e.handleInput(esc);
  e.handleInput("0");
  for (const [input, expected, mode = "normal"] of steps) {
    for (const key of input) e.handleInput(key);
    assert.equal(e.getText(), expected, input);
    assert.equal(e.getMode(), mode, input);
  }
  assert.deepEqual(sent, expectedSubmissions);
}

const words = "one two three four";
check(words, [["d", words], ["2w", "three four"], ["u", words]]);
check('run "old" now', [['f"lci"', 'run "" now', "insert"], ["new" + esc, 'run "new" now'], ["u", 'run "old" now']]);
check("one two three", [["dw", "two three"], [".", "three"], ["u", "two three"]]);
check("one two", [["ve", "one two", "visual"], ["d", " two"], ["u", "one two"]]);
check("one two", [["d\r", "one two"]]);
check("send me", [["\r", ""]], ["send me"]);
check("one two", [["d" + esc + "w", "one two"], ["iX" + esc, "one Xtwo"], ["u", "one two"]]);
const unicode = "e\u0301lan 🧑‍💻";
check(unicode, [["x", "lan 🧑‍💻"], ["u", unicode], ["$x", "e\u0301lan "], ["u", unicode]]);
console.log("8 editing cases passed");

// Observe popup behavior separately. Neither editor's Escape policy is a Mote requirement.
for (const Editor of [CustomEditor, ModalEditor]) {
  const e = editor(Editor);
  e.setAutocompleteProvider({
    async getSuggestions() {
      return { prefix: "/t", items: ["test", "time"].map(value => ({label: value, value})) };
    },
    applyCompletion() { throw Error("unexpected completion"); }
  });
  let callbacks = 0;
  e.onEscape = () => { callbacks++; };
  const visible = () => e.render(80).some(line => line.includes("test"));
  e.setText("/t");
  e.handleInput("\t");
  for (let i = 0; i < 100 && !e.isShowingAutocomplete(); i++) {
    await new Promise(resolve => setTimeout(resolve, 10));
  }
  assert.ok(visible());
  for (let press = 1; press <= 3; press++) {
    e.handleInput(esc);
    assert.equal(e.getText(), "/t");
    console.log(Editor.name, { press, mode: e.getMode?.(), suggestionsVisible: visible(), callbacks });
    if (callbacks) break;
  }
}
