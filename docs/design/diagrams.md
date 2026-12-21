# Architecture diagrams

**Design draft · 2026-12-20**

Review these three views alongside the [engineering specification](../engineering-spec.md).

1. **[Where does work happen?](diagrams/README.md#mote-core-components-draft)** Start with the eight components. The session owns the conversation. The loop runs each step.
2. **[What can an extension change?](diagrams/README.md#mote-replaceable-behavior-draft)** Follow the connections from the extension host. A plugin can replace the editor while the tool system continues to check calls.
3. **[When is an edit done?](diagrams/README.md#mote-a-turn-with-tool-use-draft)** Follow a README correction from the model’s edit request to a saved answer. Notice when the loop can use the result and when the session can announce completion.

The [architecture notes](architecture.md) explain each contract and link to examples for individual features.

## Preview and check

Run these commands from the repository root with Node.js 22.24 or newer.

```sh
npm ci
npm run diagrams
```

Open the local URL printed by LikeC4. Select a component to see its responsibilities, candidate libraries and open questions. The interactive viewer shows the turn as a sequence. In the [GitHub preview](diagrams/README.md), follow the numbered arrows.

```sh
npm run diagrams:check   # Validate the model and views
npm run diagrams:export  # Regenerate the GitHub preview
npm run diagrams:build   # Build the interactive site in dist/architecture
```

## Maintaining the model

Define components and relationships in [model.c4](diagrams/model.c4). Select what to show in [views.c4](diagrams/views.c4). Keep the three review questions above as the scope of the diagrams. Explain individual features and edge cases with short examples in the relevant component spec.

Update the [architecture](architecture.md) alongside the model. Run the check and export commands after changes. CI verifies that the generated preview is current. Never edit it by hand.

See the LikeC4 documentation for [views](https://likec4.dev/dsl/views/), [dynamic views](https://likec4.dev/dsl/views/dynamic/) and [CLI commands](https://likec4.dev/tooling/cli/).
