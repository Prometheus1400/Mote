# Does replacing a widget change its position?

**Pi reference check completed 2026-12-17 · Mote prototype pending**

Replace the goal widget under the same key after registering a working line and queued input. Compare the order of Pi’s above-editor children with the order returned by the local [composer layout helper](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/references/ui-layout.md#local-pi-extensions).

| Step | Pi container | After local layout |
| --- | --- | --- |
| Initial | Goal A / Working / Queued | Goal A / Working / Queued |
| Replace goal | Working / Queued / Goal B | Goal B / Working / Queued |

## Reproduce

From the dotfiles checkout’s `.pi/` directory at `bb4747e71d1082b91a309bd5cd9b698f41627407`. The recorded run used Node v26.11.1, Pi coding-agent and TUI 1.10.0, macOS 27.2.1 arm64. This calls the installed widget registration method on a minimal fixture and passes its children to the local helper. It skips the session, terminal and extension loader. It checks order across different roles only.

```sh
node --input-type=module <<'JS'
import { InteractiveMode } from "./node_modules/@earendil-works/pi-coding-agent/dist/modes/interactive/interactive-mode.js";
import { Container } from "@earendil-works/pi-tui";
import { layoutDock } from "./agent/extensions/composer-layout/dock-spacing.ts";
import { dockGoal, dockWorking, dockQueue } from "./agent/extensions/composer-layout/roles.ts";
const above = new Container();
const mode = Object.assign(Object.create(InteractiveMode.prototype), {
  ui: { requestRender() {} },
  extensionWidgetsAbove: new Map(), extensionWidgetsBelow: new Map(),
  widgetContainerAbove: above, widgetContainerBelow: new Container()
});
function put(key, role, text) {
  mode.setExtensionWidget(key, () => ({
    [role]: true, render: () => [text], invalidate() {}
  }));
}
function show() {
  const parts = above.children.map(child => child.render(80));
  const dock = layoutDock(above.children, parts, [], false);
  console.log("Pi:", parts.flat().filter(Boolean).join(" / "));
  console.log("Dock:", dock.flatMap(s => s.rows).filter(Boolean).join(" / "));
}
put("goal", dockGoal, "Goal A");
put("work", dockWorking, "Working");
put("queue", dockQueue, "Queued");
show();
put("goal", dockGoal, "Goal B");
show();
JS
```
