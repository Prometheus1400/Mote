---@meta

-- Mote Lua 5.4 extension API. These declarations describe the public API
-- injected into trusted extensions; they are not an implementation.

-- ---------------------------------------------------------------------------
-- Shared vocabulary
-- ---------------------------------------------------------------------------

---@alias MoteAvailability "everywhere"|"code_mode_only"|"outside_code_mode_only"
---`message` is a plugin's message to the agent; `thinking` is readable provider reasoning.
---@alias MoteRole "user"|"assistant"|"message"|"thinking"
---@alias MoteActionScope "local"|"global"
---@alias MoteTextAlignment "left"|"center"|"right"
---@alias MoteOutcomeStatus "succeeded"|"rejected"|"failed"|"cancelled"|"unresolved"
---@alias MoteToolStatus "running"|"success"|"error"|"interrupted"|"unresolved"
---@alias MoteToolKind "read"|"edit"|"write"|"shell"|"codemode"|"mcp"|"generic"
---@alias MoteUiNodeType "blank"|"empty"

---The name of a colour. A theme says what it looks like, so use the name that says
---what your text is, not the one that looks right in your theme.
---@alias MoteSemanticToken
---| "text.primary"
---| "text.secondary"
---| "text.muted"
---| "accent"
---| "success"
---| "warning"
---| "error"
---| "composer.border"
---| "composer.prompt"
---| "composer.placeholder"
---| "message.user"
---| "message.userBackground"
---| "message.assistant"
---| "message.thinking"
---| "tool.name"
---| "tool.argument"
---| "tool.running"
---| "tool.success"
---| "tool.error"
---| "tool.read"
---| "tool.shell"
---| "tool.edit"
---| "tool.write"
---| "tool.codemode"
---| "tool.pendingBackground"
---| "tool.successBackground"
---| "tool.errorBackground"
---| "diff.added"
---| "diff.removed"
---| "diff.addedBackground"
---| "diff.removedBackground"
---| "diff.addedEmphasis"
---| "diff.removedEmphasis"
---| "markdown.heading"
---| "markdown.link"
---| "markdown.code"
---| "markdown.inlineCode"
---| "syntax.keyword"
---| "syntax.string"
---| "syntax.comment"
---| "syntax.function"
---| "syntax.type"

---How text is set. What is left out is off.
---@class MoteTextAttributes
---@field bold? boolean
---@field dim? boolean
---@field italic? boolean
---@field underline? boolean

---@class MotePadding
---@field top? number empty rows above
---@field right? number empty columns
---@field bottom? number empty rows below
---@field left? number empty columns

---The JSON value `null`, which a Lua table cannot hold as `nil`. It is what
---`mote.null` and `lua.null` are, and what `mote.json.decode` gives for it.
---@class MoteNull
---@operator call(): MoteNull

---A table with text keys.
---@alias MoteJsonObject table<string, MoteJsonValue>
---@alias MoteJsonArray MoteJsonValue[]

---Anything that JSON can hold.
---@alias MoteJsonValue boolean|number|string|MoteNull|MoteJsonArray|MoteJsonObject

-- ---------------------------------------------------------------------------
-- Core data records
-- ---------------------------------------------------------------------------

---A tool as the model is told about it.
---@class MoteDefinition
---@field name string what the model calls it by
---@field description? string what the model reads about it
---@field schema string the JSON Schema of its arguments, as text
---@field availability? MoteAvailability from where the model can call it

---A tool call as the model wrote it.
---@class MoteCall
---@field id string of the call
---@field name string of the tool
---@field args string the arguments, as JSON text

---Token counts of one reply, as its provider sent them. `input_tokens` is the
---whole prompt, cached tokens included; `output_tokens` the whole reply,
---reasoning included. `cached_tokens` and `reasoning_tokens` are parts of those.
---@class MoteUsage
---@field input_tokens? number
---@field output_tokens? number
---@field total_tokens? number
---@field reasoning_tokens? number
---@field cached_tokens? number

---@class MoteProviderMetadata
---@field provider string
---@field model string
---@field connection string
---@field response_id? string

---@class MoteSource
---@field url string
---@field title string may be empty

---@class MoteReplyEffort
---@field requested string `default` or a level
---@field effective? string Level the request was sent with; nil for the provider default.

---What a model answered.
---@class MoteReplyData
---@field text string the answer
---@field thinking? string Readable provider thinking, if supplied. Saved separately from the answer and not added to model input.
---@field sources? MoteSource[] the web pages the text cites, after a search
---@field calls MoteCall[] the tools it asks for
---@field effort? MoteReplyEffort how hard it was asked to think
---@field usage? MoteUsage the tokens it took
---@field metadata? MoteProviderMetadata who answered

---An image `read` returned. The bytes stay with the session store.
---@class MoteImage
---@field sha256 string
---@field media_type string
---@field width integer
---@field height integer
---@field bytes integer

---How a tool call ended.
---@class MoteOutcomeData
---@field id string of the call
---@field status MoteOutcomeStatus `rejected` by a check; `unresolved` when nobody can say whether it took effect
---@field content string what the model reads
---@field images? MoteImage[] Shown to the model with `content`. A tool that wraps `read` passes them on by returning the outcome

---@class MoteChildCallRecord
---@field id string
---@field name string
---@field parent string
---@field status MoteOutcomeStatus

---What the user wrote, or a plugin in their place.
---@class MoteUserEntry
---@field kind "user"
---@field text string the prompt
---@field chips? MoteChip[] the parts of the user's text that are shown as chips
---@field from? string  the plugin that wrote it with `mote.agent.send`; absent when the user did
---@field display? MoteAgentMessageDisplay  how the transcript shows a plugin's message

---A part of a user's text that stays a chip where the message is shown:
---`text:sub(at + 1, at + len)` is what it stands for.
---@class MoteChip
---@field at integer its first byte, counted from 0
---@field len integer its length in bytes
---@field label string what is shown, such as `[Image #1]`

---A reply of the model.
---@class MoteAssistantEntry
---@field kind "assistant"
---@field reply MoteReplyData what the model answered

---The result of a tool call.
---@class MoteToolEntry
---@field kind "tool"
---@field outcome MoteOutcomeData how the call ended
---@field children? MoteChildCallRecord[] the calls it made itself

---What a plugin recorded.
---
---One that belongs to `mote.shell`, with the kind `command`, is a command the
---user ran with `!`. Its payload is `{ command, status, output }`. Unlike the
---others it reaches the model, as a message of the user.
---@class MoteExtensionEntry
---@field kind "extension"
---@field owner string the plugin
---@field entry_kind string the `kind` it gave to `mote.history.record_extension`
---@field payload MoteJsonValue its data

---@alias MoteEntryData MoteUserEntry|MoteAssistantEntry|MoteToolEntry|MoteExtensionEntry

---One thing that happened in a session.
---@class MoteRecordData
---@field pos number its place in the history, from 1
---@field entry MoteEntryData what happened

---@class MotePageData
---@field records MoteRecordData[]
---@field next? number|nil

---Something you tell the model, as the system prompt does.
---@class MoteInstructionMessage
---@field kind "instruction"
---@field text string what the model is told

---A message of a conversation, in the form that the history has.
---@class MoteConversationMessage
---@field kind "conversation"
---@field entry MoteEntryData what was said

---@alias MoteMessageData MoteInstructionMessage|MoteConversationMessage

---A part of the history, sent as it is.
---@class MoteHistoryItem
---@field kind "history"
---@field first number the first position
---@field last number the last position, which is sent too
---@field prefix? string Request-only text placed before a single entry's own text.

---A message that only this request has.
---@class MoteNewItem
---@field kind "new"
---@field message MoteMessageData what it says

---@alias MoteItemData MoteHistoryItem|MoteNewItem

---@class MoteSummaryDraft
---@field owner string your plugin
---@field covered_through number the last position it sums up
---@field payload MoteJsonValue the summary, in a form of your own

---@class MoteLineage
---@field parent? string
---@field forked_through? number

---What a store knows about a session without opening it.
---@class MoteSessionDescriptor
---@field id string unique in the store
---@field directory string the folder it belongs to
---@field lineage MoteLineage where it was forked from
---@field confirmed number the last position that is saved
---@field title? string The newest `/name`. When `list` leaves out `preview`, Mote reads both from the history.
---@field preview? string The start of the first prompt.
---@field created_at? integer Unix milliseconds. `mote --continue` needs a store that records times.
---@field updated_at? integer Unix milliseconds of the last saved record.

---@class MoteOpenedSession
---@field descriptor MoteSessionDescriptor

---@class MoteForkRequest
---@field parent string
---@field through number
---@field directory_override? string
---@field id? string Use this id for the fork. `/rewind` chooses it before the fork is saved.

---@class MoteStoreFile
---@field name string of the file
---@field len number in bytes

---@class MoteForkUserMetadata
---@field kind "user"

---@class MoteForkAssistantMetadata
---@field kind "assistant"
---@field calls string[]

---@class MoteForkToolMetadata
---@field kind "tool"
---@field outcome_id? string

---@class MoteForkExtensionMetadata
---@field kind "extension"

---@alias MoteForkMetadata MoteForkUserMetadata|MoteForkAssistantMetadata|MoteForkToolMetadata|MoteForkExtensionMetadata

---@class MoteModelLimits
---@field window number tokens it can take in all
---@field reserve number of those, kept free for the answer
---@field framing number of those, kept free for what a provider adds around messages

---@class MoteModelInfo
---@field model string its id
---@field connection string the name of the connection
---@field limits MoteModelLimits how much it takes

---@class MoteModelRequest
---@field model? string `connection:model-id` asks that connection, with its own sign-in. A name without a connection is looked up on the conversation's. Omitted asks the conversation's model
---@field effort? string Explicit level (`default` or a level); an unsupported level raises an error. Omitted inherits the session choice for the active model and never changes it.
---@field input? MoteMessageData[] what it reads: instructions, and messages of a conversation
---@field tools? MoteDefinition[] tools it may ask for. Mote does not run them: look at `calls` in the reply
---@field web_search? boolean let the provider search the web while it answers. Raises an error with a connection that cannot (Chat Completions and OpenCode Go)

-- ---------------------------------------------------------------------------
-- Context, prompt, and store callbacks
-- ---------------------------------------------------------------------------

---A skill: a folder with instructions that the model reads when it needs them.
---@class MoteContextSkill
---@field name string as its file says
---@field description string what it is for
---@field path string of its `SKILL.md`

---What a context manager knows about the next request.
---@class MoteContextSelectContext
---@field session_id string the open session
---@field generation number goes up with every reload
---@field owner string your plugin
---@field through number the last position you may read and send
---@field guidance string the system prompt. Send it, or the model gets none
---@field remaining_tokens number how much what you return may take
---@field overflow boolean The provider rejected this step's last request as too long.
---@field tools MoteDefinition[] what the model is offered. Mote has counted them
---@field model MoteModelInfo|nil who gets the request

---What a context manager knows when it should make room.
---@class MoteContextCompactContext
---@field session_id string the open session
---@field generation number goes up with every reload
---@field owner string your plugin
---@field through number the last position you may read
---@field remaining_tokens number the budget of a request
---@field model MoteModelInfo|nil the model of the conversation

---@class MoteContextSpec
---@field select? fun(ctx: MoteContextSelectContext): MoteItemData[] returns what the next request holds, in order
---@field compact? fun(ctx: MoteContextCompactContext): MoteSummaryDraft|nil called for `/compact`. Returns a summary for Mote to save, or nil

---The functions of a session store.
---@class MoteStoreSpec
---@field ready? fun() raises if the store cannot be used. Mote calls it at launch so that such a store fails there. Without it, Mote calls `list` instead, which takes longer the more sessions there are
---@field list? fun(): MoteSessionDescriptor[] every session
---@field create? fun(id: string, directory: string): MoteSessionDescriptor Raises if the ID is taken. Usually called just before the first `append`, followed by `open`.
---@field open? fun(id: string): MoteOpenedSession a session that exists
---@field read? fun(id: string, first: number, last: number): MotePageData the records from `first` to `last`. A page may hold fewer, and say where to go on in `next`
---@field fork? fun(request: MoteForkRequest, boundary_checked: boolean?): MoteSessionDescriptor Raises if the requested ID is taken. After `/rewind`, called just before the first `append` to the fork, followed by `open`.
---@field latest? fun(id: string, through: number, owner: string, key: string): MoteRecordData|nil Newest extension with this top-level payload key through the given position.
---@field fork_metadata? fun(parent: string, through: number): MoteForkMetadata[] what `mote.store.fork_check` needs to know about each record
---@field append? fun(record: MoteRecordData): number saves one record, and returns the last position that is safe on disk

---What is known about the step that needs the prompt.
---@class MotePromptContext
---@field session_id string the open session
---@field generation number goes up with every reload
---@field through number the last position of the history
---@field identity string|nil  who the agent is, if whoever started the session said so
---@field directory string|nil the folder of the session
---@field home string|nil the home folder of the user
---@field tools MoteDefinition[] what the model is offered in this step
---@field model MoteModelInfo|nil who gets the prompt

---@class MotePromptContribution
---@field owner string the plugin
---@field section string|nil the heading it asked for
---@field text string what it adds

---@class MotePromptBuildContext : MotePromptContext
---@field contributions MotePromptContribution[] what plugins added, in the order in which they registered

---@class MotePromptResult
---@field text? string
---@field guidance? string

---@alias MotePromptCallback fun(ctx: MotePromptContext): string|MotePromptResult|nil
---@alias MotePromptBuildCallback fun(ctx: MotePromptBuildContext): string|MotePromptResult|nil

-- ---------------------------------------------------------------------------
-- Tools and commands
-- ---------------------------------------------------------------------------

---@class MoteCallContext
---@field call_id string of the call
---@field generation number goes up with every reload
---@field parent string|nil the call that made this one, such as one of Code Mode

---One call of your tool.
---@class MoteToolExecutionContext
---@field id string of this call
---@field name string of the tool
---@field args table<string, any> what the model sent, as your schema describes it. If that was not JSON, its text
---@field context MoteCallContext where the call belongs

---@alias MoteToolHandler fun(call: MoteToolExecutionContext): MoteOutcomeData|MoteJsonValue|nil

---@class MoteToolDetailResult
---@field content string

---@class MoteToolDetailDiffRow
---@field number number
---@field sign string
---@field text string

---@class MoteToolDetailInput
---@field path? string|nil
---@field offset? number|nil
---@field limit? number|nil
---@field diff? MoteToolDetailDiffRow[]
---@field content? string|nil
---@field command? string|nil
---@field code? string|nil
---@field server? string
---@field tool? string
---@field arguments? MoteJsonValue

---@class MoteToolDetailChild
---@field call_id string
---@field name string
---@field parent string
---@field kind MoteToolKind
---@field status MoteToolStatus

---@class MoteToolDetailContext
---@field name string
---@field call_id string
---@field kind MoteToolKind
---@field status MoteToolStatus
---@field width number
---@field raw_args string
---@field args table<string, any>
---@field input MoteToolDetailInput
---@field result? MoteToolDetailResult
---@field children MoteToolDetailChild[]

---@alias MoteToolDetailRenderer fun(ctx: MoteToolDetailContext): MoteUiReturn

---@alias MoteToolDisplayKind "read"|"edit"|"write"|"shell"|"codemode"

---Presentation hints for one tool. Each field is optional and must be a
---non-empty string. `kind` must be one of the listed kinds; it applies only
---when the recorded arguments fit that kind, and otherwise the call stays
---`generic`. The label still applies. Unknown fields are an error.
---
---A call of a kind Mote does not know shows all its arguments as they were
---given.
---
---`describe` says what one call does, and every look draws it its own way. It
---runs whenever the call is drawn, so derive the answer from the call alone.
---What it returns is shown as it is, secrets included.
---Returning nil leaves the call to the other hints.
---@class MoteToolDisplay
---@field label? string Shown instead of the tool name.
---@field kind? MoteToolDisplayKind
---@field describe? fun(call: MoteDescribeCall): MoteToolDescription?

---@class MoteDescribeCall
---@field name string
---@field args table<string, any>
---@field status MoteToolStatus
---@field output? string Up to 16 KiB of the recorded output; absent while the call runs.

