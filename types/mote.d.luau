-- Static type definitions for the `mote` global injected by the host
-- (see `make_env` / `make_mote_table` in src/extensions/host.rs, and
-- `context::install_api` in src/context.rs, which adds `mote.context`).
--
-- This file is for luau-lsp only: `declare` creates no runtime value,
-- and Mote never loads it. Keep it in sync with the Rust API table;
-- the bundled extensions (bundled/) are the usage reference.
--
-- Registration (read at server startup): Zed uses `.zed/settings.json`
-- in this repo (`lsp.luau-lsp.settings.definitions`); VS Code uses
-- `luau-lsp.types.definitionFiles`; the CLI uses `--definitions:@mote=<path>`.
--
-- Many host callbacks cross the boundary dynamically (JSON-shaped
-- values, opaque option tables), so their payloads are typed `any`
-- where the Rust side imposes no single Luau shape.

export type MoteToolSpec = {
	name: string,
	execute: (args: any) -> any,
	schema: any?,
	availability: string?,
}

export type MoteViewSpec = {
	id: string,
	area: string?,
	focusable: boolean?,
	render: (ctx: any) -> any,
}

export type MoteViewOpts = {
	area: string?,
	focusable: boolean?,
}

export type MoteActionSpec = {
	name: string,
	handler: (ctx: any) -> any,
	view: string?,
	scope: string?,
	shortcut: string?,
	priority: number?,
}

export type MoteCommandSpec = {
	name: string,
	handler: (ctx: any) -> any,
	description: string?,
	target: string?,
	required_args: number?,
	min_args: number?,
	completions: { string } | (any) -> any,
}

export type MoteContextSpec = {
	select: ((ctx: any) -> any)?,
	compact: ((ctx: any) -> any)?,
}

export type MoteStoreSpec = {
	list: ((any) -> any)?,
	create: ((any) -> any)?,
	open: ((any) -> any)?,
	read: ((any) -> any)?,
	fork: ((any) -> any)?,
	append: ((any) -> any)?,
}

export type MoteEditorSpec = {
	input: (ctx: any) -> any,
}

export type MoteContextApi = {
	discover: (root: string?) -> any,
	project_dirs: (root: string?) -> { string },
	list_skills: (dir: string) -> any,
	home: () -> string?,
	read_text: (path: string) -> any,
	cwd: () -> string,
}

export type MoteHistoryApi = {
	bound: () -> number,
	read: (first: number, last: number) -> any,
	latest: (owner: string, key: string) -> any,
}

export type MoteToolsApi = {
	definitions: () -> { any },
	call: (name: string, args: any?) -> any,
}

export type MoteModelApi = {
	request: (request: { input: any?, tools: any?, [string]: any }) -> any,
}

export type MoteStoreIoApi = {
	list: (path: string) -> { any },
	open: (path: string) -> number,
	create_exclusive: (path: string) -> number,
	read_at: (handle: number, offset: number, len: number) -> string,
	append: (handle: number, bytes: string) -> boolean,
	sync: (handle: number) -> number,
	len: (handle: number) -> number,
	close: (handle: number) -> boolean,
}

export type MoteJsonApi = {
	encode: (value: any) -> string,
	decode: (text: string) -> any,
}

export type Mote = {
	-- Events
	on: (event: string, handler: (payload: any) -> ()) -> (),
	subscribe: (event: string, handler: (payload: any) -> ()) -> (),
	emit: (event: string, payload: any?) -> (),
	publish: (event: string, payload: any?) -> (),

	-- Exports and checks
	provide: (name: string, value: { [string]: any } | ((any) -> any)) -> (),
	get: (owner: string, name: string) -> any,
	exports: () -> { [string]: { [string]: any } },
	owners: () -> { string },
	use: (role: string, owner: string) -> (),
	check: (source: string, func: (ctx: any) -> any) -> (),
	register_check: (source: string, func: (ctx: any) -> any) -> (),
	completion_check: (source: string, func: (ctx: any) -> any) -> (),
	check_tool: (tool: string, func: (ctx: any) -> any) -> (),
	tool_check: (tool: string, func: (ctx: any) -> any) -> (),
	tool_filter: (func: (ctx: any) -> any) -> (),

	-- Registrations (load-time, transactional until commit)
	register_tool: ((name: string, execute: (args: any) -> any) -> ())
		& ((name: string, execute: (args: any) -> any, schema: any) -> ())
		& ((spec: MoteToolSpec) -> ()),
	register_command: ((name: string, handler: (ctx: any) -> any) -> ())
		& ((name: string, handler: (ctx: any) -> any, opts: any) -> ())
		& ((spec: MoteCommandSpec) -> ()),
	registerCommand: ((name: string, handler: (ctx: any) -> any) -> ())
		& ((name: string, handler: (ctx: any) -> any, opts: any) -> ())
		& ((spec: MoteCommandSpec) -> ()),
	register_context: (spec: MoteContextSpec) -> (),
	register_store: (spec: MoteStoreSpec) -> (),
	register_prompt: (build: (ctx: any) -> any) -> (),
	contribute: (func: (ctx: any) -> any) -> (),
	register_view: ((id: string, render: (ctx: any) -> any) -> ())
		& ((id: string, opts: MoteViewOpts, render: (ctx: any) -> any) -> ())
		& ((spec: MoteViewSpec) -> ())
		& ((spec: MoteViewSpec, render: (ctx: any) -> any) -> ()),
	register_action: ((name: string, handler: (ctx: any) -> any) -> ())
		& ((name: string, handler: (ctx: any) -> any, opts: any) -> ())
		& ((spec: MoteActionSpec) -> ()),
	register_editor: ((input: (ctx: any) -> any) -> ()) & ((spec: MoteEditorSpec) -> ()),
	register_composer_editor: ((input: (ctx: any) -> any) -> ()) & ((spec: MoteEditorSpec) -> ()),
	register_autocomplete_contributor: (source: string, func: (ctx: any) -> any) -> (),
	autocomplete_contributor: (source: string, func: (ctx: any) -> any) -> (),
	contribute_autocomplete: (source: string, func: (ctx: any) -> any) -> (),
	register_autocomplete_filter: (func: (ctx: any) -> any) -> (),
	autocomplete_filter: (func: (ctx: any) -> any) -> (),
	register_autocomplete_ranker: (func: (ctx: any) -> any) -> (),
	set_autocomplete_ranker: (func: (ctx: any) -> any) -> (),
	autocomplete_ranker: (func: (ctx: any) -> any) -> (),
	request_refresh: (view_id: string) -> (),

	-- Synchronous services (available inside callbacks)
	estimate: (text: string) -> number,
	record_extension: (kind: string, payload: any) -> number,
	history: MoteHistoryApi,
	tools: MoteToolsApi,
	model: MoteModelApi,
	store: { io: MoteStoreIoApi },
	json: MoteJsonApi,
	array: () -> { any },
	null: any,
	context: MoteContextApi,
}

-- Sibling of `mote` in the per-plugin environment (see `make_env`).
declare lua: { null: any }

declare mote: Mote
