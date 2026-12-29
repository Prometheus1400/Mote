# Architecture decisions

An archive of the choices made while Mote was first built. The files are kept unchanged, apart from broken links, so links to them still work. The [design docs](../README.md) describe how Mote works now and are where design choices and their alternatives belong today. No new records are added here.

A record kept the choice, the alternatives and the reason at the time. Some links point to documents that were later removed, at the commit where they last existed. Records before [0082](0082-lua54-extension-runtime.md) say Luau, which Lua 5.4 replaced.

| Record | Status |
| --- | --- |
| [0001. Maintain architecture diagrams with LikeC4](0001-use-likec4.md) | Superseded — LikeC4 removed by project-owner decision, 2026-12-23 |
| [0002. Separate context management from session storage](0002-separate-context-and-storage.md) | Accepted |
| [0003. Use linear, append-only session history with explicit forks](0003-linear-history-and-forks.md) | Accepted |
| [0004. Allow extensions to append namespaced session entries](0004-extension-history-entries.md) | Accepted |
| [0005. Keep queued follow-ups in memory](0005-queued-follow-ups.md) | Accepted |
| [0006. Deliver steering after the current tool batch](0006-steering-after-tool-batches.md) | Accepted |
| [0007. Separate step execution from turn completion](0007-session-turn-ownership.md) | Accepted |
| [0008. Let extensions observe, influence and implement](0008-extension-roles.md) | Accepted |
| [0009. Run direct tool calls sequentially and bundle Code Mode](0009-code-mode-and-sequential-calls.md) | Accepted |
| [0010. Let running tools call other tools](0010-nested-tool-calls.md) | Accepted |
| [0011. Give Code Mode one result and keep child calls inspectable](0011-code-mode-results.md) | Accepted |
| [0012. Make tools available inside and outside Code Mode by default](0012-tool-availability.md) | Accepted |
| [0013. Run each Code Mode call in a fresh JavaScript runtime inside Mote](0013-in-process-code-mode.md) | Accepted |
| [0014. Share one Luau VM and reload all extensions together](0014-shared-luau-runtime.md) | Accepted; language contract partially superseded by [0082](0082-lua54-extension-runtime.md) |
| [0015. Reload extensions only while idle](0015-idle-only-reload.md) | Accepted |
| [0016. Continue loading extensions and block sessions missing a required component](0016-extension-load-failures.md) | Accepted |
| [0017. Let Luau callbacks yield while waiting for Rust](0017-cooperative-luau-callbacks.md) | Accepted; language contract partially superseded by [0082](0082-lua54-extension-runtime.md) |
| [0018. Give Rust responsibility for turn cancellation](0018-rust-owned-cancellation.md) | Accepted |
| [0019. Leave native scrollback intact and open details in a separate viewer](0019-immutable-scrollback-and-transcript-viewer.md) | Partially superseded by [0081](0081-rebuildable-terminal-output.md); the viewer route is superseded by [0088](0088-in-place-expansion.md) |
| [0020. Keep tool groups live across model responses](0020-live-tool-groups.md) | Accepted |
| [0021. Combine built-in components with custom styled lines](0021-components-and-styled-lines.md) | Accepted |
| [0022. Scope UI actions to the focused component by default](0022-scoped-ui-actions.md) | Accepted |
| [0023. Prefer local shortcuts and disable ties](0023-shortcut-precedence.md) | Accepted |
| [0024. Let a Luau extension order a widget area](0024-widget-ordering.md) | Accepted |
| [0025. Show working status and queued input as ordinary widgets](0025-working-and-queue-widgets.md) | Accepted |
| [0026. Replace editing behavior over a shared Rust draft](0026-composer-editing-behavior.md) | Accepted |
| [0027. Support custom events and exported functions](0027-extension-communication.md) | Accepted |
| [0028. Keep extension communication local to one session](0028-session-local-communication.md) | Accepted |
| [0029. Queue custom events until the publisher yields or returns](0029-queued-custom-events.md) | Accepted |
| [0030. Let the extension host discover providers by capability](0030-host-managed-provider-discovery.md) | Accepted |
| [0031. Let one extension order autocomplete suggestions](0031-autocomplete-ranking.md) | Accepted |
| [0032. Give outstanding work a short grace period on cancellation](0032-cancellation-grace-period.md) | Accepted |
| [0033. Make the MCP client a native tool source](0033-native-mcp-client.md) | Accepted |
| [0034. Run one Tokio task per open session](0034-session-task.md) | Accepted |
| [0035. Confirm the save before normal turn completion](0035-confirm-save-before-completion.md) | Accepted |
| [0036. Wait for the whole model response before dispatching tools](0036-whole-response-before-dispatch.md) | Accepted |
| [0037. Retry transient model failures automatically](0037-bounded-model-retries.md) | Accepted |
| [0038. Keep every nested tool call inspectable](0038-nested-tool-visibility.md) | Accepted |
| [0039. Keep Code Mode availability throughout a script’s calls](0039-inherit-code-mode-availability.md) | Accepted |
| [0040. Use init.luau for user configuration](0040-luau-configuration.md) | Accepted; filename and language contract partially superseded by [0082](0082-lua54-extension-runtime.md) |
| [0041. Give init.luau the full public extension API](0041-inline-extensions.md) | Accepted |
| [0042. Select one replacement automatically and resolve conflicts explicitly](0042-select-replacements.md) | Accepted |
| [0043. Store bundled summaries in history and keep context strategies independent](0043-bundled-context-summaries.md) | Accepted |
| [0044. Bundle automatic and manual compaction in Luau](0044-bundled-compaction.md) | Accepted |
| [0045. Use plain JSONL for the bundled session store](0045-bundled-jsonl-store.md) | Superseded as default by 0083; JSONL retained |
| [0046. Capture session state and subscribe to updates together](0046-frontend-snapshot-and-subscription.md) | Accepted |
| [0047. Print stable Markdown blocks as the reply streams](0047-streaming-markdown.md) | Accepted |
| [0048. Reuse unchanged live views](0048-reuse-live-views.md) | Accepted |
| [0049. Keep widget state in Luau and return declarative views](0049-declarative-extension-views.md) | Accepted |
| [0050. Let the selected editor handle autocomplete keys](0050-composer-menu-input.md) | Accepted |
| [0051. Treat Interrupt as an ordinary global action](0051-interrupt-shortcut.md) | Accepted |
| [0052. Route direct input between local and global shortcuts](0052-input-precedence.md) | Accepted |
| [0053. Combine independent completion checks into one continuation request](0053-independent-completion-checks.md) | Accepted |
| [0054. Let extensions decide when to stop requesting work](0054-extension-stopping-rules.md) | Accepted |
| [0055. Report completion check errors and keep other feedback](0055-completion-check-errors.md) | Accepted |
| [0056. Apply user configuration on top of bundled defaults](0056-bundled-defaults.md) | Accepted |
| [0057. Embed bundled Luau source in release binaries](0057-embedded-luau-defaults.md) | Accepted; language and file contracts partially superseded by [0082](0082-lua54-extension-runtime.md) |
| [0058. Bundle five replaceable coding tools](0058-bundled-coding-tools.md) | Superseded by [0070](0070-native-tool-defaults.md) |
| [0059. Configure the prompt builder independently of the context manager](0059-independent-prompt-builder.md) | Accepted |
| [0060. Let extensions contribute instructions to the prompt builder](0060-prompt-contributions.md) | Accepted |
| [0061. Discover project instructions and skills in separate Luau extensions](0061-project-guidance.md) | Accepted |
| [0062. Discover guidance once per session and read skills on demand](0062-guidance-defaults.md) | Accepted |
| [0063. Run tools with full access by default](0063-full-tool-access.md) | Accepted |
| [0064. Let Luau extensions request a model response directly](0064-direct-model-requests.md) | Accepted |
| [0065. Support API keys and subscription sign-in in Rust](0065-provider-authentication.md) | Accepted |
| [0066. Use a dedicated OpenAI Responses adapter](0066-openai-responses-adapter.md) | Accepted |
| [0067. Require an explicit switch to API billing](0067-explicit-billing-switch.md) | Accepted |
| [0068. Share one command registry across frontends](0068-shared-command-registry.md) | Accepted |
| [0069. Apply existing replacement rules to command names](0069-command-replacements.md) | Accepted |
| [0070. Implement the five default tools in Rust](0070-native-tool-defaults.md) | Accepted |
| [0071. Resolve plugin specifications before setup](0071-plugin-specs.md) | Accepted |
| [0072. Run one active session per process](0072-session-extension-lifetime.md) | Accepted |
| [0073. Filter all tool sources and finish Code Mode children](0073-tool-exposure-and-children.md) | Accepted |
| [0074. Let the selected store own discovery and recovery](0074-session-storage.md) | Accepted |
| [0075. Confirm terminal history and pause cancelled work](0075-turn-boundaries.md) | Accepted |
| [0076. Set defaults for implementation](0076-implementation-defaults.md) | Delegated defaults |
| [0077. Mix history references and new messages in model input](0077-context-input.md) | Accepted |
| [0078. Rust calculates the request budget](0078-request-budget.md) | Accepted |
| [0079. Collect prompt contributions once per agent step](0079-prompt-timing.md) | Accepted |
| [0080. Keep unit and integration tests independent of live models](0080-offline-model-tests.md) | Accepted |
| [0081. Rebuild native terminal output from transcript source](0081-rebuildable-terminal-output.md) | Accepted |
| [0082. Use Lua 5.4 with native modules for extensions](0082-lua54-extension-runtime.md) | Accepted |
| [0083. Bundle SQLite as the default session store](0083-bundled-sqlite-session-store.md) | Accepted |
| [0084. Keep conversation model selection host-owned](0084-host-owned-model-selection.md) | Accepted |
| [0085. Make reasoning effort confirmed session state](0085-first-class-effort.md) | Accepted |
| [0086. Keep required components in bundled and move first-party plugins to plugins](0086-required-components-and-plugins.md) | Accepted; partly supersedes [0025](0025-working-and-queue-widgets.md), [0056](0056-bundled-defaults.md) and [0057](0057-embedded-luau-defaults.md) |
| [0087. Add newline keys, line editing and an external editor](0087-composer-editor-and-newline.md) | Accepted |
| [0088. Expand tool output in place instead of in an alternate-screen viewer](0088-in-place-expansion.md) | Accepted; viewer removed; supersedes the viewer route in [0019](0019-immutable-scrollback-and-transcript-viewer.md) and [0081](0081-rebuildable-terminal-output.md) |
| [0089. Draw a minimal native look and route notices through one path](0089-minimal-native-look-and-notices.md) | Accepted; the native look draws no activity row or footer; the status row is replaced by notices; [0101](0101-retry-with-backoff.md) adds one live row while waiting to retry |
| [0090. Swap a plugin's look at runtime and give plugins a small settings store](0090-runtime-looks-and-plugin-settings.md) | Accepted; adds `mote.ui.set_look` and `mote.settings` |
| [0091. Let extensions label model input and filter reply text](0091-reply-filters-and-prefixes.md) | Accepted |
| [0092. Retry a provider overflow once with a smaller request](0092-overflow-retry.md) | Accepted |
| [0093. Give composer editors turn, draft, row and presentation facts](0093-editor-contract.md) | Accepted |
| [0094. Bound the native file, shell and Code Mode tools](0094-native-tool-limits.md) | Accepted |
| [0095. Contain MCP server failures](0095-mcp-failures.md) | Accepted; partly superseded by [0122](0122-background-mcp-connections.md) |
| [0096. Lock a JSONL session while saving](0096-jsonl-append-lock.md) | Accepted |
| [0097. Give undelivered messages back to the user](0097-undelivered-input.md) | Accepted |
| [0098. Install plugins from git with a built-in manager](0098-git-plugin-manager.md) | Accepted; partly supersedes [0057](0057-embedded-luau-defaults.md), [0071](0071-plugin-specs.md) and [0086](0086-required-components-and-plugins.md) |
| [0099. Configure compatible endpoints in a file the user owns](0099-configured-endpoints.md) | Accepted |
| [0100. Require a connected model](0100-require-a-connected-model.md) | Accepted |
| [0101. Retry model failures with backoff, and show the wait](0101-retry-with-backoff.md) | Accepted |
| [0102. Read earlier prompts from saved sessions](0102-prompt-history-from-sessions.md) | Accepted |
| [0103. Save a rewound session with its first record](0103-rewind-saves-on-first-record.md) | Accepted |
| [0105. Follow the shell for Ctrl+W and redo with Alt](0105-editing-key-choices.md) | Accepted |
| [0106. Mention files by path, found by an index of Mote's own](0106-file-mentions.md) | Accepted |
| [0107. Say once that the context is filling up](0107-context-notice.md) | Accepted; adds one notice to [0089](0089-minimal-native-look-and-notices.md) |
| [0109. Run `!` commands for the user and save them as extension entries](0109-shell-mode.md) | Accepted |
| [0110. Size each model from a shipped list, with a default cap](0110-model-context-sizes.md) | Accepted; lets built-in names into the file of [0099](0099-configured-endpoints.md) |
| [0111. Let the model read images from files](0111-images-are-read-from-files.md) | Accepted |
| [0112. Do not migrate old model choices](0112-no-model-choice-migration.md) | Accepted; replaces the migration in [0084](0084-host-owned-model-selection.md) |
| [0113. Treat Mote's own rows as widgets](0113-one-widget-model.md) | Accepted; completes [0025](0025-working-and-queue-widgets.md) |
| [0114. Share one default session store across working directories](0114-central-session-storage.md) | Accepted; changes the default location in [0083](0083-bundled-sqlite-session-store.md) and [0102](0102-prompt-history-from-sessions.md) |
| [0115. Name the parts of the system prompt, and let whoever starts a session say who the agent is](0115-system-prompt-parts.md) | Accepted |
| [0116. Plugins follow the newest release that fits](0116-plugins-follow-releases.md) | Accepted; partly supersedes [0098](0098-git-plugin-manager.md) |
| [0117. Look for a new release once a day](0117-daily-release-check.md) | Accepted |
| [0118. Read MCP servers from files, and approve a project's](0118-mcp-config-files.md) | Accepted |
| [0119. Use the terminal's own cursor](0119-terminal-cursor.md) | Accepted; partly supersedes [0093](0093-editor-contract.md) |
| [0120. Refuse to fork or reload while messages are queued](0120-refuse-fork-and-reload-with-a-queue.md) | Accepted; settles a point that [0005](0005-queued-follow-ups.md) left open |
| [0121. Get a configured endpoint's key from a command](0121-key-commands.md) | Accepted |
| [0122. Connect MCP servers behind the terminal](0122-background-mcp-connections.md) | Accepted; partly supersedes [0095](0095-mcp-failures.md) |

Add one numbered file per settled architectural choice, for example `0001-vm-ownership.md`. Record the date, decision, rationale, alternatives, consequences, and links to research or experiments. Name who made the decision when recording an agreement.

Use this compact structure:

```markdown
# NNNN. Decision title

Status: Accepted
Date: YYYY-MM-DD
Decision maker(s): ...

## Context

The problem and evidence, with links to the investigation and proposal.

## Decision

The chosen approach and why it won over the alternatives.

## Consequences

Benefits, costs, limitations, and how the decision will be checked.
```

Keep alternatives under discussion in the design documents. When a settled choice changes, add a new record and mark the old one superseded with a link to its replacement. Add accepted records to an index here and update the architecture to match.