---@class MoteToolDescription
---@field verb? string What the call does, such as "Started" or, for the status `running`, "Starting". Most looks show it instead of the tool's name. Not used for an interrupted or unresolved call.
---@field subject? string What the call acts on.
---@field detail? string Anything else worth a place in the same row.
---@field body? string|false Shown instead of the output while collapsed; false shows none. Expanded, the recorded output always shows.

---@class MoteToolSpec
---@field name string what the model calls it by
---@field description? string what the tool does and when to use it, for the model
---@field display? MoteToolDisplay how its calls look in the terminal
---@field handler MoteToolHandler runs the call
---@field schema? string|MoteJsonObject a [JSON Schema](https://json-schema.org/understanding-json-schema/) of the arguments, as a table or as text. Describe each argument: the model reads that too
---@field availability? MoteAvailability whether the model can call it directly, from Code Mode, or both, which is the default

---A call that waits for its checks.
---@class MoteToolProposal
---@field id string of the call
---@field name string of the tool
---@field args table<string, any> what the model sent

---@class MoteToolCheckContext
---@field tool MoteToolProposal the call
---@field context MoteCallContext where the call belongs

---@alias MoteToolCheckVerdict boolean|string|MoteToolCheckResult|nil

---The long form of an answer. A plain text does the same as `{ rejected = true,
---content = text }`.
---@class MoteToolCheckResult
---@field rejected? boolean `true` refuses the call
---@field allowed? boolean `true` allows the call, `false` refuses it
---@field status? "rejected"|"succeeded" `rejected` refuses the call, `succeeded` allows it
---@field content? string the reason, which the model reads

---@alias MoteToolCheckCallback fun(ctx: MoteToolCheckContext): MoteToolCheckVerdict

---@class MoteToolFilterInfo
---@field name string what the model calls it by
---@field source string who runs it: `native`, `lua` or `mcp`
---@field scope "inside_code_mode"|"outside_code_mode" from where it would be called
---@field server string|nil the MCP server it comes from
---@field original_name string|nil its name on that server

---@alias MoteToolFilterCallback fun(info: MoteToolFilterInfo): boolean

---@class MoteCheckContext
---@field text string the answer with which the agent wants to end the turn

---@alias MoteCheckCallback fun(ctx: MoteCheckContext): string|nil

---What the user typed.
---@class MoteCommandContext
---@field name string without the slash
---@field arguments string[] what follows, cut into words
---@field args string the same, as one text
---@field draft? string|nil what is in the composer. Only with `target = "frontend"`

---@class MoteCommandResult
---@field draft? string|nil put this in the composer. Only with `target = "frontend"`

---@alias MoteCommandHandler fun(ctx: MoteCommandContext): string|MoteCommandResult|nil

---@class MoteCompleterContext
---@field name string of the command
---@field prefix string the word being typed. You may return more: Mote leaves out what does not start with it
---@field arguments string[] the words before it

---@alias MoteCompleterCallback fun(ctx: MoteCompleterContext): string[]|nil

---@class MoteCommandOptions
---@field description? string shown in the menu and in `/help`
---@field target? "session"|"frontend" where it runs: `session`, the default, also works headless. `frontend` runs in the terminal, with the draft
---@field required_args? number how many words it needs. With fewer, it does not run
---@field completions? string[]|MoteCompleterCallback what to suggest for its arguments, or a function that returns that

---@class MoteCommandSpec
---@field name string without the slash
---@field handler MoteCommandHandler runs the command
---@field description? string shown in the menu and in `/help`
---@field target? "session"|"frontend" where it runs: `session`, the default, also works headless. `frontend` runs in the terminal, with the draft
---@field required_args? number how many words it needs. With fewer, it does not run
---@field completions? string[]|MoteCompleterCallback what to suggest for its arguments, or a function that returns that

-- ---------------------------------------------------------------------------
-- Themes, views, actions, and editors
-- ---------------------------------------------------------------------------

---@class MoteThemeColorSpec
---@field fg? string the colour of the text: `#rrggbb`, `#rgb`, the name of a terminal colour, its number, or `default`
---@field bg? string the colour behind it
---@field bold? boolean
---@field dim? boolean
---@field italic? boolean
---@field underline? boolean

---@alias MoteThemeColor string|MoteThemeColorSpec

---@class MoteThemeDefinition
---@field extends? string the theme to start from
---@field colors? table<string, MoteThemeColor> a colour for each name of `MoteSemanticToken` that should differ

---A piece of text in one style.
---@class MoteStyledSpan
---@field text string what it says
---@field token? MoteSemanticToken its colour, by name
---@field background? MoteSemanticToken the colour behind it
---@field attributes? MoteTextAttributes the four below, in a table of their own
---@field bold? boolean
---@field dim? boolean
---@field italic? boolean
---@field underline? boolean
---@field url? string where the text leads when the user opens it in the terminal. It starts with `http://`, `https://` or `mailto:`, is printable ASCII without spaces (percent-encode the rest) and is at most 2048 bytes; anything else is an error. A terminal without hyperlinks shows only `text`, so put the address in `text` when the user has to see or copy it

---@class MoteViewActionTarget
---@field name string of the action

---@alias MoteViewAction string|MoteViewActionTarget

---One row, or a group of rows. Most rows need only `spans`:
---
---```lua
---local row = {
---    spans = {
---        { text = "3 done", token = "success" },
---        { text = "  2 left", token = "text.muted" },
---    },
---    padding = { left = 1 },
---}
---```
---
---A group is a table with `lines`, or just a list of rows.
---@class MoteViewNode
---@field spans? (MoteStyledSpan|string)[] the pieces of one row. A plain text is a piece without a style
---@field alignment? MoteTextAlignment where the row sits in the width
---@field padding? MotePadding empty space around the row
---@field background? MoteSemanticToken the colour behind the whole row
---@field text? string a row with one style, instead of `spans`
---@field input? MoteViewInput  only in what a view of the area `"composer"` returns
---@field status? string added after `text`
---@field type? MoteUiNodeType `blank` is an empty row, `empty` is nothing
---@field lines? MoteUiValue[] rows under this one, each again a value like this
---@field value? string|number shown when there is nothing else to show
---@field token? MoteSemanticToken the colour of `text`, by name
---@field attributes? MoteTextAttributes the four below, in a table of their own
---@field bold? boolean
---@field dim? boolean
---@field italic? boolean
---@field underline? boolean
---@field selected? string the `id` of the row that is selected
---@field id? string a stable name for the row, so that it can be selected or clicked. The action gets it as `target_id`
---@field action? MoteViewAction what a click or Enter on the row runs, by the name you gave `mote.ui.register_action`

---What you can return to be drawn: a row, a text (one row for each line), a number, or
---a list of these.
---@alias MoteUiValue MoteViewNode|string|number|MoteUiValue[]

---What to draw, or nil for nothing.
---@alias MoteUiReturn MoteUiValue|nil

---The session on screen with which a view is drawn: the open one, another one
---that is shown in its place, or either.
---@alias MoteViewWhen "main"|"shown"|"always"

---What a view can ask for with `data`, about the session on screen. The events
---you hear are those of the open one.
---@alias MoteViewDataName "turn"|"queue"|"composer"

---Times are on the clock of `ctx.now_ms`. Ask for your own redraws with
---`mote.ui.request_refresh` to count or animate.
---@class MoteTurnData
---@field active boolean
---@field phase string  what it does, such as `"working"`
---@field step integer
---@field attempt integer  requests sent for this step
---@field started_ms? integer  while a turn runs
---@field retry? MoteRetryWait  while a failed request waits to be sent again

---@class MoteRetryWait
---@field reason string  why the request failed
---@field attempt integer  the request about to be sent, counting the first as 1
---@field max_attempts integer
---@field due_ms integer  when it is sent

---@class MoteComposerData
---@field draft_empty boolean  nothing is typed; for a view of the area `"composer"`, since it took that place

---@class MoteViewData
---@field turn MoteTurnData
---@field queue MoteQueueRow[]
---@field composer MoteComposerData

---@class MoteViewContext
---@field width number columns it can use
---@field height number  the rows it may use, or 0 for no limit; what goes beyond is cut off
---@field theme string the name of the theme
---@field now_ms integer  monotonic milliseconds from the frontend clock when this was drawn; a view is redrawn only when something changes or it asks
---@field focused boolean whether the view has the keys
---@field owner string your plugin
---@field view string the id of the view
---@field data MoteViewData  only what the view asked for with `data`; the other fields are missing
---@field shown? { title: string, detail?: string, active: boolean, phase: string, step: integer }  the session on screen, when that is not the open one; the events you hear are still those of the open one

---@alias MoteViewRenderer fun(ctx: MoteViewContext): MoteUiReturn

---Above the composer by default. `"below-composer"` is between the composer and
---the footer. A view of the area `"composer"` is drawn in place of the composer
---while it has rows, and `input` of what it returns says where the typed text
---goes.
---@alias MoteViewArea "above-composer"|"composer"|"below-composer"

---Where a view of the area `"composer"` shows the text the user types. Without
---it the text does not show. The other fields are those of the composer, which
---has no prompt, placeholder or border here unless they are given.
---@class MoteViewInput: MoteComposerStyle
---@field after? integer  after how many rows of the view; after all of them by default

---@class MoteViewOpts
---@field area? MoteViewArea where it goes
---@field focusable? boolean can have the keys. The mouse is captured only while a view has them
---@field when? MoteViewWhen  default `main`
---@field data? MoteViewDataName[]  what it gets as `ctx.data`; it is drawn again when that changes

---A view whose `render` function is the second argument.
---@class MoteViewTable
---@field id string a name for the view
---@field area? MoteViewArea where it goes
---@field focusable? boolean can have the keys
---@field when? MoteViewWhen default `main`
---@field data? MoteViewDataName[] what it gets as `ctx.data`

---@class MoteViewSpec
---@field id string a name for the view
---@field area? MoteViewArea where it goes
---@field focusable? boolean can have the keys. The mouse is captured only while a view has them
---@field when? MoteViewWhen  default `main`
---@field data? MoteViewDataName[]  what it gets as `ctx.data`; it is drawn again when that changes
---@field render MoteViewRenderer returns what to draw

---@class MoteActionContext
---@field key string|nil the key that was pressed
---@field owner string your plugin
---@field action string the name of the action
---@field view string the view that had the keys
---@field target_id string|nil the `id` of the row that was clicked or chosen
---@field selected string|nil the `id` of the selected row
---@field draft string  the text in the composer, collapsed pastes in full

---`shown` holds while another session is on screen, and `main` while none is.
---`view_visible` holds while the `view` of the action has rows on screen.
---@alias MoteActionCondition "turn_active"|"idle"|"draft_empty"|"draft_present"|"queue_present"|"queue_empty"|"main"|"shown"|"view_visible"

---What a key action or a picker's `on_choose` returns. Another field, or a wrong
---value, shows a warning, and nothing of it takes effect.
---@class MoteActionResult
---@field draft? string  put this in the composer instead of its text, as one step that can be undone
---@field submit? "send"|"follow_up"  then send what is in the composer, as Enter or Alt+Enter would: commands run
---@field focus? string  give the keys to one of your focusable views, or `"composer"`. A view that draws no rows gives them back

---@alias MoteActionHandler fun(ctx: MoteActionContext): MoteActionResult|nil

---@class MoteActionOptions
---@field view? string the view this belongs to: a `local` key works only while that one has the keys
---@field scope? MoteActionScope `global` works from the composer, `local`, the default, only in your views
---@field shortcut? string such as `alt+t`, `ctrl+g` or `f5`
---@field priority? number a higher one wins the key, 0 by default
---@field when? MoteActionCondition[]  the shortcut matches only while all of these hold; otherwise the key goes on

---@class MoteActionSpec
---@field name string a name for the action
---@field handler MoteActionHandler runs when the key is pressed
---@field view? string the view this belongs to: a `local` key works only while that one has the keys
---@field scope? MoteActionScope `global` works from the composer, `local`, the default, only in your views
---@field shortcut? string such as `alt+t`, `ctrl+g` or `f5`
---@field priority? number a higher one wins the key, 0 by default
---@field when? MoteActionCondition[]  the shortcut matches only while all of these hold; otherwise the key goes on

---@class MoteEditorSelection
---@field anchor number where it began
---@field head number where it ends now, which can be before `anchor`

---The word at the cursor.
---@class MoteEditorToken
---@field start number its first character
---@field end number after its last character
---@field prefix string its text up to the cursor

---@class MoteEditorRow
---@field start number
---@field end number exclusive

---Offsets count Unicode scalar values from 0, as `utf8.len` does. A collapsed
---paste is one character from U+10F000 up, in `draft` and in `text`: keep it
---to keep the paste. Autocomplete contributors see the same character.
---@class MoteEditorContext
---@field key string such as `a`, `enter` or `ctrl+w`
---@field text string|nil what the key types or pastes
---@field draft string the whole text
---@field cursor number before which character it is
---@field selection MoteEditorSelection|nil
---@field token MoteEditorToken the word at the cursor
---@field menu_open boolean whether suggestions show
---@field menu_selected boolean whether the user moved to one of them
---@field selected_suggestion string|nil its label
---@field suggestion_count number how many there are
---@field rows MoteEditorRow[] the draft's rows as wrapped on screen; a line break belongs to no row
---@field turn_active boolean whether a turn is running
---@field draft_epoch number changes when the draft is submitted, cleared, restored, loaded or edited externally

---How the composer is shown, until the next one. When `draft_epoch` changes
---and on reload it returns to the one the editor registered with, and when the
---editor fails to the default.
---@class MoteEditorPresentation
---@field cursor? "default"|"block"|"bar" the shape of the terminal cursor: `default` is the user's own, `block` a steady block, `bar` a blinking bar
---@field label? string short text shown in a row the composer already has, or left out when there is no room

---@alias MoteEditOpName
---| "insert"
---| "replace_selection"
---| "replace_range"
---| "delete_range"
---| "set_cursor"
---| "move_cursor"
---| "set_selection"
---| "clear_selection"
---| "undo"
---| "redo"
---| "history_previous" recall the previous submitted prompt, as Up does on the first row
---| "history_next" recall the next newer one, then the draft the recall started from

---@alias MoteMenuAction "open"|"dismiss"|"accept"|"next"|"previous"
---@alias MoteUndoGroupDirective "begin"|"continue"|"end"|"begin_end"

---One change to the draft. Which fields count depends on `op`. Positions count
---characters from 0.
---@class MoteEditOp
---@field op MoteEditOpName what to do
---@field text? string what to insert
---@field at? number where to insert, or put the cursor
---@field cursor? number with `set_selection`: where the cursor goes, `head` when unset
---@field start? number the first character of a range
---@field end? number after the last character of a range
---@field delta? number how far `move_cursor` goes. Negative is back
---@field anchor? number with `set_selection`: where it begins
---@field head? number with `set_selection`: where it ends

---`menu = "dismiss"` also keeps this response's edits from reopening the menu.
---A group opened with `undo_group = "begin"` stays open while the editor defers
---keys, until it returns `"end"` or the draft is undone, redone or replaced.
---@class MoteEditorResponse
---@field handled? boolean `false` leaves the key to Mote. A table without it handles the key
---@field ops? MoteEditOp[] changes to the draft, in order
---@field menu? MoteMenuAction what to do with the suggestions
---@field submit? boolean send the draft, as Enter would
---@field undo_group? MoteUndoGroupDirective make one step of undo out of several replies
---@field presentation? MoteEditorPresentation how the composer looks from now on

---@alias MoteEditorResult MoteEditorResponse|boolean|nil
---@alias MoteEditorHandler fun(ctx: MoteEditorContext): MoteEditorResult

---@class MoteEditorSpec
---@field presentation? MoteEditorPresentation what the composer starts from, before the first reply
---@field handler MoteEditorHandler gets each key

-- ---------------------------------------------------------------------------
-- Pastes
-- ---------------------------------------------------------------------------

---A paste into the composer, before it is in the draft.
---@class MotePasteContext
---@field text string what was pasted, with `\n` line breaks
---@field lines integer how many lines it has
---@field chars integer how many characters
---@field draft string the composer's text, where a collapsed paste is one character
---@field cursor number before which character the paste goes, from 0

---A part of the draft that is one character: it is drawn as `[label #1, detail]`,
---the cursor steps over it, one deletion takes all of it, and its `text` is what
---gets sent. Elements with the same `label` are numbered in the order they stand.
---@class MotePasteElement
---@field label string what it is, such as `Image`
---@field detail? string shown after the number, such as a file name
---@field format? string the whole chip, with `{label}`, `{n}` and `{detail}` filled in; `[{label} #{n}, {detail}]` by default
---@field text? string what it stands for, the whole paste by default
---@field keep_chip? boolean show the chip in the sent message too, in the transcript and the queue; `false` by default. The model reads `text` either way

---An element, or a list of elements and plain texts that go in one after the
---other. `false` inserts the paste as it is, and nil leaves it to the next
---handler.
---@alias MotePasteResult MotePasteElement|(MotePasteElement|string)[]|false|nil
---@alias MotePasteHandler fun(ctx: MotePasteContext): MotePasteResult

-- ---------------------------------------------------------------------------
-- Autocomplete
-- ---------------------------------------------------------------------------

---A suggestion that a contributor made.
---@class MoteSuggestion
---@field label string what the menu shows
---@field insert_text string what accepting inserts
---@field detail string|nil muted, after the label
---@field source string who suggested it
---@field replace_range [number, number]|nil which characters of the draft it replaces
---@field cursor integer|nil where accepting leaves the cursor in the inserted text
---@field keep_open boolean ask again after accepting

---What to suggest. A plain text is a `label`.
---@class MoteSuggestionSpec
---@field label string what the menu shows
---@field insert_text? string what accepting inserts, `label` by default
---@field detail? string muted, after the label
---@field source? string shown beside the row; the contributor's name by default, "" for none
---@field replace_range? [number, number] which characters of the draft it replaces, `{ start, end }`; the word at the cursor by default
---@field cursor? integer where accepting leaves the cursor, in characters from the start of the inserted text
---@field keep_open? boolean ask for suggestions again after accepting

---@class MoteSuggestionWrapper
---@field suggestions (MoteSuggestionSpec|string)[] the list

---@alias MoteSuggestionReturn (MoteSuggestionSpec|string)[]|MoteSuggestionWrapper|MoteSuggestionSpec|nil

---@class MoteAutocompleteContributorContext
---@field draft string the whole text
---@field cursor number before which character it is, from 0
---@field prefix string the word at the cursor, up to the cursor
---@field token MoteEditorToken where that word is
---@field menu_open boolean whether suggestions show already
---@field source string the name you registered
---@field refresh integer names this request, for `mote.autocomplete.refresh` and `mote.fs.search`

---@class MoteAutocompleteFilterContext
---@field draft string the whole text
---@field cursor number before which character it is, from 0
---@field prefix string the word at the cursor, up to the cursor
---@field suggestions MoteSuggestion[] all there are

---@alias MoteAutocompleteContributor fun(ctx: MoteAutocompleteContributorContext): MoteSuggestionReturn
---@alias MoteAutocompleteFilter fun(ctx: MoteAutocompleteFilterContext): MoteSuggestionReturn

-- ---------------------------------------------------------------------------
-- UI component styles and contexts
-- ---------------------------------------------------------------------------

---@class MoteComposerContext
---@field surface "composer"

---@class MoteComposerPlaceholder
---@field text string
---@field token? MoteSemanticToken

---@class MoteComposerMarkers
---@field selected? string
---@field unselected? string

---@class MoteComposerTokenMap
---@field prompt? MoteSemanticToken
---@field text? MoteSemanticToken
---@field placeholder? MoteSemanticToken
---@field border? MoteSemanticToken
---@field continuation? MoteSemanticToken
---@field element? MoteSemanticToken the label of a collapsed paste
---@field selection_background? MoteSemanticToken
---@field menu_marker? MoteSemanticToken
---@field menu_label? MoteSemanticToken
---@field menu_detail? MoteSemanticToken
---@field menu_source? MoteSemanticToken
---@field menu_selected_label? MoteSemanticToken  `menu_label` by default
---@field menu_selected_detail? MoteSemanticToken  `menu_detail` by default

---@class MoteComposerStyle
---@field prompt? string
---@field placeholder? string|MoteComposerPlaceholder
---@field show_cursor? boolean false hides the terminal cursor, because the input is not what keys act on at the moment; default true
---@field border? boolean
---@field border_glyph? string
---@field max_rows? number
---@field menu_rows? number
---@field gap_above? number Blank rows above the composer. Unset: the transcript gap from `mote.ui.register_transcript`.
---@field menu_selected? string  the mark of the selected suggestion, "▌" by default; an empty one takes no column
---@field menu_unselected? string
---@field menu_sources? boolean  name what offers each suggestion, for finding out where one comes from; default false
---@field menu_below? boolean  suggestions under the composer, outside its border and background; default false
---@field markers? MoteComposerMarkers
---@field tokens? MoteComposerTokenMap
---@field background? MoteSemanticToken|nil
---@field padding? MotePadding

---@alias MoteComposerResult MoteComposerStyle|MoteUiReturn
---@alias MoteComposerHandler fun(ctx: MoteComposerContext): MoteComposerResult
---@alias MoteComposerRegistration MoteComposerHandler|MoteComposerStyle|MoteUiValue

---@class MoteMessagesContext
---@field role MoteRole For `thinking`, return nil to use the native Thinking label. The prefix is only requested when thinking is shown. whose message it is

---@alias MoteMessagesHandler fun(ctx: MoteMessagesContext): MoteUiReturn
---@alias MoteMessagesRegistration MoteMessagesHandler|MoteUiValue

---What every drawing of a call gets, whether the call stands alone or in a group.
---@class MoteToolHeader
---@field name string Registered tool name (the raw name, e.g. an MCP `server__tool`).
---@field label string Name to show: the declared display label, else the MCP tool without its server, else `name`.
---@field kind MoteToolKind The declared kind when the arguments fit it, else what the name says.
---@field server string MCP server name; empty for every other tool.
---@field status MoteToolStatus
---@field verb? string What the call does, such as "Started", when its tool describes it. `argument` and `summary` are then the tool's subject and detail.
---@field argument string The `path` of a `read`, `edit` or `write` call, or the `command` of a `shell` call; empty for every other kind. Single line, bounded. The tool's subject when it describes the call.
---@field arguments string Every argument as `key=<JSON>`, single line, bounded. Filled when the call has no `argument` and no code; empty otherwise. The tool's detail when it describes the call.
---@field summary string
---@field nested boolean
---@field exit? string

---@class MoteToolsContext: MoteToolHeader

--- `nil` leaves the call to the native look.
---@alias MoteToolsHandler fun(ctx: MoteToolsContext): MoteUiReturn|nil
---@alias MoteToolsRegistration MoteToolsHandler|MoteUiValue

---@class MoteGroupSpan: MoteStyledSpan
---@field text string
---@field token string
---@field changed? boolean

---@class MoteToolGroupChild
---@field name string Child tool name, bounded to 512 bytes.
---@field status MoteToolStatus

---@class MoteToolGroupCall: MoteToolHeader
---@field body "diff"|"code"|"text"|"none" Which body the call has: `diff` rows, `code` (shell/codemode), `text` output, or `none`.
---@field path string
---@field command string
---@field code string
---@field output string
---@field output_line_count? number
---@field output_lines integer Exact row count of the whole recorded output, trailing blank rows excluded. `output` may carry only its head, so count cut rows from this, never from `output`.
---@field output_tail string[] The last rows of the whole output (up to 16), so a preset can show a tail when `output` is cut. Equals the end of the output when it is short.
---@field output_nonempty_line_count? number
---@field output_total_bytes? number
---@field output_omitted_bytes? number
---@field output_recorded_omitted_bytes? number
---@field output_truncated? boolean
---@field children_count number
---@field children_failed number
---@field children MoteToolGroupChild[] Up to 20 child records; `children_count` stays exact beyond that.
---@field added number
---@field removed number
---@field more number
---@field diff_rows integer Exact row count of the whole diff (`diff` carries a window of it; `more` is the rest).
---@field diff MoteDiffRow[]
---@field code_lines integer Exact line count of the whole written or executed code; `code` may be cut.
---@field command_spans MoteGroupSpan[]
---@field code_spans MoteGroupSpan[]
---@field elapsed_ms? number
---@field detail? MoteUiValue Expanded-only rows from a registered `tool_detail` renderer; absent when collapsed.

---@class MoteToolGroupContext
---@field width number
---@field expanded boolean True when the group is shown in full; every call then carries its whole output, diff and `detail`.
---@field calls MoteToolGroupCall[]

--- `nil` leaves the group to the native look.
---@alias MoteToolGroupHandler fun(ctx: MoteToolGroupContext): MoteUiReturn|nil
---@alias MoteToolGroupRegistration MoteToolGroupHandler|MoteUiValue

---@class MoteStartupContext
---@field surface "startup"
---@field width number
---@field height number
---@field theme string
---@field version string
---@field cwd? string
---@field branch? string
---@field provider? string
---@field model? string
---@field context_window? number Tokens the request budget allows. Absent when nothing says how large the model's context is
---@field context_used? number Tokens of the newest request and its reply, as the provider counted them. Absent when unknown
---@field context_unknown? "compacted"|"uncounted" Why a conversation with replies has no `context_used`

---@alias MoteStartupHandler fun(ctx: MoteStartupContext): MoteUiReturn
---@alias MoteStartupRegistration MoteStartupHandler|MoteUiValue

---@alias MoteStatusField "cwd"|"branch"|"provider"|"model"|"context"|"elapsed"|"queued"|"phase"

---@class MoteStatusFieldSpec
---@field field MoteStatusField
---@field label? string
---@field token? MoteSemanticToken

---@alias MoteStatusFieldEntry MoteStatusField|MoteStatusFieldSpec

---@class MoteStatusPresentation
---@field layout? "split"
---@field separator? string
---@field left? MoteStatusFieldEntry[]
---@field right? MoteStatusFieldEntry[]
---@field tokens? table<MoteStatusField, MoteSemanticToken>
---@field labels? table<MoteStatusField, string>

---@class MoteStatusContext
---@field surface "status"
---@field thinking_visible boolean Whether the terminal shows readable thinking in the transcript.
---@field now_ms integer  monotonic milliseconds from the frontend clock; compare with a value stored earlier, never with wall time
---@field width number
---@field height number
---@field theme string
---@field active boolean
---@field shown boolean  another session is on screen, and these fields are about that one
---@field phase string
---@field step number
---@field attempt number
---@field cwd? string
---@field branch? string
---@field provider? string
---@field model? string
---@field context_window? number Tokens the request budget allows. Absent when nothing says how large the model's context is
---@field context_used? number Tokens of the newest request and its reply, as the provider counted them. Absent when unknown
---@field context_unknown? "compacted"|"uncounted" Why a conversation with replies has no `context_used`
---@field queued_count number
---@field draft_epoch number changes when the draft is submitted, cleared, restored, loaded or edited externally; no draft text is shown
---@field effort? string Effort badge, e.g. `medium` or `medium · next high`
---@field effort_requested? string Confirmed choice (`default` or a level)
---@field effort_effective? string Level the next request resolves to
---@field effort_next? string Pending save or a fallback next level

---@alias MoteStatusResult MoteStatusPresentation|MoteUiReturn
---@alias MoteStatusHandler fun(ctx: MoteStatusContext): MoteStatusResult
---@alias MoteStatusRegistration MoteStatusHandler|MoteStatusPresentation|MoteUiValue

---@class MotePickerContext
---@field surface "picker"

---@class MotePickerMarkers
---@field selected? string
---@field unselected? string
---@field current? string
---@field default? string
---@field unavailable? string

---@class MotePickerTokenMap
---@field title? MoteSemanticToken
---@field query_prefix? MoteSemanticToken
---@field query_text? MoteSemanticToken
---@field marker_selected? MoteSemanticToken
---@field marker_unselected? MoteSemanticToken
---@field group? MoteSemanticToken
---@field model? MoteSemanticToken  the name in a row
---@field selected? MoteSemanticToken  the name in the selected row, `model` by default
---@field provider? MoteSemanticToken
---@field account? MoteSemanticToken
---@field connection? MoteSemanticToken
---@field state? MoteSemanticToken
---@field unavailable? MoteSemanticToken
---@field badge_current? MoteSemanticToken
---@field badge_default? MoteSemanticToken
---@field badge_unavailable? MoteSemanticToken
---@field highlight? MoteSemanticToken
---@field empty? MoteSemanticToken
---@field hint? MoteSemanticToken

---@class MotePickerStyle
---@field title? string
---@field query_prefix? string
---@field hint? string
---@field empty? string
---@field empty_filtered? string
---@field markers? MotePickerMarkers
---@field tokens? MotePickerTokenMap
---@field max_rows? number

---@alias MotePickerResult MotePickerStyle|MoteUiReturn
---@alias MotePickerHandler fun(ctx: MotePickerContext): MotePickerResult
---@alias MotePickerRegistration MotePickerHandler|MotePickerStyle|MoteUiValue

---@class MoteMarkdownContext
---@field surface "markdown"

---@class MoteMarkdownTokenStyle
---@field token? MoteSemanticToken
---@field attributes? MoteTextAttributes
---@field background? MoteSemanticToken|nil

---@alias MoteMarkdownRoleStyle MoteSemanticToken|MoteMarkdownTokenStyle

---@class MoteMarkdownSyntaxStyle
---@field keyword? MoteMarkdownRoleStyle
---@field string? MoteMarkdownRoleStyle
---@field comment? MoteMarkdownRoleStyle
---@field ["function"]? MoteMarkdownRoleStyle
---@field type? MoteMarkdownRoleStyle

---@class MoteMarkdownStyle
---@field body? MoteMarkdownRoleStyle
---@field heading? MoteMarkdownRoleStyle
---@field strong? MoteMarkdownRoleStyle
---@field emphasis? MoteMarkdownRoleStyle
---@field strikethrough? MoteMarkdownRoleStyle
---@field inline_code? MoteMarkdownRoleStyle
---@field code_block? MoteMarkdownRoleStyle
---@field link? MoteMarkdownRoleStyle
---@field link_destination? MoteMarkdownRoleStyle
---@field block_quote? MoteMarkdownRoleStyle
---@field list_marker? MoteMarkdownRoleStyle
---@field table_border? MoteMarkdownRoleStyle
---@field rule? MoteMarkdownRoleStyle
---@field heading_marker? string
---@field quote_marker? string
---@field list_bullet? string
---@field code_indent? number
---@field syntax? MoteMarkdownSyntaxStyle

---@alias MoteMarkdownHandler fun(ctx: MoteMarkdownContext): MoteMarkdownStyle
---@alias MoteMarkdownRegistration MoteMarkdownHandler|MoteMarkdownStyle

-- ---------------------------------------------------------------------------
-- Service tables
-- ---------------------------------------------------------------------------

---The one global of Mote. It holds the tables of this reference, and three
---functions that belong to none of them: hear an event, send one, and wait for
---a value.
---
---Mote sends [events](#moteon) as the session goes on. A plugin can send its
---own, and any other plugin can listen for them, so the two need not know each
---other:
---
---```lua
---mote.on("tool_result_accepted", function(result)
---    if result.name == "edit" and result.status == "succeeded" then
---        mote.emit("you.edited", { call = result.outcome.id })
---    end
---end)
---
---mote.on("you.edited", function()
---    mote.ui.notify("A file changed")
---end)
---```
---@class Mote
---@field null MoteNull
---@field effort MoteEffortApi
mote = {}

---Estimate how many tokens a text takes. A context manager needs this to stay
---within the budget of a request. It is also handy to warn before something
---large goes to the model.
---
---```lua
---mote.commands.register("tokens", function(call)
---    local text = mote.fs.read_text(call.arguments[1]) or ""
---    mote.ui.notify("About " .. mote.tokens.estimate(text) .. " tokens")
---end, { description = "Estimate the size of a file", required_args = 1 })
---```
---@class MoteTokensApi
mote.tokens = {}

---Estimate the tokens of `text` as the request budget does. Mote's own estimate
---is one token for four bytes.
---@param text string
---@return number
function mote.tokens.estimate(text) end

---Estimate the tokens of one message: an instruction (`kind = "instruction"`,
---`text`) or a conversation entry (`kind = "conversation"`, `entry`).
---@param message MoteMessageData
---@return number
function mote.tokens.estimate_message(message) end

---Split text as a reader sees it. Lua counts bytes, and `utf8` counts code
---points, but one visible character can be several of those.
---
---```lua
----- 1 character on screen, 8 bytes in Lua.
---local thumbs_up = "👍🏽"
---assert(#mote.text.graphemes(thumbs_up) == 1)
---assert(#thumbs_up == 8)
---```
---
---To measure or cut text for the screen, use `mote.ui: rows and text`.
---@class MoteTextApi
mote.text = {}

---Split text into what a reader sees as characters, such as an emoji with its
---skin tone or a letter with its accent.
---@param text string
---@return string[]
function mote.text.graphemes(text) end

---Test text against a regular expression. Compile once and keep the returned
---function if you will test more than one string.
---
---```lua
---local is_ready = mote.regex.compile([[^ready on port \d+$]])
---assert(is_ready("ready on port 8080"))
---assert(not is_ready("starting"))
---```
---@class MoteRegexApi
mote.regex = {}

---Compile a regular expression into a function that tests for a match anywhere in `text`.
---Uses Rust `regex` syntax, with Unicode enabled by default and no look-around or backreferences.
---Both arguments must be UTF-8 strings. Raises on invalid input, a pattern over
---4 KiB, a pattern the engine cannot compile within its limits, or text over 1 MiB.
---@param pattern string
---@return fun(text: string): boolean
function mote.regex.compile(pattern) end

---Read and write JSON, for example the output of a program or a file of your
---own.
---
---Lua has one kind of table and no `null`, so two things need help:
---`mote.json.array` marks an empty list, and `mote.null` stands for `null`.
---
---```lua
---local text = mote.json.encode({ name = "tally", tags = mote.json.array(), owner = mote.null })
----- {"name":"tally","owner":null,"tags":[]}
---local value = mote.json.decode(text)
---assert(value.owner == mote.null)
---```
---@class MoteJsonApi
mote.json = {}

---Encode a Lua value as JSON text. Arrays and marked arrays
---(`mote.json.array`), strings, numbers, booleans and `mote.null` convert;
---tables with string keys become objects. Raises if the value cannot be
---converted: a function, nesting past 64 levels, or an array from
---`mote.json.decode` or `mote.json.array` that now has a named key or a gap.
---Remove an item with `table.remove`, or set it to `mote.null`.
---@param value MoteJsonValue|nil
---@return string
function mote.json.encode(value) end

---Decode JSON text into Lua values. Objects become tables, arrays are
---marked as arrays, and JSON null becomes `mote.null` (`lua.null`). Raises on
---malformed JSON, and on an integer above 9223372036854775807, which a Lua
---integer cannot hold.
---@param text string
---@return MoteJsonValue
function mote.json.decode(text) end

---An empty table marked as a JSON array, so `mote.json.encode` writes `[]`
---rather than `{}`.
---@return MoteJsonArray
function mote.json.array() end

---Work with other plugins. A plugin's variables are its own. What it wants to
---share, it exports under a name, and others ask for it.
---
---```lua
----- tally.lua offers its count.
---return {
---    setup = function()
---        local count = 0
---        mote.on("tool_result_accepted", function() count = count + 1 end)
---        mote.extensions.export("count", function() return count end)
---    end,
---}
---```
---
---```lua
---mote.commands.register("count", function()
---    -- Ask when you need it: the other plugin may be off, or load later.
---    local count = mote.extensions.get("./tally.lua", "count")
---    mote.ui.notify(count and count() .. " tool calls" or "tally is off")
---end)
---```
---
---It also settles who wins when two plugins replace the same part, with
---`mote.extensions.use`.
---@class MoteExtensionsApi
mote.extensions = {}

---Publish a value for other plugins. The fields of a table are exports too, as
---`name.field`. Only these are public: a tool, view or listener of the same name
---is separate and cannot be reached through `mote.extensions`.
---@param name string
---@param value table|function
---@return nil
function mote.extensions.export(name, value) end

---The value another plugin exported as `name` under `owner` (the owner name,
---such as `mote.dock`, or a plugin's path), or nil when no such export exists.
---Values are arbitrary Lua values, not JSON-converted.
---@param owner string
---@param name string
---@return any # Arbitrary committed Lua value, not JSON-converted.
function mote.extensions.get(owner, name) end

---The functions that plugins export as `name`, in the order of their owners'
---names. This is how plugins work together without knowing each other: agree on
---a name and on what the function takes and returns. Ask each time you need
---them, since plugins that load later and looks add and drop exports.
---@param name string
---@return MoteProvider[]
function mote.extensions.providers(name) end

---Every committed export, as a table keyed by owner and then export name.
---Values are arbitrary Lua values, not JSON-converted.
---@return table<string, table<string, any>> # Values are arbitrary Lua values, not JSON-converted.
function mote.extensions.exports() end

---The names of the plugins that have loaded, sorted.
---@return string[]
function mote.extensions.owners() end

---Choose who has a role when two plugins want it. Mote warns about such a
---conflict and keeps its own version until you decide, usually in `init.lua`. A
---role is `tool.` and the name of a tool, or one of those that the warning
---names. So `mote.extensions.use("tool.edit", "you.better-edit")` takes the
---`edit` tool of that plugin.
---
---Only during setup; raises later.
---@param role string such as `tool.edit`
---@param owner string the name of the plugin
---@return nil
function mote.extensions.use(role, owner) end

---Find the project's folders and the skills in a folder, by the rules Mote
---itself uses for `AGENTS.md` and `.agents/skills`. Use it to load your own
---kind of project file.
---
---```lua
---mote.prompt.register_contributor(function()
---    local found = {}
---    for _, dir in ipairs(mote.discovery.project_dirs()) do
---        found[#found + 1] = mote.fs.read_text(dir .. "/STYLE.md")
---    end
---    if #found > 0 then return table.concat(found, "\n\n") end
---end, { section = "Style" })
---```
---@class MoteDiscoveryApi
mote.discovery = {}

---The directories from the project root down to `root`, or to the working
---directory. The project root is the nearest one with a `.git` entry. Without
---one, only `root` itself.
---@param root? string
---@return string[]
function mote.discovery.project_dirs(root) end

---The skills directly in `dir`, by folder name: each folder with a `SKILL.md`.
---Which directories to look in is up to you.
---@param dir string
---@return MoteContextSkill[]
function mote.discovery.list_skills(dir) end

---What went wrong in a host call. More categories may follow, so treat an
---unknown one as a plain failure.
---@class MoteFailure
---@field category "busy"|"stale_turn"|"cancelled"|"invalid"|"extension"|"read"|"save"|"model"|"budget"|"no_model" `busy`: a turn is running, so try again when it ends. `stale_turn`: the turn this belonged to has ended. `cancelled`: the callback or its session is over, so do not try again
---@field code? string  the provider's error code, for `model`
---@field message string  without a traceback

---Tell why a call to Mote failed. A call that reaches the session, a model or a
---process raises an error. This turns the error into something your code can
---act on, so you never have to match its text.
---
---```lua
---mote.commands.register("title", function()
---    local ok, reply = pcall(mote.model.request, {
---        input = { { kind = "instruction", text = "Suggest a name for a small tool." } },
---    })
---    if ok then return mote.ui.notify(reply.text) end
---    local failure = mote.errors.of(reply)
---    if failure and failure.category == "no_model" then
---        mote.ui.notify("Connect a model first, with /login", { level = "warning" })
---    else
---        error(reply, 0)
---    end
---end)
---```
---@class MoteErrorsApi
mote.errors = {}

---The failure of a host call that `pcall` caught, also when it was raised
---again with `error(err, 0)`. `nil` for any other error, such as one with your
---own text. Host calls that reach the session, a model or another process
---raise these. `tostring(err)` reads well, but do not match its text.
---
---@param err any
---@return MoteFailure?
function mote.errors.of(err) end

---Run something later. Because a new call with the same key replaces the one
---that waits, it is also how you act once after many changes:
---
---```lua
----- Say so once, 2 seconds after the last tool call.
---mote.on("tool_result_accepted", function()
---    mote.timers.after("quiet", 2000, function()
---        mote.ui.notify("No tool ran for 2 seconds")
---    end)
---end)
---```
---
---To repeat, call it again from the callback. For key timeouts and animation,
---use `mote.ui.after`, which runs on the clock of the terminal.
---@class MoteTimersApi
mote.timers = {}

---Run `callback` once after `delay_ms`, in the terminal and headless. A later
---call with the same `key` replaces the pending one, which makes it a
---debounce. The callback may use its own key again. Keys belong to your
---extension, and it may have 32 callbacks pending; one more raises an error. A
---delay set during setup starts once the plugins are loaded. A reload, another
---session or shutdown cancels it, and it does not keep a headless run open. A
---failing callback records a diagnostic for your extension. It has the services
---an action has, such as `mote.history` and `mote.effort`.
---@param key string
---@param delay_ms integer  from 0 to 86400000 (one day)
---@param callback fun()
---@return nil
function mote.timers.after(key, delay_ms, callback) end

---Suggest things while the user types. The menu of the composer asks every
---contributor, lets filters take suggestions out, and one ranker sorts the
---rest. Mote's own `@` file mentions are a contributor.
---
---```lua
---local people = { "ada", "grace", "linus" }
---
---mote.autocomplete.register_contributor("people", function(ctx)
---    local typed = ctx.token.prefix:match("^%%(%a*)$")
---    if not typed then return nil end
---    local found = {}
---    for _, name in ipairs(people) do
---        if name:find(typed, 1, true) == 1 then
---            found[#found + 1] = { label = "%" .. name, detail = "colleague" }
---        end
---    end
---    return found
---end, { trigger = "%" })
---```
---
---The arguments of your own command need none of this: give `completions` to
---`mote.commands.register`.
---@class MoteAutocompleteApi
mote.autocomplete = {}

---Offer suggestions. The function is called while the user types, so answer
---fast. Return a list of texts or `MoteSuggestionSpec` tables, or nil for none.
---With a `trigger`, it is only asked when that text is in the line before the
---cursor.
---@param source string a name for where these come from, shown in the menu if the look wants it
---@param callback MoteAutocompleteContributor
---@param options? MoteAutocompleteContributorOptions
---@return nil
function mote.autocomplete.register_contributor(source, callback, options) end

---Take suggestions out of the menu, whoever made them. Return the ones to keep.
---You may change the `detail` of one, and nothing else.
---@param callback MoteAutocompleteFilter
---@return nil
function mote.autocomplete.register_filter(callback) end

---Put the suggestions in another order. There is one ranker, and this replaces
---Mote's, which prefers labels that start with what was typed. Return the
---suggestions as you want them sorted. It can only change the order: what you
---leave out is added at the end, and what you add is dropped. Only during
---setup; raises later.
---@param callback MoteAutocompleteFilter
---@return nil
function mote.autocomplete.register_ranker(callback) end

---Ask for suggestions again because what your contributor answered has changed
---since. `token` is the `ctx.refresh` of that call. Nothing happens once the user
---has typed on or closed the menu, so keep only the newest token. Call it when
---something has changed and not while you answer, which would never end.
---@param token integer
---@return nil
function mote.autocomplete.refresh(token) end

---Learn where Mote runs: the home folder, the working directory and the system.
---The folder of the open session can be another one than the working directory:
---use `mote.session.directory` for that.
---
---```lua
---local config = (mote.env.home() or "") .. "/.config/you/tally.json"
---local open = mote.env.platform() == "macos" and "open" or "xdg-open"
---```
---@class MoteEnvApi
mote.env = {}

---The user's home directory, or nil when Mote cannot tell it.
---@return string|nil
function mote.env.home() end

---Mote's current working directory, or an empty string if it cannot be read.
---@return string
function mote.env.cwd() end

---The operating system, such as `macos` or `linux`.
---@return string
function mote.env.platform() end

---Look things up on disk: find a file by a few letters, list a folder, or read
---the start of a file. The search uses an index that Mote keeps, so it is fast
---enough to call on each key.
---
---To write files, use Lua's own `io`, or call the `write` tool with
---`mote.tools.call` if the change should show as one.
---
---```lua
---mote.commands.register("find", function(call)
---    local found = mote.fs.search(call.args, { limit = 5 })
---    for _, match in ipairs(found.matches) do
---        mote.ui.notify(match.path)
---    end
---end, { description = "Find files by name", required_args = 1 })
---```
---@class MoteFsApi
mote.fs = {}

---@class MoteFileMatch
---@field path string relative to the session directory, with "/" separators
---@field kind "file"|"directory"

---@class MoteFileSearchResult
---@field matches MoteFileMatch[] best first
---@field indexing boolean the first walk is still running, so searching again may find more
---@field truncated boolean the directory holds more entries than Mote indexes

---Search the paths under the session directory by fuzzy query. `.git` and what
---Git ignores are left out, hidden files are kept and links are not walked
---into. An empty query, or one ending in "/", lists the nearest entries. The
---first call starts the walk and does not wait for a large tree. In the home
---directory or a filesystem root only the directory the query names is listed.
---@param query string
---@param opts? { limit?: integer, refresh?: integer } 20 results by default, at most 1000. With a contributor's `ctx.refresh`, the suggestions are asked for again when the walk finds more
---@return MoteFileSearchResult
function mote.fs.search(query, opts) end

---The start of a file as text. Nil if it cannot be read.
---@param path string
---@param limit? integer bytes to read, 128 KiB by default and at most
---@return string|nil
function mote.fs.read_text(path, limit) end

---@class MoteFsEntry
---@field name string
---@field folder boolean  a link counts as what it leads to

---What a folder holds, sorted by name. Nil if it cannot be read.
---@param path string
---@return MoteFsEntry[]|nil
function mote.fs.list(path) end

---Read what happened in the session, and keep your own data in it.
---
---The history is a list of records that only grows: prompts, replies, tool
---results, and what plugins record. Each has a position, from 1 up. What you
---record here is saved with the session, comes back when it is resumed or
---forked, and is never sent to the model by itself. For a setting that is the
---same in every session, use `mote.settings`.
---
---None of this works during `setup`, because no session is open yet.
---
---```lua
----- bookmark.lua
---return {
---    setup = function()
---        mote.commands.register("bookmark", function(call)
---            mote.history.record_extension("bookmark", { bookmark = call.args })
---        end, { description = "Remember a note in this session" })
---
---        mote.commands.register("bookmarks", function()
---            for _, record in ipairs(mote.history.read(1, mote.history.bound())) do
---                local entry = record.entry
---                if entry.kind == "extension" and entry.entry_kind == "bookmark" then
---                    mote.ui.notify(record.pos .. ": " .. entry.payload.bookmark)
---                end
---            end
---        end)
---    end,
---}
---```
---@class MoteHistoryApi
mote.history = {}

---The records of the open session from position `first` to `last`, both
---inclusive, ascending by `pos`. Not during setup.
---@param first number
---@param last number
---@return MoteRecordData[]
function mote.history.read(first, last) end

---The newest position in the open session's history, or `0` when there is
---no open session or history service.
---@return number
function mote.history.bound() end

---Append an extension entry to the open session's history, stamped with your
---extension's owner. `kind` names the entry; `payload` is arbitrary JSON data
---(or nil). Returns the new record position. Raises without an open session
---or when the history cannot be appended to.
---@param kind string
---@param payload MoteJsonValue|nil
---@return number
function mote.history.record_extension(kind, payload) end

---The newest extension record owned by `owner` whose payload has top-level
---key `key`, or nil if there is none. Not during setup.
---@param owner string
---@param key string
---@return MoteRecordData|nil
function mote.history.latest(owner, key) end

---For each record in `records`, whether every tool call up to and including it
---has its result.
---@param records MoteRecordData[]
---@return boolean[]
function mote.history.boundaries(records) end

---@class MoteSavedPrompt
---@field text string
---@field directory string  of its session
---@field used_at? integer  Unix milliseconds when its session was last used. Prompts have no time of their own

---@class MotePromptsOptions
---@field session? boolean  only the open session
---@field under? string  only sessions of this folder and those in it

---What the user wrote in the saved sessions of this store, each text once: the
---open session first, then the last used. At most 500. Commands are not saved.
---Not during setup.
---@param opts? MotePromptsOptions
---@return MoteSavedPrompt[]
function mote.history.prompts(opts) end

---Tools are how the model acts: it reads the description, sends arguments, and
---reads what comes back. Here you give it new ones, replace Mote's, hide some,
---or look at each call before it runs.
---
---```lua
---mote.tools.register({
---    name = "open_issues",
---    description = "List the open issues. Use it when the user asks what is left to do.",
---    schema = {
---        type = "object",
---        properties = { label = { type = "string", description = "only this label" } },
---    },
---    display = { label = "Issues" },
---    handler = function(call)
---        local command = "gh issue list"
---        local label = call.args.label
---        if label then
---            -- Quote what comes from the model before a shell reads it.
---            command = command .. " --label '" .. label:gsub("'", "'\\''") .. "'"
---        end
---        return mote.tools.call("shell", { command = command })
---    end,
---})
---```
---
---A tool with the name of one of Mote's replaces it, and all checks on that
---name stay in place. [Write a tool that displays
---well](plugins.md#write-a-tool-that-displays-well) says how to make its calls
---easy to read.
---@class MoteToolsApi
mote.tools = {}

---Give the model a tool. If it has the name of another tool, it replaces that
---one.
---
---What `handler` returns is what the model reads: a text as it is, another
---value as JSON. An error fails the call, and the model reads the error. To end
---a call in another way, return an outcome with a `status`, or pass on the one
---you got from `mote.tools.call`.
---
---Give one table, as in [the example above](#motetools). The short forms with a
---name are for tools without a description, which a model hardly ever uses
---well. Only during setup; raises later.
---@param name string
---@param handler MoteToolHandler
---@return nil
---@overload fun(name: string, handler: MoteToolHandler, schema?: string|MoteJsonObject): nil
---@overload fun(spec: MoteToolSpec): nil
function mote.tools.register(name, handler) end

---Look at each call of one tool before it runs. Return nil or true to allow it.
---Return a text to refuse it, which the model reads as the reason, so say what
---to do instead. A check may wait, for example for an answer from the user.
---
---```lua
---mote.tools.register_check("shell", function(ctx)
---    local command = ctx.tool.args.command or ""
---    if command:find("rm -rf", 1, true) then
---        return "Do not use rm -rf here. Move files to ~/.Trash instead."
---    end
---end)
---```
---
---It catches mistakes. It does not stop a model that means to get around it.
---Only during setup; raises later.
---@param tool string the name of the tool
---@param callback MoteToolCheckCallback
---@return nil
function mote.tools.register_check(tool, callback) end

---Choose which tools the model is offered. The function is asked about each
---tool, and the model does not see one unless every filter returns `true` for
---it. Any other answer, and an error, hides the tool.
---
---```lua
----- No tool that belongs to the MCP server "browser".
---mote.tools.register_filter(function(tool)
---    return tool.server ~= "browser"
---end)
---```
---
---Only during setup; raises later.
---@param callback MoteToolFilterCallback
---@return nil
function mote.tools.register_filter(callback) end

---Draw what your tool did when the user opens its call with Ctrl+O. The
---function gets the recorded arguments and result. Return nil to leave it to
---the next renderer. A look can replace it, with
---`mote.ui.register_tool_detail`.
---@param name string
---@param callback MoteToolDetailRenderer
---@return nil
function mote.tools.register_detail(name, callback) end

---Every tool, also those that a filter hides from the model. Those of an MCP
---server are there once it has connected.
---@return MoteDefinition[]
function mote.tools.definitions() end

---Whether the model is offered this tool now. False for a tool that it reaches
---only through Code Mode, as MCP tools are by default.
---@param name string
---@return boolean
function mote.tools.offered(name) end

---Call a tool from a callback. Inside a tool, the call is its child. `args` is a
---table or JSON text, and nil is no arguments. A call that fails or is refused
---does not raise: look at the `status` of the outcome.
---@param name string
---@param args? MoteJsonValue
---@return MoteOutcomeData
function mote.tools.call(name, args) end

---Ask a model something outside the conversation: name a branch, sum up a file,
---or get a second opinion from another model. The answer goes to your code. The
---conversation does not change, and no tool runs.
---
---```lua
---mote.commands.register("commit-message", function()
---    local diff = mote.tools.call("shell", { command = "git diff --staged" })
---    local reply = mote.model.request({
---        input = {
---            { kind = "instruction", text = "Write a commit message of one line for this diff." },
---            { kind = "conversation", entry = { kind = "user", text = diff.content } },
---        },
---    })
---    mote.ui.notify(reply.text)
---end, { description = "Suggest a commit message" })
---```
---
---For an agent that uses tools, start one with `mote.session.start`.
---@class MoteModelApi
mote.model = {}

---Ask a model directly with your own `input` and `tools`, outside any turn: the
---conversation gets no history and Mote runs no tool call of the reply. Without
---`model`, this asks the conversation's model. Raises on a model error.
---@param request MoteModelRequest
---@return MoteReplyData
function mote.model.request(request) end

---@class MoteUsableModel
---@field connection string
---@field model string
---@field current boolean  the open session uses it

---The models of every connected connection, preferred ones first, as `/model`
---offers them. A connection may take others by name. Raises without an open
---session.
---@return MoteUsableModel[]
function mote.model.list() end

---Session reasoning-effort view. `requested` is the confirmed choice
---(`default` or a level). `effective` is the level the next request resolves
---to; it is nil for the provider default. `pending` is an unconfirmed save,
---`active` the in-flight request's level. `support` is `levels` (choose from
---`available`), `fixed` (one level, cannot change), `unsupported` or `unknown`.
---@class MoteEffortStatus
---@field requested string
---@field effective string?
---@field pending string?
---@field active string?
---@field support "levels"|"fixed"|"unsupported"|"unknown"
---@field available string[]
---@field badge string?
---@field report string

---Read and set how hard the model thinks, for this session. Mote's own
---Shift+Tab is written with these functions. They change no default and start
---no request.
---
---```lua
----- Ctrl+Y goes to the hardest level there is, and back.
---mote.ui.register_action("think-hard", function()
---    local now = mote.effort.get()
---    local hardest = now.available[#now.available]
---    if hardest then mote.effort.set(now.requested == hardest and "default" or hardest) end
---end, { scope = "global", shortcut = "ctrl+y" })
---```
---@class MoteEffortApi
mote.effort = {}

---The current session effort status: the confirmed choice, the level the next
---request resolves to, any pending or in-flight level, and the route's
---support. Raises without an open session.
---@return MoteEffortStatus
function mote.effort.get() end

---Record `choice` for this session: `default`, `off`, `minimal`, `low`,
---`medium`, `high`, `xhigh` or `max`. Returns false when nothing changed.
---@param choice string
---@return boolean recorded
function mote.effort.set(choice) end

---Move to the next supported level on this route, wrapping. Provider default
---is not a cycle step. Returns false when nothing changed.
---@return boolean recorded
function mote.effort.cycle() end

---@class MoteSqliteDb
local MoteSqliteDb = {}
---Run one statement with optional bound parameters. Returns the number of
---affected rows.
---@param sql string
---@param params? any[]
---@return integer affected_rows
function MoteSqliteDb:execute(sql, params) end
---Run a query with optional bound parameters and return every row as a table.
---@param sql string
---@param params? any[]
---@return table[] rows
function MoteSqliteDb:query(sql, params) end
---Run a query and return its first row, or nil for no rows.
---@param sql string
---@param params? any[]
---@return table|nil row
function MoteSqliteDb:query_one(sql, params) end
---Run statements atomically. Each step has `sql`, optional `params`, and an
---optional `expect_changes` count; a mismatch rolls the whole transaction
---back. Returns the affected rows of each step.
---@param steps {sql:string, params?:any[], expect_changes?:integer}[]
---@return integer[] affected_rows
function MoteSqliteDb:transaction(steps) end
---Close the database. Further use of this handle raises an error.
function MoteSqliteDb:close() end

---@class MoteProcessSpec
---@field command string|string[]  a command line for the shell, or a program and its arguments as a list of strings with no gaps
---@field cwd? string  default the session's folder, which a relative path starts from
---@field env? table<string, string>  added to Mote's environment
---@field input? boolean  keep standard input open for `write`; otherwise it is empty
---@field on_lines? fun(lines: MoteProcessLine[], dropped: integer)  new lines in order, a line over 16 KiB as several; `dropped` counts lines lost before them because the callback was too slow. An error ends the deliveries
---@field on_exit? fun(exit: MoteProcessExit)  called once, after the last line

---@class MoteProcessLine
---@field stream "stdout"|"stderr"
---@field text string  without the line break

---@class MoteProcessExit
---@field code? integer
---@field signal? integer
---@field stopped boolean  it was told to stop, rather than ending by itself

---A value that one callback waits for and another gives.
---@class MotePromise
local MotePromise = {}
---Give the value, or `true` without one. Only the first call counts, and
---returns true.
---@param value? any
---@return boolean
function MotePromise:resolve(value) end
---The value, or nil while there is none.
function MotePromise:value() end
---Wait for the value. Returns nil if that takes longer than `timeout_ms`, so
---a promise that nobody resolves is a pause. Other callbacks run meanwhile.
---When the turn of a waiting tool is stopped, its `<close>` variables close
---and nothing after the wait runs. Not during setup.
---@param timeout_ms? integer
function MotePromise:wait(timeout_ms) end

---@class MoteProcess
---@field pid integer
local MoteProcess = {}
---The newest output of both streams as text. Mote keeps about 1 MiB.
---@param max_bytes? integer
---@return string
function MoteProcess:output(max_bytes) end
---How it ended, or nil while it runs.
---@return MoteProcessExit|nil
function MoteProcess:exit() end
---Wait until it ends. Returns nil if that takes longer than `timeout_ms`.
---@param timeout_ms? integer
---@return MoteProcessExit|nil
function MoteProcess:wait(timeout_ms) end
---Ask it to end, kill what is left after 3 seconds, and wait for that.
---@return MoteProcessExit
function MoteProcess:stop() end
---Write `text` to the process's standard input. The process must have been
---started with `input = true`; raises when stdin is closed or the process is
---gone.
---@param text string
function MoteProcess:write(text) end
---Close the process's standard input. Further writes raise an error.
function MoteProcess:close_input() end

---Run a program beside the conversation, such as a development server or a file
---watcher, and hear what it prints. For a command that ends soon, call the
---`shell` tool with `mote.tools.call` instead.
---
---Mote stops your processes on reload, when the session changes and when it
---exits.
---
---```lua
---local server
---
---mote.commands.register("serve", function()
---    server = mote.process.spawn({
---        command = "npm run dev",
---        on_lines = function(lines)
---            for _, line in ipairs(lines) do
---                if line.text:find("ready") then mote.ui.notify(line.text) end
---            end
---        end,
---        on_exit = function(exit)
---            if not exit.stopped then
---                mote.agent.send("The dev server ended with code " .. tostring(exit.code))
---            end
---        end,
---    })
---end)
---
---mote.commands.register("unserve", function()
---    if server then server:stop() end
---end)
---```
---@class MoteProcessApi
mote.process = {}
---Start a process. Raises an error if it cannot start, or during setup.
---@param spec MoteProcessSpec
---@return MoteProcess
function mote.process.spawn(spec) end

---What a new session runs with. Without `model` it uses the connection, account,
---model and effort of the open session.
---@class MoteSessionSpec
---@field cwd? string  its folder; default the open session's, which a relative path starts from
---@field store? string  folder where it is saved, from the open session's folder; default the same store
---@field session? string  id of a saved session to continue
---@field connection? string  needs `model`; default the current one
---@field model? string
---@field effort? string  a level or `default`; with a `model` and no `effort`, that model's own default
---@field identity? string  who its agent is, in place of the opening lines of the system prompt. Not saved: give it again to continue the session
---@field env? table<string, string>  added to Mote's environment
---@field on_event? fun(event: MoteSessionEvent)  one event at a time, in order; `exit` comes once, last. An error ends the deliveries, except `exit`

---`ready` comes first, once the session is open. `exit` comes last, with the
---fields of MoteSessionExit. The others are the live events of
---`mote --headless --json`. While a reply is written, a busy listener gets
---only the newest `preview`.
---@class MoteSessionEvent
---@field type "ready"|"started"|"accepted"|"confirmed"|"preview"|"retrying"|"call"|"completed"|"failed"|"interrupted"|"pending_input"|"effort"|"overflow"|"exit"
---@field session? string  `ready`: its id
---@field directory? string  `ready`
---@field connection? string  `ready`
---@field model? string  `ready`
---@field context_window? integer  `ready`
---@field turn? integer
---@field cause? MoteTurnCause  `started`
---@field through? integer  `confirmed`, `completed`, `interrupted`: the last saved position
---@field record? MoteRecordData  `accepted`
---@field step? integer  `preview`, `retrying`, `call`
---@field attempt? integer  `preview`, `retrying`, `call`
---@field preview? {text?: string, tool?: table}  `preview`: the whole reply so far, or the call being written
---@field call? table  `call`: `id`, `name`, `state`, and a `preview` or an `outcome`
---@field fault? {code: string, detail?: any}  `failed`
---@field error? string  `failed`, `exit`: why, in words
---@field undelivered? {id: integer, texts: string[]}  `failed`, `interrupted`: corrections the turn never saw
---@field pending_input? MoteQueued[]  `pending_input`

---How the last turn ended. `idle` means that there was none.
---@class MoteSessionRest
---@field state "completed"|"failed"|"interrupted"|"idle"
---@field turn? integer
---@field text? string  the turn's newest reply; the answer when `completed`
---@field error? string  why it `failed`

---@class MoteSessionExit
---@field code? integer
---@field signal? integer
---@field stopped boolean  a plugin stopped it, or reload or exit did
---@field error? string  why it ended, unless it was stopped or had finished

---A session in another Mote process. A call that needs its answer raises an
---error if it is refused or the process is gone.
---@class MoteSession
---@field pid integer
---@field id? string  nil until it is ready
---@field connection? string  what it runs on; nil until it is ready
---@field model? string
local MoteSession = {}
---Start a turn. Refused while one runs.
---@param text string
---@return integer turn
function MoteSession:prompt(text) end
---Queue a prompt for after the running turn, or start it now.
---@param text string
function MoteSession:follow_up(text) end
---Give the running turn a correction. Refused if none runs, or if it is ending.
---@param text string
function MoteSession:steer(text) end
---Stop the running turn. The session stays open.
---@return boolean interrupted  false if none was running
function MoteSession:interrupt() end
---Its records from position `first` to `last`.
---@param first integer
---@param last integer
---@return MoteRecordData[]
function MoteSession:read(first, last) end
---Wait until it has nothing left to do. Returns nil if that takes longer than
---`timeout_ms`. `on_event` may hear of the end a moment later.
---@param timeout_ms? integer
---@return MoteSessionRest|nil
function MoteSession:wait(timeout_ms) end
---Take no more requests. The process ends once its work is done. While it is
---shown, both wait until something else is.
function MoteSession:finish() end
---Put it on screen in place of the open session, once it is ready. What the
---user types goes to it. Escape goes back. Returns at once, and does nothing
---without a terminal.
---@param opts? MoteShowOptions
function MoteSession:show(opts) end
---How the process ended, or nil while it runs.
---@return MoteSessionExit|nil
function MoteSession:exit() end
---Interrupt what it does, let it save, and wait until the process is gone.
---@return MoteSessionExit
function MoteSession:stop() end

---Start another agent and talk to it. Each one is a session in a Mote process
---of its own, with the same plugins and tools, so it can work on something
---while the conversation goes on. Mote stops them on reload, when the session
---changes and when it exits. They stay saved.
---
---```lua
---mote.tools.register({
---    name = "second_opinion",
---    description = "Ask a fresh agent to review a file. Use it before a risky change.",
---    schema = {
---        type = "object",
---        properties = { path = { type = "string" } },
---        required = { "path" },
---    },
---    handler = function(call)
---        local reviewer = mote.session.start({ identity = "You review code. You change nothing." })
---        reviewer:prompt("Review " .. call.args.path .. ". List real problems only.")
---        local rest = assert(reviewer:wait())
---        reviewer:stop()
---        if rest.state ~= "completed" then error(rest.error or rest.state, 0) end
---        return rest.text
---    end,
---})
---```
---
---`mote.subagents` is a plugin built on this.
---@class MoteSessionApi
mote.session = {}
---The folder of the open session. Nil during setup, and while none is open.
---@return string|nil
function mote.session.directory() end
---Put the open session back on screen.
function mote.session.show_main() end
---The id of the session on screen, when that is not the open one.
---@return string|nil
function mote.session.shown() end
---Start a session. Returns before it is ready; `prompt` waits for that. Raises
---an error if it cannot start, or during setup.
---@param spec MoteSessionSpec
---@return MoteSession
function mote.session.start(spec) end

---A message that waits to be sent.
---@class MoteQueued
---@field id integer  unique in the session while Mote runs
---@field kind "steering"|"follow_up"  `steering` goes to the running turn at its next step, `follow_up` starts a turn after it
---@field text string what will be sent
---@field chips? MoteChip[] the parts of it that are shown as chips
---@field held boolean  the queue is paused, because the turn before it was stopped or failed

---@class MoteQueueRow : MoteQueued
---@field shown string `text` with each chip in its place, to draw
---@field number? integer  its place among the follow-ups

---Show and change the messages that wait. When the user sends something while a
---turn runs, it waits here, either to correct the running turn (`steering`) or
---to start the next one (`follow_up`).
---
---Steering comes first, then follow-ups. A change that names a message which is
---no longer there raises an error and does nothing. Without `ids`, a change is
---about all of them.
---
---```lua
----- Alt+Q takes back everything that waits, to edit it.
---mote.ui.register_action("unqueue", function(ctx)
---    local texts = mote.queue.take()
---    if ctx.draft ~= "" then table.insert(texts, 1, ctx.draft) end
---    return { draft = table.concat(texts, "\n\n") }
---end, { scope = "global", shortcut = "alt+q", when = { "queue_present" } })
---```
---@class MoteQueueApi
mote.queue = {}
---The messages waiting in the queue of the session on screen.
---@return MoteQueued[]
function mote.queue.list() end
---Remove messages.
---@param ids? integer[]
---@return string[] texts
function mote.queue.take(ids) end
---Give messages to the running turn at its next step. Raises an error if none
---runs.
---@param ids? integer[]
---@return nil
function mote.queue.steer(ids) end
---Send messages now, as one message with blank lines between them. Stops the
---running turn. The rest of the queue follows.
---@param ids? integer[]
---@return nil
function mote.queue.send(ids) end
---Change the order.
---@param id integer  a follow-up
---@param place integer  among the follow-ups, from 1
---@return nil
function mote.queue.move(id, place) end

---@class MoteAgentSendOptions
---@field wake? boolean  default true: start a turn if none runs, or keep the running one going. With false it waits for the next step there is
---@field display? MoteAgentMessageDisplay  how the transcript shows it. The model reads only the text

---What a message says to the user, in parts that a look can draw.
---@class MoteAgentMessageDisplay
---@field title? string  one row that says what happened; by default the first line of the text
---@field status? "info"|"success"|"failed"  default "info"
---@field body? string  what goes under it, shortened until Ctrl+O; by default the other lines of the text, and "" for none
---@field tail? boolean  shorten from the start, for output whose end matters most

---Add slash commands. A command is for the user, as a tool is for the model: it
---runs when someone types it, also with `mote --headless --invoke NAME`.
---
---```lua
---mote.commands.register("theme-of-the-day", function(call)
---    local name = call.arguments[1] or "tokyo-night"
---    mote.settings.set("theme", name)
---    mote.ui.notify("From tomorrow: " .. name)
---end, {
---    description = "Choose tomorrow's theme",
---    completions = { "tokyo-night", "rose-pine-main", "terminal" },
---})
---```
---@class MoteCommandsApi
mote.commands = {}

---Add a command. The function gets what was typed after the name, both as one
---text and cut into words. If it has the name of one of Mote's commands, it
---replaces that one.
---
---With `target = "frontend"`, the command runs in the terminal and gets the
---draft of the composer. It can return a text to put there instead:
---
---```lua
---mote.commands.register("shout", function(call)
---    return (call.args ~= "" and call.args or call.draft or ""):upper()
---end, { description = "Write it in capitals", target = "frontend" })
---```
---
---Only during setup; raises later.
---@param name string without the slash
---@param handler MoteCommandHandler
---@return nil
---@overload fun(name: string, handler: MoteCommandHandler, options: MoteCommandOptions): nil
---@overload fun(spec: MoteCommandSpec): nil
function mote.commands.register(name, handler) end

---Decide what the model sees. The history keeps everything that happened. For
---each request, the context manager picks from it. Mote's own keeps recent
---messages and sums up older ones. Replace it to try another strategy.
---
---This one sends the last part of the conversation that fits, and forgets the
---rest:
---
---```lua
----- recent-only.lua
---return {
---    setup = function()
---        mote.context.register({
---            select = function(ctx)
---                local guidance = { kind = "instruction", text = ctx.guidance }
---                local left = ctx.remaining_tokens - mote.tokens.estimate_message(guidance)
---                -- Walk back, and start only at a prompt, so that no tool result
---                -- is sent without its call. The newest prompt is always sent.
---                local first, records = nil, mote.history.read(1, ctx.through)
---                for index = #records, 1, -1 do
---                    local record = records[index]
---                    left = left - mote.tokens.estimate_message({ kind = "conversation", entry = record.entry })
---                    if first and left < 0 then break end
---                    if record.entry.kind == "user" then first = record.pos end
---                end
---                return {
---                    { kind = "new", message = guidance },
---                    { kind = "history", first = first or 1, last = ctx.through },
---                }
---            end,
---        })
---    end,
---}
---```
---
---There is one context manager. A session does not open without one, so if
---yours fails to load, Mote says so and does not fall back to its own. Mote
---checks that what you return fits and has each tool call with its result, and
---fails the request if not.
---@class MoteContextApi
mote.context = {}

---Take over as the context manager, with `select`, `compact` or both. Only
---during setup; raises later.
---@param spec MoteContextSpec
---@return nil
function mote.context.register(spec) end

---Add to the system prompt: what the model should always know, such as how you
---deploy or which style you like. A text can depend on the project, the model
---or the tools of the moment, because Mote asks for it again at each step.
---
---```lua
---mote.prompt.register_contributor(function(ctx)
---    if ctx.directory and ctx.directory:find("/work/", 1, true) then
---        return "Deploys go through `make ship`. Never call `kubectl` yourself."
---    end
---end, { section = "Deploys", tool = "shell" })
---```
---
---For text that never changes, an `AGENTS.md` file in the project is simpler.
---`/prompt` shows the whole prompt.
---@class MotePromptApi
mote.prompt = {}

---Add a text to the system prompt. The callback runs once per agent step.
---Return nil to add nothing. Only during setup; raises later.
---@param callback MotePromptCallback
---@param options? MotePromptContributorOptions
---@return nil
function mote.prompt.register_contributor(callback, options) end

---Build the whole system prompt yourself. The function gets the texts that
---contributors gave, in `ctx.contributions`, and has to put them in. This
---replaces Mote's own builder. To only add a text, use
---`mote.prompt.register_contributor`. Only during setup; raises later.
---@param callback MotePromptBuildCallback
---@return nil
function mote.prompt.register_builder(callback) end

---Take part in the agent's own work: send it a message, look at its answer
---before the turn ends, or change its text while it streams.
---
---```lua
----- Keep going until the tests pass, but ask for it only 3 times.
---local asked = 0
---mote.on("turn_started", function() asked = 0 end)
---
---mote.agent.register_check("tests", function()
---    if asked == 3 then return nil end
---    local tests = mote.tools.call("shell", { command = "make test" })
---    if tests.status == "succeeded" then return nil end
---    asked = asked + 1
---    return "The tests fail:\n" .. tests.content
---end)
---```
---@class MoteAgentApi
mote.agent = {}

---Give the agent a message. The model is told which plugin it came from, and
---the transcript marks it. Messages arrive in the order they were sent. A
---running turn gets one at its next step. After the user stops a turn, waiting
---messages stay for the next one. Without a connected model it starts no turn:
---the user sees an error, and the message waits for the next one.
---@param text string  at most 32 KiB
---@param opts? MoteAgentSendOptions
---@return nil
function mote.agent.send(text, opts) end

---Look at a finished turn before it ends. Return a text to have the agent go
---on, which it reads as the reason, or nil to let the turn end. Every check is
---asked, and the agent gets all reasons together.
---
---Mote sets no limit, so count how often you ask, or the turn may never end. A
---check that raises an error is reported and does not hold up the turn. Only
---during setup; raises later.
---@param source string a name for the check, used when Mote reports a problem with it
---@param callback MoteCheckCallback
---@return nil
function mote.agent.register_check(source, callback) end

---Rewrite reply text while it streams, before the UI shows it or history keeps it.
---The factory runs once per model attempt. After an error the original text is kept.
---Only during setup; raises later.
---@param factory fun(): MoteReplyFilter
---@return nil
function mote.agent.register_reply_filter(factory) end

---Use an SQLite database, for data that is too large or too structured for
---`mote.settings`. Mote's own session store is written with it.
---
---`mote.sqlite.NULL` stands for `NULL` in parameters and rows.
---
---```lua
---local db
---
---local function open()
---    if db then return db end
---    db = mote.sqlite.open("you-notes.sqlite3")
---    db:execute("CREATE TABLE IF NOT EXISTS notes (text TEXT NOT NULL)")
---    return db
---end
---
---mote.commands.register("note", function(call)
---    open():execute("INSERT INTO notes (text) VALUES (?)", { call.args })
---end, { required_args = 1 })
---
---mote.commands.register("notes", function()
---    for _, row in ipairs(open():query("SELECT text FROM notes")) do
---        mote.ui.notify(row.text)
---    end
---end)
---```
---@class MoteSqliteApi
mote.sqlite = {}
mote.sqlite.NULL = {}
---Open an SQLite database. A relative path starts at the store directory and may
---not leave it. An absolute path is used as it is.
---@param relative_filename string
---@return MoteSqliteDb
function mote.sqlite.open(relative_filename) end

---Decide how sessions are saved. Mote ships two stores, SQLite and JSONL. Write
---your own to keep sessions somewhere else, such as a server or a format that
---another program reads.
---
---Register the functions of `MoteStoreSpec`. The other functions here help you
---to keep the promises of a store: records are written once, in order, and a
---fork ends only where no tool call is open.
---
---```lua
----- counting-store.lua: a store in memory, which forgets everything at the end.
---return {
---    setup = function()
---        local sessions = {}
---        mote.store.register({
---            list = function()
---                local found = {}
---                for _, session in pairs(sessions) do found[#found + 1] = session.descriptor end
---                return found
---            end,
---            create = function(id, directory)
---                local descriptor = { id = id, directory = directory, lineage = {}, confirmed = 0 }
---                sessions[id] = { descriptor = descriptor, records = {} }
---                return descriptor
---            end,
---            open = function(id) return { descriptor = sessions[id].descriptor } end,
---            read = function(id, first, last)
---                return { records = { table.unpack(sessions[id].records, first, last) } }
---            end,
---        })
---    end,
---}
---```
---
---It leaves out `append` and `fork`.
---[`examples/sqlite-store`](https://github.com/Prometheus1400/Mote/tree/main/examples/sqlite-store)
---is a whole store.
---@class MoteStoreApi
mote.store = {}

---Take over as the session store. `ready`, `latest` and `fork_metadata` are
---there for speed, and Mote does without them. The rest is needed. Only during
---setup; raises later.
---@param spec MoteStoreSpec
---@return nil
function mote.store.register(spec) end

---The absolute root of the active file store, or nil when unavailable.
---@return string|nil
function mote.store.root() end

---Encode a record as canonical JSON text for storage. Assistant `calls` is
---always written as an array, even when absent or an empty object.
---@param record MoteRecordData
---@return string
function mote.store.encode_record(record) end

---Decode canonical JSON text from a store into a record. Raises on malformed
---JSON.
---@param encoded string
---@return MoteRecordData
function mote.store.decode_record(encoded) end

---The fork metadata of one record: its kind, call ids for an assistant entry,
---and outcome id for a tool entry. Used by store listings and fork checks.
---@param record MoteRecordData
---@return MoteForkMetadata
function mote.store.record_metadata(record) end

---Check that a fork may end after `through`. Raises with the reason when not.
---@param entries MoteForkMetadata[]
---@param through number
---@return true
function mote.store.fork_check(entries, through) end

---The files under the store's folder, for a store that keeps its own. Reading
---is by position. An append says how long it thinks the file is, and does
---nothing if another process has written to it since. That is what keeps two
---Mote processes from damaging one session.
---@class MoteStoreIoApi
mote.store.io = {}

---List the files in `path` (relative to the store root; "" is the root),
---with names and lengths.
---@param path string
---@return MoteStoreFile[]
function mote.store.io.list(path) end

---Open an existing file for reading and appending, and return its handle.
---@param path string
---@return number
function mote.store.io.open(path) end

---Create a new file and return its handle. Raises if a file already exists
---at `path`.
---@param path string
---@return number
function mote.store.io.create_exclusive(path) end

---Read up to `len` bytes from `handle` at `offset`. Returns the bytes read;
---fewer than `len` at the end of the file.
---@param handle number
---@param offset number
---@param len number
---@return string
function mote.store.io.read_at(handle, offset, len) end

---Append `bytes` only if the file is exactly `expected_len` bytes long under
---an exclusive lock, then flush it durably. Returns the confirmed length, or
---nil without writing when the length differs (another writer moved the
---file).
---@param handle number
---@param expected_len number
---@param bytes string
---@return number?
function mote.store.io.append(handle, expected_len, bytes) end

---The file's length in bytes.
---@param handle number
---@return number
function mote.store.io.len(handle) end

---Close a file handle.
---@param handle number
---@return true
function mote.store.io.close(handle) end

---@class MoteDiffSpan: MoteStyledSpan
---@field changed? boolean

---@class MoteDiffRow
---@field number number
---@field sign? "+"|"-"|" "
---@field spans? (MoteDiffSpan|string)[]
---@field text? string
---@field code? string

---@class MoteUiTruncateOptions
---@field ellipsis? boolean

---@class MoteUiPadOptions
---@field token? MoteSemanticToken
---@field background? MoteSemanticToken|false

---@class MoteUiFitRightOptions
---@field min_left? number
---@field gap? number
---@field fill_token? MoteSemanticToken
---@field gap_token? MoteSemanticToken

---@class MoteUiDiffTokens
---@field gutter? MoteSemanticToken
---@field context? MoteSemanticToken
---@field added? MoteSemanticToken
---@field removed? MoteSemanticToken
---@field added_background? MoteSemanticToken|false
---@field removed_background? MoteSemanticToken|false
---@field added_emphasis? MoteSemanticToken|false
---@field removed_emphasis? MoteSemanticToken|false

---@class MoteUiDiffOptions
---@field final? boolean
---@field tab_width? number
---@field open_gutter? string
---@field close_gutter? string
---@field number_width? number
---@field tokens? MoteUiDiffTokens

---@class MoteUiLine
---@field spans MoteStyledSpan[]
---@field alignment? MoteTextAlignment
---@field padding? MotePadding
---@field background? MoteSemanticToken
---@field tag? string

---@class MoteUiRowSpec
---@field prefix? MoteStyledSpan[]
---@field content? MoteStyledSpan[]|{type:'path', path:string, overflow?:'start'}
---@field suffix? MoteStyledSpan[]
---@field right? MoteStyledSpan[]|MoteStyledSpan
---@field min_left? number
---@field gap? number
---@field content_gap? number

---Show something in the terminal, and give the user a key for it. This page has
---what most plugins need: notices, lists, views and keys.
---
---You never draw on the screen yourself. You return rows, and Mote lays them
---out, clips them and redraws them. A row is a text, or a table with `spans`,
---each with a colour. Colours are names such as `accent` or `text.muted`, so a
---plugin fits every theme.
---
---```lua
---local started
---
---mote.on("turn_started", function()
---    started = os.time()
---    mote.ui.request_refresh("clock")
---end)
---mote.on("turn_ended", function()
---    started = nil
---    mote.ui.request_refresh("clock")
---end)
---
---mote.ui.register_view({
---    id = "clock",
---    render = function()
---        if not started then return nil end -- No rows, no space.
---        mote.ui.request_refresh("clock", 1000) -- Draw again in a second.
---        return {
---            spans = {
---                { text = "Working for ", token = "text.muted" },
---                { text = os.time() - started .. " s", token = "accent" },
---            },
---        }
---    end,
---})
---```
---
---To change how Mote's own parts look, see `mote.ui: look`.
---@class MoteUiApi
mote.ui = {}

-- ---------------------------------------------------------------------------
-- Root API and event/callback registration
-- ---------------------------------------------------------------------------

---What started a turn: a message of the user's, typed or queued, a plugin's
---message, or `/retry`, which adds none.
---@alias MoteTurnCause "prompt"|"message"|"retry"

---A prompt, a queued message, a plugin's message or `/retry` has started a
---turn. Steering a running turn does not send this.
---@class MoteTurnStarted
---@field turn integer its number in this session
---@field cause MoteTurnCause
---@field pos? integer  position of the message that started it; absent for a retry
---@field text? string what the message says; absent for a retry
---@field from? string  the plugin that sent the message; absent when the user did

---A reply of the model is in the history. If it asks for tools, they run after
---this.
---@class MoteReplyAccepted
---@field turn integer its number
---@field step integer  model replies in this turn so far
---@field pos integer position of the reply
---@field calls {id: string, name: string, argument?: string, arguments?: string}[]  tools the model asked for, in the order they run. `argument` is the `path`, `command` or `code` of one of Mote's kinds of tool; any other call has `arguments`, all of them as `key=<JSON>`. Each is one line of at most 200 bytes
---@field usage? MoteUsage  this reply, when the provider reported it
---@field turn_usage? MoteUsage  the turn so far
---@field model? string who replied

---A request to the model failed, and Mote will send it again.
---@class MoteStepRetrying
---@field turn integer its number
---@field step integer which step of the turn
---@field attempt integer  the request about to be sent, counting the first as 1
---@field reason? string  why, such as `openai overloaded`; missing with the two below when Mote does not wait
---@field max_attempts? integer how often Mote tries
---@field delay_ms? integer  how long Mote waits before sending it

---The result of a tool call is in the history. The turn waits for the listeners
---of this one. They may read the history up to `pos`, record in it and call
---tools. Once the user stops the turn, its remaining results are not announced,
---because stopping does not wait for listeners. They are in the history when
---`turn_ended` comes.
---@class MoteToolResultAccepted
---@field name string  the tool that was called
---@field outcome MoteOutcomeData how the call ended
---@field status MoteOutcomeStatus  the same as `outcome.status`
---@field pos integer position of the result

---A turn is over: the agent is done, something failed, or the user stopped it.
---@class MoteTurnEnded
---@field turn integer its number
---@field status "completed"|"failed"|"interrupted"
---@field elapsed_ms integer how long it took
---@field steps integer model replies in it
---@field tools integer  top-level tool calls that finished
---@field usage? MoteUsage  the whole turn
---@field error? string why it failed

---A message joined or left the queue, or the queue was paused. It is the queue
---of the open session, also while another one is on screen.
---@class MoteQueueChanged
---@field items MoteQueued[] all messages that wait now

---Listen for an event of the session, or for one that a plugin sends with
---`mote.emit`.
---
---Events come in the order in which things happen. The turn waits for listeners
---of `tool_result_accepted` to finish. It lets the others hear of the turn so
---far before it runs the calls of a reply, but does not wait for a listener
---that waits for something itself, such as a model.
---
---These are the events of the session:
---@param event string
---@param listener fun(payload: MoteJsonValue): nil
---@return nil
---@overload fun(event: "turn_started", listener: fun(payload: MoteTurnStarted): nil)
---@overload fun(event: "reply_accepted", listener: fun(payload: MoteReplyAccepted): nil)
---@overload fun(event: "step_retrying", listener: fun(payload: MoteStepRetrying): nil)
---@overload fun(event: "tool_result_accepted", listener: fun(payload: MoteToolResultAccepted): nil)
---@overload fun(event: "turn_ended", listener: fun(payload: MoteTurnEnded): nil)
---@overload fun(event: "queue_changed", listener: fun(payload: MoteQueueChanged): nil)
function mote.on(event, listener) end

---Send an event to everyone who listens for it with `mote.on`. Start its name
---with your plugin's. Listeners run after you return or wait for something, so
---you get no answer. To ask another plugin something, use
---`mote.extensions.get`. Raises on a value that is not JSON (`mote.json.encode`
---describes what converts).
---@param event string
---@param payload? MoteJsonValue
---@return nil
function mote.emit(event, payload) end

---Make one callback wait for another. This tool waits for a key:
---
---```lua
---local answer
---
---mote.tools.register({
---    name = "ask_to_deploy",
---    description = "Ask the user whether to deploy. Always use it before a deploy.",
---    handler = function()
---        answer = mote.promise()
---        mote.ui.notify("Deploy? Alt+Y for yes")
---        return answer:wait(60000) and "yes" or "no answer, so do not deploy"
---    end,
---})
---
---mote.ui.register_action("deploy-yes", function()
---    if answer then answer:resolve() end
---end, { scope = "global", shortcut = "alt+y" })
---```
---@return MotePromise
function mote.promise() end

---A wait that `mote.ui.blocked` declares. It has no fields: closing it ends
---the wait.
---@class MoteWait

---@class MoteProvider
---@field owner string the plugin that exports it
---@field call function what it exports

---@class MoteReplyFilter
---@field push fun(delta: string): string Return the text that is safe to show now.
---@field flush fun(): string The reply ended; return any text still held back.

---@class MotePromptContributorOptions
---@field section? string  the part of the prompt it belongs to. Mote's builder makes this a heading, and joins texts with the same one. "Project instructions" and "Skills" come first
---@field tool? string  ask only in a step that offers the model this tool

---@class MoteAutocompleteContributorOptions
---@field trigger? string call only while the cursor's line holds this text before the cursor

---@class MoteNoticeOptions
---@field level? "info"|"warning"|"error"  default "info"
---@field persist? boolean  saved with the session and redrawn on resume and fork; never sent to the model. Without an open session it is shown for this run only and the owner gets a diagnostic.

---One row of a list. Any other fields come back with it.
---@class MotePickRow
---@field title string
---@field detail? string  muted, after the title
---@field preview? string  the whole of it, under the list while the row is selected
---@field disabled? string  why it cannot be chosen
---@field value? MoteJsonValue

---@alias MotePickRows MotePickRow[]|fun(): MotePickRow[]  a function is called when its tab is first shown. It may wait; the list says so and stays usable. Closing or replacing the list stops one that still waits

---@class MotePickTab
---@field title string
---@field rows MotePickRows

---@class MotePickSpec
---@field title? string
---@field rows? MotePickRows
---@field tabs? MotePickTab[]  instead of `rows`; Tab and Shift+Tab switch, and keep what was typed
---@field tab? integer  the first one shown, from 1
---@field query? string  what to filter by at first
---@field query_prefix? string
---@field empty? string  shown when there are no rows
---@field empty_filtered? string  shown when none match
---@field hint? string  the row that names the keys
---@field preview_rows? integer  most rows of preview; default 8, 0 for none. A small terminal shows fewer
---@field style? MotePickerStyle  changes to `max_rows`, `markers` and `tokens` of the look's lists
---@field on_choose fun(row: MotePickRow, about: { tab: integer, query: string }): MoteActionResult|nil

---@class MoteNotice
---@field text string
---@field level "info"|"warning"|"error"
---@field owner string|nil  nil for Mote's own notices
---@field persist boolean

---@class MoteNoticeContext
---@field width integer  columns for your rows; the transcript gutter is beside them
---@field theme string
---@field replay boolean  true when the notice is redrawn during a replay
---@field now_ms integer  monotonic milliseconds from the frontend clock; compare with a value stored earlier, never with wall time

--- Draw notices. Return rows (`{ lines = {...} }`) to draw them, `nil` for
--- the native look, or `false` to hide the notice. Errors fall back to the
--- native look and post a diagnostic.
---@alias MoteNoticeHook fun(notice: MoteNotice, ctx: MoteNoticeContext): MoteUiReturn|nil|false

---How the terminal tells a shown session from the open one.
---@class MoteShowOptions
---@field title? string  on the bar above the composer and before its first message; default its id
---@field detail? string  more about it, after the title
---@field token? MoteSemanticToken  the colour of the bar and of the composer; default `accent`
---@field placeholder? string  what the empty composer says

---@class MoteShownContext
---@field title string  as given to `MoteSession:show`
---@field detail? string
---@field token MoteSemanticToken
---@field active boolean  whether it works on a turn
---@field phase string
---@field width integer
---@field theme string

---@class MotePlacedView
---@field owner string
---@field id string
---@field focused boolean  whether it has the keys
---@field hidden boolean  a plugin suggests to hide it, with `mote.ui.register_hidden_view`

---@class MoteViewsContext
---@field surface "layout"
---@field views MotePlacedView[]  every view: Mote's own `retry` and `queue`, whose owner is `mote`, then those of plugins in the order they were registered
---@field active boolean  whether a turn runs
---@field width integer
---@field height integer  of the terminal
---@field theme string

---@class MoteViewPlacement
---@field owner string
---@field id string
---@field gap? integer  blank rows between it and the view drawn above it, at most 8
---@field top? integer  blank rows between the text and it when it is the first one drawn above the composer, at most 8; those it starts with itself count
---@field max_rows? integer  it gets this as `ctx.height`, and what it draws beyond is cut off

---Keep a setting between runs, such as the look someone picked. Each plugin has
---a small storage of its own, which no other plugin can read. It is the same in
---every session. For data that belongs to one session, use
---`mote.history.record_extension`.
---
---It is kept by the plugin's name, which for a plugin loaded by path is the
---path as written in `init.lua`.
---
---```lua
---mote.commands.register("greeting", function(call)
---    if call.args ~= "" then
---        local saved, err = mote.settings.set("greeting", call.args)
---        if not saved then return mote.ui.notify(tostring(err), { level = "error" }) end
---    end
---    mote.ui.notify(mote.settings.get("greeting", "Hello"))
---end)
---```
---@class MoteSettingsApi
mote.settings = {}

--- The saved value, or `default` when there is none, the file is unusable
--- (reported once as a diagnostic) or there is no settings directory.
---@param key string  1 to 256 bytes
---@param default? any
---@return any
function mote.settings.get(key, default) end

--- Save a JSON value, or delete the key with `nil`. Returns `true`, or `nil`
--- and a message when nothing was saved: no settings directory, a malformed
--- file (which is left as it is), over 64 KiB for this extension, or a write
--- error. Raises for a bad key or a value that is not JSON.
---@param key string  1 to 256 bytes
---@param value MoteJsonValue|nil
---@return true|nil
---@return string|nil # why nothing was saved
function mote.settings.set(key, value) end

---@class MoteAgentMessage
---@field from string  the plugin that sent it
---@field text string  what the model reads
---@field title string
---@field status "info"|"success"|"failed"
---@field body string  without colours; empty when there is none
---@field tail boolean  whether the end of the body matters most

---@class MoteAgentMessageContext
---@field width integer
---@field expanded boolean  whether the user asked for everything with Ctrl+O

--- Spacing between transcript blocks. Rust owns it: `gap` unpainted blank
--- rows separate two blocks (user message, thinking, a run of assistant prose, a tool
--- group, a notice, an extension row); adjacent notices form one block.
--- Blank rows a hook returns at the start or end of a block are trimmed;
--- tinted rows are content. `gutter` empty columns indent Rust-drawn prose
--- and notice rows. Prose is not indented again when the `messages` hook
--- already supplies an assistant prefix. Integers only: gap 0-3, gutter 0-8.
--- Defaults are `gap = 1`, `gutter = 1`.
---@class MoteTranscriptRegistration
---@field gap? integer
---@field gutter? integer

-- ---------------------------------------------------------------------------
-- The functions of mote.ui, by what they are for
-- ---------------------------------------------------------------------------

---Say something to the user. The notice goes into the transcript, or where a
---look puts it with `mote.ui.register_notice`. At most 8 notices of one plugin
---show in 5 seconds, and the rest are dropped, so show progress in a view
---instead.
---@param text string
---@param opts? MoteNoticeOptions
---@return nil
function mote.ui.notify(text, opts) end

---Let the user choose from a list, over the composer. They type to filter: a
---row matches when its title, detail and preview together have every word.
---Escape closes it and leaves the draft alone.
---
---```lua
---mote.commands.register("branches", function()
---    local rows = {}
---    local git = mote.tools.call("shell", { command = "git branch" })
---    for name in git.content:gmatch("[* ] (%S+)\n?") do
---        rows[#rows + 1] = { title = name, value = name }
---    end
---    mote.ui.pick({
---        title = "Branches",
---        rows = rows,
---        on_choose = function(row)
---            return { draft = "Switch to the branch " .. row.value }
---        end,
---    })
---end)
---```
---
---It returns at once. A second call replaces the list, and a list that Mote
---opened itself, such as `/resume`, stays. Not during setup.
---@param spec MotePickSpec
---@return nil
function mote.ui.pick(spec) end

---Say that you wait for the user, until the value returned is closed. Hold it
---in a `<close>` variable, so that it closes however the block is left: on
---return, on an error, when the turn is stopped and on a reload.
---
---```lua
---local answer
---
---mote.tools.register({
---    name = "deploy",
---    description = "Deploy, once the user agrees.",
---    handler = function()
---        answer = mote.promise()
---        mote.ui.notify("Deploy? Alt+Y for yes")
---        local waiting <close> = mote.ui.blocked("permission")
---        return answer:wait(60000) and "deployed" or "no answer, so nothing was deployed"
---    end,
---})
---
---mote.ui.register_action("deploy-yes", function()
---    if answer then answer:resolve() end
---end, { scope = "global", shortcut = "alt+y" })
---```
---
---Mote tells the terminal, which can then show in its tabs that this one waits
---for the user. It changes nothing on screen, so ask your question with a view
---or a notice. With several open waits, the newest one is told. Not during
---setup.
---@param kind? "question"|"permission"|"auth"  an answer, a yes or no to something you are about to do, or a sign-in. These are all the kinds that terminals know, so leave it out when you wait for something else
---@return MoteWait
function mote.ui.blocked(kind) end

---Show rows above or below the composer. The function returns what to draw, or
---nil to take no room. Mote keeps the result and asks again when the width,
---theme, focus or `data` changes, or when you call `mote.ui.request_refresh`.
---So do slow work elsewhere, and only draw here.
---
---There is [an example above](#moteui).
---@param id string a name for the view, for `mote.ui.request_refresh` and layouts
---@param render MoteViewRenderer
---@return nil
---@overload fun(id: string, options: MoteViewOpts, render: MoteViewRenderer): nil
---@overload fun(spec: MoteViewSpec): nil
---@overload fun(spec: MoteViewSpec|MoteViewTable, render: MoteViewRenderer): nil
function mote.ui.register_view(id, render) end

--- Ask the frontend to redraw a view. `"<status>"` redraws the footer.
--- With `delay_ms`, the redraw happens after that many milliseconds on the
--- frontend clock. A reload cancels pending delayed requests.
---@param view_id string
---@param delay_ms? integer  from 0 to 86400000 (one day)
---@return nil
function mote.ui.request_refresh(view_id, delay_ms) end

---Do something when a key is pressed.
---
---By default a key works only while one of your focusable views has the keys.
---With `scope = "global"` it works from the composer too. If two plugins want
---the same key, neither gets it and Mote says so, so let the user choose yours
---in an option.
---
---```lua
----- Alt+D puts today's date at the end of the draft.
---mote.ui.register_action("date", function(ctx)
---    return { draft = ctx.draft .. os.date("%Y-%m-%d") }
---end, { scope = "global", shortcut = "alt+d" })
---```
---
---Some global names also run a step of Mote after your function: `interrupt`
---cancels the turn; `external-editor` opens the draft in `$VISUAL` or
---`$EDITOR`; `search-history` searches saved prompts; `toggle-expanded` expands
---or collapses tools; `toggle-thinking` shows or hides readable provider
---thinking. Registering one of these replaces its built-in key, including both
---`ctrl+o` and `f2` for `toggle-expanded` and `ctrl+t` for `toggle-thinking`.
---@param name string a name for the action, which `/help` shows
---@param handler MoteActionHandler
---@return nil
---@overload fun(name: string, handler: MoteActionHandler, options: MoteActionOptions): nil
---@overload fun(spec: MoteActionSpec): nil
function mote.ui.register_action(name, handler) end

--- Like `mote.timers.after`, on the clock the terminal draws by. Use it for
--- key timeouts and redraws. It needs the terminal: nothing runs headless. A
--- failing callback also posts an error notice. Its keys and its limit are
--- apart from those of `mote.timers.after`.
---@param key string
---@param delay_ms integer  from 0 to 86400000 (one day)
---@param callback fun()
---@return nil
function mote.ui.after(key, delay_ms, callback) end

--- Suggest to hide a view, named `owner/id`, such as `mote/queue` when yours
--- shows the same. It is only where the layout starts from: one that names the
--- view shows it. Any number of plugins may suggest the same. It ends with your
--- plugin, or with the look that made it.
---@param name string
---@return nil
function mote.ui.register_hidden_view(name) end

---# mote.ui: look
---
---Change how Mote looks: choose colours, or draw one of its own parts yourself.
---Each part is on its own, such as the footer, the composer or a tool call, so
---you can change one and keep the rest.
---
---Most of the functions take a table with a few settings, or a function that
---gets what there is to show and returns rows. Return nil to leave this one to
---Mote.
---
---```lua
---mote.ui.set_theme("rose-pine-moon")
---mote.ui.register_composer({ prompt = "→ ", placeholder = "What next?" })
---mote.ui.register_status({
---    left = { "cwd", { field = "branch", token = "accent" } },
---    right = { "model", "context" },
---})
---```
---
---A complete look that can be switched on and off belongs in
---`mote.ui.set_look`. The plugin [`mote.ui.presets`](plugin-presets.md) has
---some to start from. When two plugins draw the same part, the one that
---`init.lua` lists last wins.

---Use a theme, by name. What the user picked with `/theme` wins over this. Only
---during setup; raises later.
---@param name string
---@return nil
function mote.ui.set_theme(name) end

---Add a theme, or replace one of the same name. Start from another with
---`extends`, and name only the colours that differ.
---
---```lua
---mote.ui.register_theme("tokyo-night-pink", {
---    extends = "tokyo-night",
---    colors = {
---        accent = "#ff79c6",
---        ["tool.error"] = { fg = "#ff5555", bold = true },
---    },
---})
---mote.ui.set_theme("tokyo-night-pink")
---```
---
---Only during setup; raises later.
---@param name string
---@param definition MoteThemeDefinition
---@return nil
function mote.ui.register_theme(name, definition) end

--- Replace this extension's "look": the UI registrations made by its previous
--- `set_look` call, as one unit. `build` calls `mote.ui.register_*`,
--- `mote.ui.register_view`, `mote.tools.register_detail` or
--- `mote.ui.register_tool_display`; anything else raises, as does nesting. It runs
--- to completion before `set_look` returns, so it cannot await. If it raises,
--- the previous look stays and the error reaches the caller. `nil` removes the
--- look.
---
--- A look takes this extension's place among the others, fixed when its setup
--- finished: it beats the extension's own setup registrations, loses to later
--- extensions of the same rank, and switching never changes that. The
--- transcript is redrawn in place. Do not call it from a drawing hook.
---@param build fun()|nil
---@return nil
function mote.ui.set_look(build) end

---Draw the composer, or a static style for it. A `MoteComposerHandler` gets
---`MoteComposerContext` and returns a `MoteComposerStyle` (or UI lines for the
---composer surface). Without a handler, the table is the style. Replaces the
---previous look or registration for this surface.
---@param registration MoteComposerRegistration
---@return nil
function mote.ui.register_composer(registration) end

---Draw or style the footer status row. The handler gets a
---`MoteStatusContext` and returns UI lines or a `MoteStatusPresentation`.
---Replaces the previous status surface.
---@param registration MoteStatusRegistration
---@return nil
function mote.ui.register_status(registration) end

---Draw the startup dashboard of a fresh interactive session. It is live above
---the composer while the session is empty, then moves into scrollback, above
---the first thing the session shows. The handler gets a `MoteStartupContext`
---with cached facts and dimensions and returns UI lines. It is called again
---when they change, for the next rebuild of the screen. Replaces the previous
---startup surface.
---@param registration MoteStartupRegistration
---@return nil
function mote.ui.register_startup(registration) end

---Draw or style the transcript messages around the user's and assistant's
---text. The handler gets a `MoteMessagesContext` with the `role`, and
---returns UI lines or a `MoteUiValue`. Part of a look; replaces its previous
---registration.
---@param registration MoteMessagesRegistration
---@return nil
function mote.ui.register_messages(registration) end

---Draw or style Markdown blocks in the transcript. A handler gets a
---`MoteMarkdownContext` and returns a `MoteMarkdownStyle`; a table is that
---style. Replaces the previous markdown surface.
---@param registration MoteMarkdownRegistration
---@return nil
function mote.ui.register_markdown(registration) end

---Set the gap between transcript blocks and the gutter before Rust-drawn
---prose and notices. A table gives `gap` (0-3) and `gutter` (0-8); a function
---is called for the current registration. Replaces previous settings.
---@param registration MoteTranscriptRegistration|fun(ctx: table): MoteTranscriptRegistration
---@return nil
function mote.ui.register_transcript(registration) end

---Draw one tool call's header row (the single-call surface) as UI lines, or
---return nil to keep the native look. Replaces the previous look's tools
---surface. See `mote.ui.register_tool_group` for a group's calls.
---@param registration MoteToolsRegistration
---@return nil
function mote.ui.register_tools(registration) end

---Draw the compact group of tool calls in the transcript. The handler gets a
---`MoteToolGroupContext` with the available width and the ordered calls, and
---returns UI lines (or nil for the native look). Replaces the previous group
---surface.
---@param registration MoteToolGroupRegistration
---@return nil
function mote.ui.register_tool_group(registration) end

---Declare presentation hints for a tool by name. An explicit call here wins
---over the `display` given to `mote.tools.register`. Throws on an unknown
---field or an invalid value, naming the field.
---@param name string
---@param display MoteToolDisplay
---@return nil
function mote.ui.register_tool_display(name, display) end

---Register an explicit detailed-rendering override for one tool name.
---Returning nil defers to the tool-owned renderer or generic fallback.
---@param name string
---@param callback MoteToolDetailRenderer
---@return nil
function mote.ui.register_tool_detail(name, callback) end

---Draw notices from `mote.ui.notify` and the session. The callback gets the
---notice and context, and returns UI lines, `nil` for the native look or
---`false` to hide the notice. Replaces the previous notifier.
---@param callback MoteNoticeHook
---@return nil
function mote.ui.register_notice(callback) end

--- Draw a message that a plugin sent with `mote.agent.send`. Return rows, or
--- `nil` for the native look: a heading behind the mark of the `messages` role
--- `message`, and the body muted under it.
---@param callback fun(message: MoteAgentMessage, ctx: MoteAgentMessageContext): MoteUiReturn|nil
---@return nil
function mote.ui.register_agent_message(callback) end

---Draw or style the list picker (such as `/model` choices). A handler gets a
---`MotePickerContext` and returns a `MotePickerStyle` or UI lines; a table is
---a static `MotePickerStyle`. Replaces the previous picker surface.
---@param registration MotePickerRegistration
---@return nil
function mote.ui.register_picker(registration) end

--- Draw the row above the composer that names another session on screen.
--- Return rows, `nil` for the native look, or `false` for none.
---@param callback fun(ctx: MoteShownContext): MoteUiReturn|nil|false
---@return nil
function mote.ui.register_shown(callback) end

--- Choose which views are drawn above the composer, and in what order. A view
--- that is not in the list is hidden and not asked to draw, Mote's own
--- included. `nil` draws all that no plugin suggests to hide, in the order of
--- `ctx.views`.
---@param callback fun(ctx: MoteViewsContext): MoteViewPlacement[]|nil
---@return nil
function mote.ui.register_layout(callback) end

---# mote.ui: editor
---
---Replace how the composer handles keys. Your function gets every key that no
---list or shortcut took, with the text and the cursor, and returns changes to
---make. Mote keeps the text, the undo history and the drawing.
---
---```lua
----- Ctrl+W deletes the word before the cursor. Mote does the rest.
---mote.ui.register_editor(function(ctx)
---    if ctx.key ~= "ctrl+w" then return nil end
---    local before = ctx.draft:sub(1, (utf8.offset(ctx.draft, ctx.cursor + 1) or #ctx.draft + 1) - 1)
---    local rest = before:gsub("%S+%s*$", "")
---    return { ops = { { op = "delete_range", start = utf8.len(rest), ["end"] = ctx.cursor } } }
---end)
---```
---
---[`mote.vim`](plugin-vim.md) is a whole editor.

---A picture that a tool call gave the model.
---@class MoteToolImage
---@field path string the file Mote kept of it, which stays when the original changes
---@field media_type string such as `image/png`
---@field width integer in pixels
---@field height integer

---A call whose result has images.
---@class MoteToolImagesContext
---@field name string the tool
---@field call_id string
---@field status MoteToolStatus
---@field args MoteJsonValue what it was called with
---@field width integer columns there are
---@field images MoteToolImage[]

---Add rows under a tool call whose result has images, such as `read` of a
---screenshot. They go below the call however the look draws it, collapsed or
---expanded. Every callback adds its rows. Only during setup; raises later.
---
---```lua
---mote.ui.register_tool_images(function(call)
---    return mote.ui.image_rows(call.images[1].path, { rows = 8 })
---end)
---```
---@param callback fun(ctx: MoteToolImagesContext): MoteUiReturn
---@return nil
function mote.ui.register_tool_images(callback) end

---Rows that show an image file, for a view or any other part a plugin draws.
---The picture keeps its shape and is never larger than it is. The rows are text
---of one span each, so they can be given a `padding` and can scroll like any
---other row; don't change their `text` or `token`, or cut them shorter.
---
---Nil when the file is not an image that can be read, and when the terminal
---can't show images: it needs the Kitty graphics protocol with Unicode
---placeholders, as Kitty, Ghostty and Rex have. `MOTE_IMAGES=off` turns images
---off and `MOTE_IMAGES=kitty` on.
---@param path string a relative one starts at the session's folder
---@param options? { columns?: integer, rows?: integer } the most cells it takes, 60 by 12 by default and at most 30 rows
---@return MoteUiLine[]|nil
function mote.ui.image_rows(path, options) end

---Decide what a paste into the composer becomes. Handlers are asked until one
---answers: those with a higher `priority` first, and in the order their plugins
---load among equals. Without an answer, the paste goes in as it is. A handler
---for what no other one takes, as `mote.paste` has, takes a priority below 0.
---Keys wait while a handler runs, so be quick. Only during setup; raises later.
---
---```lua
----- Collapse from 3 lines on.
---mote.ui.register_paste(function(ctx)
---    if ctx.lines < 3 then return nil end
---    return { label = "Snippet", detail = ctx.lines .. " lines" }
---end)
---```
---@param handler MotePasteHandler
---@param options? { priority?: integer } 0 by default
---@return nil
function mote.ui.register_paste(handler, options) end

---Handle the keys of the composer yourself, as Vim does. The function gets each
---key with the state of the draft, and returns what to do. Return nil to leave
---the key to Mote. This replaces the editor, so there is one. Only during
---setup; raises later.
---@param editor MoteEditorHandler|MoteEditorSpec
---@return nil
function mote.ui.register_editor(editor) end

---# mote.ui: rows and text
---
---Measure, cut and align text for the terminal. A wide character takes two
---columns and an accent none, so `#text` does not tell how much room a text
---needs. These functions know, and they never cut a character in half.
---
---```lua
---mote.ui.register_view({
---    id = "build",
---    render = function(ctx)
---        local left = { { text = "Build ", token = "text.muted" }, { text = "a long branch name" } }
---        local right = { { text = "passed", token = "success" } }
---        return { spans = mote.ui.fit_spans_right(left, right, ctx.width) }
---    end,
---})
---```
---
---Text from a model, a tool or a program can hold codes that move the cursor or
---change colours. Mote cleans what it draws. Clean it yourself with
---`mote.ui.sanitize_text` before you measure it.

---The display width in terminal cells of `text`, after ignoring control
---characters and counting wide characters as two cells.
---@param text string
---@return number
function mote.ui.display_width(text) end

---The display width in terminal cells of styled spans, a span or a string.
---Wide characters count two, combining marks zero.
---@param spans MoteStyledSpan[]|MoteStyledSpan|string
---@return number
function mote.ui.spans_width(spans) end

---Sanitize and truncate `text` to at most `width` terminal cells without
---splitting a grapheme. `options = false` omits the ellipsis; a table may set
---`ellipsis = false`. Default: show `…` when text is cut.
---@param text string
---@param width number
---@param options? boolean|MoteUiTruncateOptions
---@return string
function mote.ui.truncate_text(text, width, options) end

---Sanitize and clip styled spans to `width` cells on grapheme boundaries,
---keeping span styles. `options = false` omits the ellipsis; a table may set
---`ellipsis = false`. Default: show `…` when text is cut.
---@param spans MoteStyledSpan[]|MoteStyledSpan|string
---@param width number
---@param options? boolean|MoteUiTruncateOptions
---@return MoteStyledSpan[]
function mote.ui.truncate_spans(spans, width, options) end

---Pad styled spans with spaces on the right to `width` cells. Already-wide
---spans come back unchanged. `options` may set `token` for the padding and
---`background` for its background token.
---@param spans MoteStyledSpan[]|MoteStyledSpan|string
---@param width number
---@param options? MoteUiPadOptions
---@return MoteStyledSpan[]
function mote.ui.pad_spans(spans, width, options) end

---Lay out `left` and an optional right-aligned `right` within `width`. Keep
---at least `options.min_left` cells for the left; when the right would leave
---less, omit the right and clip the left to the full width. The left is
---clipped with `…` and padded to the remaining cells. `options` may set
---`min_left`, `gap` (default 2), `fill_token`, and `gap_token`.
---@param left MoteStyledSpan[]|MoteStyledSpan|string
---@param right? MoteStyledSpan[]|MoteStyledSpan|string
---@param width number
---@param options? MoteUiFitRightOptions
---@return MoteStyledSpan[]
function mote.ui.fit_spans_right(left, right, width, options) end

---Lay out one row from a `MoteUiRowSpec`: optional prefix and suffix, content
---(text, spans, or a `{type = "path", ...}` item), right-aligned spans, gaps
---and a minimum left width. Returns a `MoteUiLine`.
---@param spec MoteUiRowSpec
---@param width number
---@return MoteUiLine
function mote.ui.row(spec, width) end

---Replace terminal control characters in `text` with spaces, keeping
---combining marks and emoji sequences. Use on text from a model, tool or
---process before it is shown.
---@param text string
---@return string
function mote.ui.sanitize_text(text) end

---Remove terminal escape sequences and carriage returns from `text`, keeping
---newlines. Lone or unknown escapes are removed without splitting UTF-8.
---@param text string
---@return string
function mote.ui.strip_ansi(text) end

---Split styled spans at newlines into rows, preserving styles and expanding
---tabs to spaces.
---@param spans MoteStyledSpan[]
---@return MoteStyledSpan[][]
function mote.ui.split_span_lines(spans) end

---Format diff rows as wrapped styled diff lines for a body `width` cells
---wide. `options` may set `final_closes` (default false), `tab_width` (2), and
---theme token or gutter overrides in `MoteUiDiffOptions`.
---@param rows MoteDiffRow[]
---@param width number
---@param options? MoteUiDiffOptions
---@return MoteStyledSpan[][]
function mote.ui.format_diff_rows(rows, width, options) end

---Render full-width inline detail diff lines using Mote's native diff layout.
---@param rows MoteToolDetailDiffRow[]
---@param width number
---@return MoteUiLine[]
function mote.ui.detail_diff_rows(rows, width) end

-- ---------------------------------------------------------------------------
-- Plugin environment globals
-- ---------------------------------------------------------------------------

---The global `lua`, for code that has no `mote`, such as a module.
---@class MoteLuaGlobals
---@field null MoteNull

---@type MoteLuaGlobals
lua = { null = mote.null }
