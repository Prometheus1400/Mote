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
---@alias MoteUiNodeType "blank"|"spacer"|"empty"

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

---@class MoteTextAttributes
---@field bold? boolean
---@field dim? boolean
---@field italic? boolean
---@field underline? boolean

---@class MotePadding
---@field top? number
---@field right? number
---@field bottom? number
---@field left? number

-- JSON values use a recursive alias plus the sentinel table returned by
-- `mote.null`/`lua.null` and by `mote.json.decode` for JSON null.
---@class MoteNull
---@operator call(): MoteNull

---@alias MoteJsonObject table<string, MoteJsonValue>
---@alias MoteJsonArray MoteJsonValue[]
---@alias MoteJsonValue boolean|number|string|MoteNull|MoteJsonArray|MoteJsonObject

-- ---------------------------------------------------------------------------
-- Core data records
-- ---------------------------------------------------------------------------

---@class MoteDefinition
---@field name string
---@field description? string
---@field schema string
---@field availability? MoteAvailability

---@class MoteCall
---@field id string
---@field name string
---@field args string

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

---@class MoteReplyData
---@field text string
---@field thinking? string Readable provider thinking, if supplied. Saved separately from the answer and not added to model input.
---@field sources? MoteSource[] the web pages the text cites, after a search
---@field calls MoteCall[]
---@field effort? MoteReplyEffort
---@field usage? MoteUsage
---@field metadata? MoteProviderMetadata

---An image `read` returned. The bytes stay with the session store.
---@class MoteImage
---@field sha256 string
---@field media_type string
---@field width integer
---@field height integer
---@field bytes integer

---@class MoteOutcomeData
---@field id string
---@field status MoteOutcomeStatus
---@field content string
---@field images? MoteImage[] Shown to the model with `content`. A tool that wraps `read` passes them on by returning the outcome

---@class MoteChildCallRecord
---@field id string
---@field name string
---@field parent string
---@field status MoteOutcomeStatus

---@class MoteUserEntry
---@field kind "user"
---@field text string
---@field from? string  the plugin that wrote it with `mote.agent.send`; absent when the user did
---@field display? MoteAgentMessageDisplay  how the transcript shows a plugin's message

---@class MoteAssistantEntry
---@field kind "assistant"
---@field reply MoteReplyData

---@class MoteToolEntry
---@field kind "tool"
---@field outcome MoteOutcomeData
---@field children? MoteChildCallRecord[]

--- An entry owned by "mote.shell" with entry_kind "command" is a command the
--- user ran with `!`. Its payload is {command: string, status:
--- MoteOutcomeStatus, output: string}. Unlike other extension entries it
--- reaches the model, as a user message.
---@class MoteExtensionEntry
---@field kind "extension"
---@field owner string
---@field entry_kind string
---@field payload MoteJsonValue

---@alias MoteEntryData MoteUserEntry|MoteAssistantEntry|MoteToolEntry|MoteExtensionEntry

---@class MoteRecordData
---@field pos number
---@field entry MoteEntryData

---@class MotePageData
---@field records MoteRecordData[]
---@field next? number|nil

---@class MoteInstructionMessage
---@field kind "instruction"
---@field text string

---@class MoteConversationMessage
---@field kind "conversation"
---@field entry MoteEntryData

---@alias MoteMessageData MoteInstructionMessage|MoteConversationMessage

---@class MoteHistoryItem
---@field kind "history"
---@field first number
---@field last number
---@field prefix? string Request-only text placed before a single entry's own text.

---@class MoteNewItem
---@field kind "new"
---@field message MoteMessageData

---@alias MoteItemData MoteHistoryItem|MoteNewItem

---@class MoteSummaryDraft
---@field owner string
---@field covered_through number
---@field payload MoteJsonValue

---@class MoteLineage
---@field parent? string
---@field forked_through? number

---@class MoteSessionDescriptor
---@field id string
---@field directory string
---@field lineage MoteLineage
---@field confirmed number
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
---@field name string
---@field len number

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
---@field window number
---@field reserve number
---@field framing number

---@class MoteModelInfo
---@field model string
---@field connection string
---@field limits MoteModelLimits

---@class MoteModelRequest
---@field model? string `connection:model-id` asks that connection, with its own sign-in. A name without a connection is looked up on the conversation's. Omitted asks the conversation's model
---@field effort? string Explicit level (`default` or a level); an unsupported level raises an error. Omitted inherits the session choice for the active model and never changes it.
---@field input? MoteMessageData[]
---@field tools? MoteDefinition[]
---@field web_search? boolean let the provider search the web while it answers. Raises an error with a connection that cannot (Chat Completions and OpenCode Go)

-- ---------------------------------------------------------------------------
-- Context, prompt, and store callbacks
-- ---------------------------------------------------------------------------

---@class MoteContextSkill
---@field name string
---@field description string
---@field path string

---@class MoteContextSelectContext
---@field session_id string
---@field generation number
---@field owner string
---@field through number
---@field guidance string
---@field remaining_tokens number
---@field overflow boolean The provider rejected this step's last request as too long.
---@field tools MoteDefinition[]
---@field model MoteModelInfo|nil

---@class MoteContextCompactContext
---@field session_id string
---@field generation number
---@field owner string
---@field through number
---@field remaining_tokens number
---@field model MoteModelInfo|nil

---@class MoteContextSpec
---@field select? fun(ctx: MoteContextSelectContext): MoteItemData[]
---@field compact? fun(ctx: MoteContextCompactContext): MoteSummaryDraft|nil

---@class MoteStoreSpec
---@field list? fun(): MoteSessionDescriptor[]
---@field create? fun(id: string, directory: string): MoteSessionDescriptor Usually called just before the first `append`, followed by `open`.
---@field open? fun(id: string): MoteOpenedSession
---@field read? fun(id: string, first: number, last: number): MotePageData
---@field fork? fun(request: MoteForkRequest, boundary_checked: boolean?): MoteSessionDescriptor After `/rewind`, called just before the first `append` to the fork, followed by `open`.
---@field latest? fun(id: string, through: number, owner: string, key: string): MoteRecordData|nil Newest extension with this top-level payload key through the given position.
---@field fork_metadata? fun(parent: string, through: number): MoteForkMetadata[]
---@field append? fun(record: MoteRecordData): number

---@class MotePromptContext
---@field session_id string
---@field generation number
---@field through number
---@field identity string|nil  who the agent is, if whoever started the session said so
---@field directory string|nil
---@field home string|nil
---@field tools MoteDefinition[]
---@field model MoteModelInfo|nil

---@class MotePromptContribution
---@field owner string
---@field section string|nil
---@field text string

---@class MotePromptBuildContext : MotePromptContext
---@field contributions MotePromptContribution[]

---@class MotePromptResult
---@field text? string
---@field guidance? string

---@alias MotePromptCallback fun(ctx: MotePromptContext): string|MotePromptResult|nil
---@alias MotePromptBuildCallback fun(ctx: MotePromptBuildContext): string|MotePromptResult|nil

-- ---------------------------------------------------------------------------
-- Tools and commands
-- ---------------------------------------------------------------------------

---@class MoteCallContext
---@field call_id string
---@field generation number
---@field parent string|nil

---@class MoteToolExecutionContext
---@field id string
---@field name string
---@field args MoteJsonValue
---@field context MoteCallContext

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
---@field args MoteJsonValue
---@field input MoteToolDetailInput
---@field result? MoteToolDetailResult
---@field children MoteToolDetailChild[]

---@alias MoteToolDetailRenderer fun(ctx: MoteToolDetailContext): MoteUiReturn

---@alias MoteToolDisplayKind "read"|"edit"|"write"|"shell"|"codemode"

---Presentation hints for one tool. Each field is optional and must be a
---non-empty string. `kind` must be one of the listed kinds; it applies only
---when the recorded arguments fit that kind, and otherwise the call stays
---`generic`. The label and argument hints still apply. Unknown fields are
---an error.
---
---`describe` says what one call does, and every look draws it its own way. It
---runs whenever the call is drawn, so derive the answer from the call alone.
---What it returns is shown as it is, secrets included.
---Returning nil leaves the call to the other hints.
---@class MoteToolDisplay
---@field label? string Shown instead of the tool name.
---@field kind? MoteToolDisplayKind
---@field argument? string Argument name that identifies a call.
---@field describe? fun(call: MoteDescribeCall): MoteToolDescription?

---@class MoteDescribeCall
---@field name string
---@field args MoteJsonObject
---@field status MoteToolStatus
---@field output? string Up to 16 KiB of the recorded output; absent while the call runs.

---@class MoteToolDescription
---@field verb? string What the call does, such as "Started" or, for the status `running`, "Starting". Most looks show it instead of the tool's name. Not used for an interrupted or unresolved call.
---@field subject? string What the call acts on.
---@field detail? string Anything else worth a place in the same row.
---@field body? string|false Shown instead of the output while collapsed; false shows none. Expanded, the recorded output always shows.

---@class MoteToolSpec
---@field name string
---@field description? string what the tool does and when to use it, for the model
---@field display? MoteToolDisplay
---@field execute? MoteToolHandler
---@field run? MoteToolHandler
---@field handler? MoteToolHandler
---@field call? MoteToolHandler
---@field schema? string|MoteJsonObject
---@field availability? MoteAvailability

---@class MoteToolProposal
---@field id string
---@field name string
---@field args MoteJsonValue

---@class MoteToolCheckContext
---@field tool MoteToolProposal
---@field context MoteCallContext

---@alias MoteToolCheckVerdict boolean|string|MoteToolCheckResult|nil

---@class MoteToolCheckResult
---@field rejected? boolean
---@field allowed? boolean
---@field ok? boolean
---@field status? "rejected"|"succeeded"
---@field content? string
---@field message? string
---@field reason? string
---@field error? string

---@alias MoteToolCheckCallback fun(ctx: MoteToolCheckContext): MoteToolCheckVerdict

---@class MoteToolFilterInfo
---@field name string
---@field source string
---@field scope "inside_code_mode"|"outside_code_mode"
---@field server string|nil
---@field original_name string|nil

---@alias MoteToolFilterCallback fun(info: MoteToolFilterInfo): boolean

---@class MoteCheckContext
---@field text string

---@alias MoteCheckCallback fun(ctx: MoteCheckContext): string|nil

---@class MoteCommandContext
---@field name string
---@field arguments string[]
---@field args string
---@field draft? string|nil

---@class MoteCommandResult
---@field replacement_draft? string|nil
---@field draft? string|nil

---@alias MoteCommandHandler fun(ctx: MoteCommandContext): string|MoteCommandResult|nil

---@class MoteCompleterContext
---@field name string
---@field prefix string
---@field arguments string[]
---@field preceding string[]

---@alias MoteCompleterCallback fun(ctx: MoteCompleterContext): string[]|nil

---@class MoteCommandOptions
---@field description? string
---@field target? "session"|"frontend"|"ui"|"composer"
---@field required_args? number
---@field min_args? number
---@field completions? string[]|MoteCompleterCallback
---@field complete? MoteCompleterCallback
---@field completion? MoteCompleterCallback

---@class MoteCommandSpec
---@field name string
---@field handler? MoteCommandHandler
---@field execute? MoteCommandHandler
---@field run? MoteCommandHandler
---@field call? MoteCommandHandler
---@field description? string
---@field target? "session"|"frontend"|"ui"|"composer"
---@field required_args? number
---@field min_args? number
---@field completions? string[]|MoteCompleterCallback
---@field complete? MoteCompleterCallback
---@field completion? MoteCompleterCallback

-- ---------------------------------------------------------------------------
-- Themes, views, actions, and editors
-- ---------------------------------------------------------------------------

---@class MoteThemeColorSpec
---@field color? string
---@field fg? string
---@field foreground? string
---@field bg? string
---@field background? string
---@field bold? boolean
---@field dim? boolean
---@field italic? boolean
---@field underline? boolean

---@alias MoteThemeColor string|MoteThemeColorSpec

---@alias MoteThemeDefinition { extends?: string, colors?: table<string, MoteThemeColor> }

---@class MoteStyledSpan
---@field text? string
---@field content? string
---@field label? string
---@field token? MoteSemanticToken
---@field role? MoteSemanticToken
---@field background? MoteSemanticToken
---@field background_token? MoteSemanticToken
---@field attributes? MoteTextAttributes
---@field bold? boolean
---@field dim? boolean
---@field italic? boolean
---@field underline? boolean

---@class MoteViewActionTarget
---@field name? string
---@field action? string
---@field id? string

---@alias MoteViewAction string|MoteViewActionTarget

---@class MoteViewNode
---@field spans? (MoteStyledSpan|string)[]
---@field alignment? MoteTextAlignment
---@field align? MoteTextAlignment
---@field padding? MotePadding
---@field background? MoteSemanticToken
---@field background_token? MoteSemanticToken
---@field text? string
---@field label? string
---@field title? string
---@field heading? string
---@field input? MoteViewInput  only in what a view of the area `"composer"` returns
---@field status? string
---@field type? MoteUiNodeType
---@field kind? MoteUiNodeType
---@field lines? MoteUiValue[]
---@field children? MoteUiValue[]
---@field items? MoteUiValue[]
---@field rows? MoteUiValue[]
---@field content? MoteUiValue
---@field value? string|number
---@field token? MoteSemanticToken
---@field role? MoteSemanticToken
---@field attributes? MoteTextAttributes
---@field bold? boolean
---@field dim? boolean
---@field italic? boolean
---@field underline? boolean
---@field selected? string
---@field selected_key? string
---@field selected_id? string
---@field selected_target? string
---@field target_id? string
---@field key? string
---@field id? string
---@field action? MoteViewAction

---@alias MoteUiValue MoteViewNode|string|number|MoteUiValue[]
---@alias MoteUiReturn MoteUiValue|nil

---What a view can ask for with `data`, about the session on screen. The events
---you hear are those of the open one.
---The session on screen with which a view is drawn: the open one, another one
---that is shown in its place, or either.
---@alias MoteViewWhen "main"|"shown"|"always"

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
---@field width number
---@field height number  the rows it may use, or 0 for no limit; what goes beyond is cut off
---@field theme string
---@field now_ms integer  monotonic milliseconds from the frontend clock when this was drawn; a view is redrawn only when something changes or it asks
---@field focused boolean
---@field owner string
---@field view string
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
---@field area? MoteViewArea
---@field focusable? boolean can have the keys. The mouse is captured only while a view has them
---@field when? MoteViewWhen  default `main`
---@field data? MoteViewDataName[]  what it gets as `ctx.data`; it is drawn again when that changes

---@class MoteViewTable
---@field id? string
---@field view_id? string
---@field name? string
---@field area? MoteViewArea
---@field focusable? boolean
---@field when? MoteViewWhen
---@field data? MoteViewDataName[]

---@class MoteViewSpec
---@field id string
---@field area? MoteViewArea
---@field focusable? boolean
---@field when? MoteViewWhen  default `main`
---@field data? MoteViewDataName[]  what it gets as `ctx.data`; it is drawn again when that changes
---@field render MoteViewRenderer

---@class MoteActionContext
---@field key string|nil
---@field owner string
---@field action string
---@field view string
---@field target_id string|nil
---@field selected string|nil
---@field draft string  the text in the composer, large pastes in full

---`shown` holds while another session is on screen, and `main` while none is.
---`view_visible` holds while the `view` of the action has rows on screen.
---@alias MoteActionCondition "turn_active"|"idle"|"draft_empty"|"draft_present"|"queue_present"|"queue_empty"|"main"|"shown"|"view_visible"

---@class MoteActionResult
---@field draft? string  put this in the composer instead of its text, as one step that can be undone
---@field submit? "send"|"follow_up"  then send what is in the composer, as Enter or Alt+Enter would: commands run
---@field focus? string  give the keys to one of your focusable views, or `"composer"`. A view that draws no rows gives them back

---@alias MoteActionHandler fun(ctx: MoteActionContext): MoteActionResult|nil

---@class MoteActionOptions
---@field view? string
---@field view_id? string
---@field scope? MoteActionScope
---@field shortcut? string
---@field key? string
---@field priority? number
---@field when? MoteActionCondition[]  the shortcut matches only while all of these hold; otherwise the key goes on

---@class MoteActionSpec
---@field name? string
---@field action? string|MoteActionHandler
---@field handler? MoteActionHandler
---@field execute? MoteActionHandler
---@field run? MoteActionHandler
---@field fn? MoteActionHandler
---@field view? string
---@field view_id? string
---@field scope? MoteActionScope
---@field shortcut? string
---@field key? string
---@field priority? number
---@field when? MoteActionCondition[]  the shortcut matches only while all of these hold; otherwise the key goes on

---@class MoteEditorSelection
---@field anchor number
---@field head number

---@class MoteEditorToken
---@field start number
---@field end number
---@field prefix string

---@class MoteEditorRow
---@field start number
---@field end number exclusive

---Offsets count Unicode scalar values from 0, as `utf8.len` does. A large
---paste is one character from U+10F000 up, in `draft` and in `text`: keep it
---to keep the paste. Autocomplete contributors see the same character.
---@class MoteEditorContext
---@field key string
---@field text string|nil what the key types or pastes
---@field draft string
---@field cursor number
---@field selection MoteEditorSelection|nil
---@field token MoteEditorToken
---@field menu_open boolean
---@field menu_selected boolean
---@field selected_suggestion string|nil
---@field suggestion_count number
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
---| "insert_text"
---| "replace_selection"
---| "replace_range"
---| "replace"
---| "delete_range"
---| "delete"
---| "set_cursor"
---| "move_cursor"
---| "move"
---| "set_selection"
---| "select_range"
---| "clear_selection"
---| "undo"
---| "redo"
---| "history_previous" recall the previous submitted prompt, as Up does on the first row
---| "history_next" recall the next newer one, then the draft the recall started from

---@alias MoteMenuAction "open"|"dismiss"|"close"|"accept"|"next"|"previous"|"prev"
---@alias MoteUndoGroupDirective boolean|"begin"|"start"|"continue"|"join"|"end"|"stop"|"begin_end"|"atomic"|"group"

---@class MoteEditOp
---@field op? MoteEditOpName
---@field kind? MoteEditOpName
---@field text? string
---@field insert? string
---@field value? string
---@field at? number
---@field index? number
---@field cursor? number with `set_selection`: where the cursor goes, `head` when unset
---@field start? number
---@field end? number
---@field from? number
---@field to? number
---@field range? [number, number]
---@field delta? number
---@field by? number
---@field offset? number
---@field anchor? number
---@field head? number
---@field selection? MoteEditorSelection

---`menu = "dismiss"` also keeps this response's edits from reopening the menu.
---A group opened with `undo_group = "begin"` stays open while the editor defers
---keys, until it returns `"end"` or the draft is undone, redone or replaced.
---@class MoteEditorResponse
---@field handled? boolean
---@field defer? boolean
---@field deferred? boolean
---@field ops? MoteEditOp[]
---@field edits? MoteEditOp[]
---@field operations? MoteEditOp[]
---@field menu? MoteMenuAction
---@field menu_action? MoteMenuAction
---@field dismiss_menu? boolean
---@field close_menu? boolean
---@field accept_suggestion? boolean
---@field submit? boolean
---@field begin_group? boolean
---@field end_group? boolean
---@field group_undo? boolean
---@field undo_group? MoteUndoGroupDirective
---@field presentation? MoteEditorPresentation

---@alias MoteEditorResult MoteEditorResponse|string|boolean|nil
---@alias MoteEditorHandler fun(ctx: MoteEditorContext): MoteEditorResult

---@class MoteEditorSpec
---@field presentation? MoteEditorPresentation what the composer starts from, before the first reply
---@field input? MoteEditorHandler
---@field handle? MoteEditorHandler
---@field handle_input? MoteEditorHandler
---@field on_input? MoteEditorHandler

-- ---------------------------------------------------------------------------
-- Autocomplete
-- ---------------------------------------------------------------------------

---@class MoteSuggestion
---@field label string
---@field text string
---@field insert_text string
---@field insert string
---@field detail string|nil
---@field annotation string|nil
---@field source string
---@field replace_range [number, number]|nil
---@field cursor integer|nil
---@field keep_open boolean

---@class MoteSuggestionSpec
---@field label? string
---@field text? string
---@field value? string
---@field name? string
---@field insert_text? string
---@field insert? string
---@field edit? string
---@field replacement? string
---@field detail? string
---@field annotation? string
---@field description? string
---@field source? string shown beside the row; the contributor's name by default, "" for none
---@field replace_range? [number, number]
---@field range? [number, number]
---@field cursor? integer where accepting leaves the cursor, in characters from the start of the inserted text
---@field keep_open? boolean ask for suggestions again after accepting

---@class MoteSuggestionWrapper
---@field suggestions? (MoteSuggestionSpec|string)[]
---@field items? (MoteSuggestionSpec|string)[]
---@field candidates? (MoteSuggestionSpec|string)[]

---@alias MoteSuggestionReturn (MoteSuggestionSpec|string)[]|MoteSuggestionWrapper|MoteSuggestionSpec|nil

---@class MoteAutocompleteContributorContext
---@field draft string
---@field cursor number
---@field prefix string
---@field token MoteEditorToken
---@field menu_open boolean
---@field source string
---@field refresh integer names this request, for `mote.autocomplete.refresh` and `mote.fs.search`

---@class MoteAutocompleteFilterContext
---@field draft string
---@field cursor number
---@field prefix string
---@field suggestions MoteSuggestion[]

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
---@field element? MoteSemanticToken the label of a large paste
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
---@field role MoteRole For `thinking`, return nil to use the native Thinking label. The prefix is only requested when thinking is shown.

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
---@field argument string Identifying argument: the declared `display.argument`, else a known name (`path`, `command`, `query`, ...), else the only or first string value. Single line, bounded.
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
---@field arguments string Remaining `key=value` arguments, single line. Filled only for `generic` and `mcp` calls; empty otherwise. The tool's detail when it describes the call.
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

---@class Mote
---@field null MoteNull
---@field effort MoteEffortApi
mote = {}

---@class MoteTokensApi
mote.tokens = {}

mote.text = {}

---Split text into what a reader sees as characters, such as an emoji with its
---skin tone or a letter with its accent.
---@param text string
---@return string[]
function mote.text.graphemes(text) end

---@class MoteJsonApi
mote.json = {}

---Encode a Lua value as JSON text. Arrays and marked arrays
---(`mote.json.array`), strings, numbers, booleans and `mote.null` convert;
---tables with string keys become objects. Raises if the value cannot be
---converted (a function, or nesting past 64 levels).
---@param value MoteJsonValue|nil
---@return string
function mote.json.encode(value) end

---Decode JSON text into Lua values. Objects become tables, arrays are
---marked as arrays, and JSON null becomes `mote.null` (`lua.null`). Raises on
---malformed JSON.
---@param text string
---@return MoteJsonValue
function mote.json.decode(text) end

---An empty table marked as a JSON array, so `mote.json.encode` writes `[]`
---rather than `{}`.
---@return MoteJsonArray
function mote.json.array() end

---@class MoteExtensionsApi
mote.extensions = {}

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

---@class MoteErrorsApi
mote.errors = {}

---The failure of a host call that `pcall` caught, also when it was raised
---again with `error(err, 0)`. `nil` for any other error, such as one with your
---own text. Host calls that reach the session, a model or another process
---raise these. `tostring(err)` reads well, but do not match its text.
---
---    local ok, err = pcall(mote.model.request, request)
---    local failure = not ok and mote.errors.of(err)
---    if failure and failure.category == "no_model" then ... end
---@param err any
---@return MoteFailure?
function mote.errors.of(err) end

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

---@class MoteAutocompleteApi
mote.autocomplete = {}

---Ask for suggestions again because what your contributor answered has changed
---since. `token` is the `ctx.refresh` of that call. Nothing happens once the user
---has typed on or closed the menu, so keep only the newest token. Call it when
---something has changed and not while you answer, which would never end.
---@param token integer
---@return nil
function mote.autocomplete.refresh(token) end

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

---The session history visible to this callback, for callbacks that receive
---services (a check, a timer, an action). Not during setup. Records are read
---by position; `bound` is the last position that exists now.
---@class MoteHistoryApi
mote.history = {}

---The newest position in the open session's history, or `0` when there is
---no open session or history service.
---@return number
function mote.history.bound() end

---For each record in `records`, whether a fork may end after it: true at a
---finished boundary (a completed call group or an assistant answer, plus
---trailing extension entries), false inside a tool call group or after a bare
---user prompt.
---@param records MoteRecordData[]
---@return boolean[]
function mote.history.boundaries(records) end

---The records of the open session from position `first` to `last`, both
---inclusive, ascending by `pos`. Not during setup.
---@param first number
---@param last number
---@return MoteRecordData[]
function mote.history.read(first, last) end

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

---The newest extension record owned by `owner` whose payload has top-level
---key `key`, or nil if there is none. Not during setup.
---@param owner string
---@param key string
---@return MoteRecordData|nil
function mote.history.latest(owner, key) end

---@class MoteToolsApi
mote.tools = {}

---Every tool, also those that a filter hides from the model.
---@return MoteDefinition[]
function mote.tools.definitions() end

---Whether the model is offered this tool now.
---@param name string
---@return boolean
function mote.tools.offered(name) end

---Call a tool from inside a callback, as a child of the current tool when
---there is one. The tool's `execute` runs with `args` (a table or JSON text;
---nil is an empty object). Returns its `MoteOutcomeData`; raises if the tool is
---missing, not offered here, or cannot run.
---@param name string
---@param args? MoteJsonValue
---@return MoteOutcomeData
function mote.tools.call(name, args) end

---@class MoteModelApi
mote.model = {}

---Send a direct model request for the open session's model and account,
---without starting or continuing a turn. The messages in `input` are sent
---with the offered tools; the reply is returned as data. Raises on a model
---error, or when no model or connection is available.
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

---Session-only effort controls. They never save a default and never start a
---model request. Refusals (unsupported level, fixed or unknown route) raise an
---error with the explanation.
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
---@field command string|string[]  a command line for the shell, or a program and its arguments
---@field cwd? string  default the session's folder, which a relative path starts from
---@field env? table<string, string>  added to Mote's environment
---@field input? boolean  keep standard input open for `write`; otherwise it is empty
---@field on_lines? fun(lines: MoteProcessLine[], dropped: integer)  new lines in order; `dropped` counts lines lost before them because the callback was too slow. An error ends the deliveries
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

---Create a promise that one callback waits on and another resolves.
---@return MotePromise
function mote.promise() end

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

---Processes that run beside the session. Mote stops them on reload, when the
---session changes and when it exits.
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
---@field type "ready"|"accepted"|"confirmed"|"preview"|"retrying"|"call"|"completed"|"failed"|"interrupted"|"pending_input"|"effort"|"overflow"|"exit"
---@field session? string  `ready`: its id
---@field directory? string  `ready`
---@field connection? string  `ready`
---@field model? string  `ready`
---@field context_window? integer  `ready`
---@field turn? integer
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

---Sessions that run beside this one, each in its own Mote process with the same
---plugins and tools. Mote stops them on reload, when the session changes and
---when it exits. They stay saved.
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
---@field text string
---@field held boolean  the queue is paused, because the turn before it was stopped or failed

---@class MoteQueueRow : MoteQueued
---@field number? integer  its place among the follow-ups

---The queue of the session on screen. Steering comes first, then follow-ups.
---A change that names a message which is no longer there raises an error and
---does nothing. Without `ids`, a change is about all of them.
---@class MoteQueueApi
mote.queue = {}
---The messages waiting in the queue of the session on screen: steering
---first, then follow-ups. Empty when none wait.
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

---@class MoteCommandsApi
mote.commands = {}

---@class MoteContextApi
mote.context = {}

---@class MotePromptApi
mote.prompt = {}

---@class MoteAgentApi
mote.agent = {}
---Give the agent a message. The model is told which plugin it came from, and
---the transcript marks it. A running turn gets it at its next step. After the
---user stops a turn, waiting messages stay for the next one.
---@param text string  at most 32 KiB
---@param opts? MoteAgentSendOptions
---@return nil
function mote.agent.send(text, opts) end

---@class MoteSqliteApi
mote.sqlite = {}
mote.sqlite.NULL = {}
---An open database for `mote.sqlite`. A relative filename starts at the
---active store directory, so no database escapes it; an absolute path is used
---as given. Closing the returned handle releases it.
---@param relative_filename string|`absolute path`
---@return MoteSqliteDb
function mote.sqlite.open(relative_filename) end

---The session store role and its record/byte helpers. `encode_record` and
---`decode_record` convert `MoteRecordData` to and from the canonical stored
---form; `record_metadata`, `fork_check` and the `io` table help stores on disk
---keep fork boundaries and append safely.
---@class MoteStoreApi
mote.store = {}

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

---Check that a fork through `through` does not split a call group or end in
---an incomplete turn. Raises with the reason when it would.
---@param entries MoteForkMetadata[]
---@param through number
---@return true
function mote.store.fork_check(entries, through) end

---Raw byte files under the store root, for a store backed by files.
---@class MoteStoreIoApi
mote.store.io = {}

---List the files in `path` (relative to the store root; "" is the root),
---with names and lengths.
---@param path string
---@return MoteStoreFile[]
function mote.store.io.list(path) end

---Open an existing file for reading and return its handle.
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

---@class MoteUiApi
mote.ui = {}

---Replace terminal control characters in `text` with spaces, keeping
---combining marks and emoji sequences. Use on text from a model, tool or
---process before it is shown.
---@param text string
---@return string
function mote.ui.sanitize_text(text) end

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

---Lay out one row from a `MoteUiRowSpec`: optional prefix and suffix, content
---(text, spans, or a `{type = "path", ...}` item), right-aligned spans, gaps
---and a minimum left width. Returns a `MoteUiLine`.
---@param spec MoteUiRowSpec
---@param width number
---@return MoteUiLine
function mote.ui.row(spec, width) end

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

-- ---------------------------------------------------------------------------
-- Root API and event/callback registration
-- ---------------------------------------------------------------------------

--- Session events, in the order in which they happen. The turn waits for
--- `tool_result_accepted` listeners to finish. Before it runs the calls of a
--- reply it lets the others hear of the turn so far, but it does not wait for a
--- listener that itself waits for something, such as a model.

---@class MoteTurnStarted
---@field turn integer
---@field pos integer  position of the message that started it
---@field text string
---@field from? string  the plugin that sent the message; absent when the user did

---@class MoteReplyAccepted
---@field turn integer
---@field step integer  model replies in this turn so far
---@field pos integer
---@field calls {id: string, name: string, argument?: string}[]  tools the model asked for, in the order they run. `argument` is the one that says what the call is about, such as its command or path, in one line of at most 200 bytes; a secret is masked
---@field usage? MoteUsage  this reply, when the provider reported it
---@field turn_usage? MoteUsage  the turn so far
---@field model? string

---@class MoteStepRetrying
---@field turn integer
---@field step integer
---@field attempt integer  the request about to be sent, counting the first as 1
---@field reason? string  why, such as `openai overloaded`; missing with the two below when Mote does not wait
---@field max_attempts? integer
---@field delay_ms? integer  how long Mote waits before sending it

---The turn waits for the listeners of this one. They may read the history up to
---`pos`, record in it and call tools.
---@class MoteToolResultAccepted
---@field name string  the tool that was called
---@field outcome MoteOutcomeData
---@field status MoteOutcomeStatus  the same as `outcome.status`
---@field pos integer

---@class MoteTurnEnded
---@field turn integer
---@field status "completed"|"failed"|"interrupted"
---@field elapsed_ms integer
---@field steps integer
---@field tools integer  top-level tool calls that finished
---@field usage? MoteUsage  the whole turn
---@field error? string

---The queue of the open session, also while another one is on screen.
---@class MoteQueueChanged
---@field items MoteQueued[]

---Listen for an event sent with `mote.emit`, or a session event.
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

---Send a custom event to listeners registered with `mote.on` for `event`.
---Listeners run after the publisher returns or yields. Raises on a value
---that is not JSON (`mote.json.encode` describes what converts).
---@param event string
---@param payload? MoteJsonValue
---@return nil
function mote.emit(event, payload) end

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

---Every committed export, as a table keyed by owner and then export name.
---Values are arbitrary Lua values, not JSON-converted.
---@return table<string, table<string, any>> # Values are arbitrary Lua values, not JSON-converted.
function mote.extensions.exports() end

---@class MoteProvider
---@field owner string
---@field call function

---The functions that plugins export as `name`, in the order of their owners'
---names. This is how plugins work together without knowing each other: agree on
---a name and on what the function takes and returns. Ask each time you need
---them, since plugins that load later and looks add and drop exports.
---@param name string
---@return MoteProvider[]
function mote.extensions.providers(name) end

---The names of the plugins that have committed an export, sorted.
---@return string[]
function mote.extensions.owners() end

---Only during setup; raises later.
---@param source string
---@param callback MoteCheckCallback
---@return nil
function mote.agent.register_check(source, callback) end

---Only during setup; raises later.
---@param tool string
---@param callback MoteToolCheckCallback
---@return nil
function mote.tools.register_check(tool, callback) end

---Only during setup; raises later.
---@param callback MoteToolFilterCallback
---@return nil
function mote.tools.register_filter(callback) end

---@class MoteReplyFilter
---@field push fun(delta: string): string Return the text that is safe to show now.
---@field flush fun(): string The reply ended; return any text still held back.

---Rewrite reply text while it streams, before the UI shows it or history keeps it.
---The factory runs once per model attempt. After an error the original text is kept.
---Only during setup; raises later.
---@param factory fun(): MoteReplyFilter
---@return nil
function mote.agent.register_reply_filter(factory) end

---Only during setup; raises later.
---@param name string
---@param execute MoteToolHandler
---@return nil
---@overload fun(name: string, execute: MoteToolHandler, schema?: string|MoteJsonObject): nil
---@overload fun(spec: MoteToolSpec): nil
function mote.tools.register(name, execute) end

---Declare presentation hints for a tool by name. An explicit call here wins
---over the `display` given to `mote.tools.register`. Throws on an unknown
---field or an invalid value, naming the field.
---@param name string
---@param display MoteToolDisplay
---@return nil
function mote.ui.register_tool_display(name, display) end

---Register a default detailed renderer for this tool. The frontend invokes
---it with recorded call/result data; returning nil defers to the next renderer.
---@param name string
---@param callback MoteToolDetailRenderer
---@return nil
function mote.tools.register_detail(name, callback) end

---Only during setup; raises later.
---@param name string
---@param handler MoteCommandHandler
---@return nil
---@overload fun(name: string, handler: MoteCommandHandler, options: MoteCommandOptions): nil
---@overload fun(spec: MoteCommandSpec): nil
function mote.commands.register(name, handler) end

---Only during setup; raises later.
---@param spec MoteContextSpec
---@return nil
function mote.context.register(spec) end

---Only during setup; raises later.
---@param spec MoteStoreSpec
---@return nil
function mote.store.register(spec) end

---Only during setup; raises later.
---@param callback MotePromptBuildCallback
---@return nil
function mote.prompt.register_builder(callback) end

---@class MotePromptContributorOptions
---@field section? string  the part of the prompt it belongs to. Mote's builder makes this a heading, and joins texts with the same one. "Project instructions" and "Skills" come first
---@field tool? string  ask only in a step that offers the model this tool

---Add a text to the system prompt. The callback runs once per agent step.
---Return nil to add nothing. Only during setup; raises later.
---@param callback MotePromptCallback
---@param options? MotePromptContributorOptions
---@return nil
function mote.prompt.register_contributor(callback, options) end

---@param id string
---@param render MoteViewRenderer
---@return nil
---@overload fun(id: string, options: MoteViewOpts, render: MoteViewRenderer): nil
---@overload fun(spec: MoteViewSpec): nil
---@overload fun(spec: MoteViewSpec|MoteViewTable, render: MoteViewRenderer): nil
function mote.ui.register_view(id, render) end

--- Suggest to hide a view, named `owner/id`, such as `mote/queue` when yours
--- shows the same. It is only where the layout starts from: one that names the
--- view shows it. Any number of plugins may suggest the same. It ends with your
--- plugin, or with the look that made it.
---@param name string
---@return nil
function mote.ui.register_hidden_view(name) end

---Only during setup; raises later.
---Register a theme definition under `name`; later registrations with the same
---name replace it. See `MoteThemeDefinition` for `extends` and `colors`.
---@param name string
---@param definition MoteThemeDefinition
---@return nil
function mote.ui.register_theme(name, definition) end

---Switch to a registered theme by name. An empty name raises an error.
---@param name string
---@return nil
function mote.ui.set_theme(name) end

---Register a named action. Some global names also run a built-in step after
---the handler succeeds: `interrupt` cancels the turn; `external-editor` opens
---the draft in `$VISUAL` or `$EDITOR`; `search-history` searches saved prompts;
---`toggle-expanded` expands or collapses tools; `toggle-thinking` shows or hides
---readable provider thinking. Registration replaces the built-in key for that
---action, including both `ctrl+o` and `f2` for `toggle-expanded` and `ctrl+t`
---for `toggle-thinking`.
---@param name string
---@param handler MoteActionHandler
---@return nil
---@overload fun(name: string, handler: MoteActionHandler, options: MoteActionOptions): nil
---@overload fun(spec: MoteActionSpec): nil
function mote.ui.register_action(name, handler) end

---Replace the composer editor with a Lua implementation. The editor gets
---`MoteEditorContext` for each key and returns an edit response, or is a
---`MoteEditorSpec` describing its operations. Replaces any previous composer
---editor. Only during setup; raises later.
---@param editor MoteEditorHandler|MoteEditorSpec
---@return nil
function mote.ui.register_editor(editor) end

---@class MoteAutocompleteContributorOptions
---@field trigger? string call only while the cursor's line holds this text before the cursor

---Add a suggestion source to the composer menu. The callback gets
---`MoteAutocompleteContributorContext` and returns suggestion items; `source`
---names this contributor in the menu and for `mote.autocomplete.refresh`.
---@param source string
---@param callback MoteAutocompleteContributor
---@param options? MoteAutocompleteContributorOptions
---@return nil
function mote.autocomplete.register_contributor(source, callback, options) end

---Add a filter that can remove or adjust suggestions returned by
---contributors. The callback gets `MoteAutocompleteFilterContext` and returns
---items to keep.
---@param callback MoteAutocompleteFilter
---@return nil
function mote.autocomplete.register_filter(callback) end

---Only during setup; raises later.
---@param callback MoteAutocompleteFilter
---@return nil
function mote.autocomplete.register_ranker(callback) end

--- Ask the frontend to redraw a view. `"<status>"` redraws the footer.
--- With `delay_ms`, the redraw happens after that many milliseconds on the
--- frontend clock. A reload cancels pending delayed requests.
---@param view_id string
---@param delay_ms? integer  from 0 to 86400000 (one day)
---@return nil
function mote.ui.request_refresh(view_id, delay_ms) end

--- Like `mote.timers.after`, on the clock the terminal draws by. Use it for
--- key timeouts and redraws. It needs the terminal: nothing runs headless. A
--- failing callback also posts an error notice. Its keys and its limit are
--- apart from those of `mote.timers.after`.
---@param key string
---@param delay_ms integer  from 0 to 86400000 (one day)
---@param callback fun()
---@return nil
function mote.ui.after(key, delay_ms, callback) end

---@class MoteNoticeOptions
---@field level? "info"|"warning"|"error"  default "info"
---@field persist? boolean  saved with the session and redrawn on resume and fork; never sent to the model. Without an open session it is shown for this run only and the owner gets a diagnostic.

--- Post a notice to the transcript, or to the footer when a notifier is
--- registered with `mote.ui.register_notice`. It is rate limited per
--- extension to 8 notices in 5 seconds; further notices in that window are
--- dropped.
---@param text string
---@param opts? MoteNoticeOptions
---@return nil
function mote.ui.notify(text, opts) end

---One row of a list. Any other fields come back with it.
---@class MotePickRow
---@field title string
---@field detail? string  muted, after the title
---@field preview? string  the whole of it, under the list while the row is selected
---@field disabled? string  why it cannot be chosen
---@field value? MoteJsonValue

---@alias MotePickRows MotePickRow[]|fun(): MotePickRow[]  a function is called when its tab is first shown. It may wait; the list says so and stays usable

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

---Open a list over the composer. The user types to filter: a row matches when
---its title, detail and preview together have every word. Escape closes it and
---leaves the draft alone. Returns at once. A second call replaces the list, and
---a list that Mote opened itself, such as `/resume`, stays. Not during setup.
---@param spec MotePickSpec
---@return nil
function mote.ui.pick(spec) end

---@class MoteNotice
---@field text string
---@field level "info"|"warning"|"error"
---@field owner string|nil  nil for Mote's own notices
---@field persist boolean

---@class MoteNoticeContext
---@field width integer
---@field theme string
---@field replay boolean  true when the notice is redrawn during a replay
---@field now_ms integer  monotonic milliseconds from the frontend clock; compare with a value stored earlier, never with wall time

--- Draw notices. Return rows (`{ lines = {...} }`) to draw them, `nil` for
--- the native look, or `false` to hide the notice. Errors fall back to the
--- native look and post a diagnostic.
---@alias MoteNoticeHook fun(notice: MoteNotice, ctx: MoteNoticeContext): MoteUiReturn|nil|false

---Draw notices from `mote.ui.notify` and the session. The callback gets the
---notice and context, and returns UI lines, `nil` for the native look or
---`false` to hide the notice. Replaces the previous notifier.
---@param callback MoteNoticeHook
---@return nil
function mote.ui.register_notice(callback) end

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

--- Draw the row above the composer that names another session on screen.
--- Return rows, `nil` for the native look, or `false` for none.
---Draw a banner while another session is shown in place of the open one.
---The callback gets `MoteShownContext` and returns UI lines, `nil` for the
---native look, or `false` to show none. Replaces the previous hook.
---@param callback fun(ctx: MoteShownContext): MoteUiReturn|nil|false
---@return nil
function mote.ui.register_shown(callback) end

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

--- Choose which views are drawn above the composer, and in what order. A view
--- that is not in the list is hidden and not asked to draw, Mote's own
--- included. `nil` draws all that no plugin suggests to hide, in the order of
--- `ctx.views`.
---Choose which views draw above the composer, and in what order. The callback
---gets the available views and returns placements; a view left out is hidden
---and not asked to draw, Mote's own included. `nil` draws all except those
---suggested hidden, in the order of `ctx.views`.
---@param callback fun(ctx: MoteViewsContext): MoteViewPlacement[]|nil
---@return nil
function mote.ui.register_layout(callback) end

---Only during setup; raises later.
---@param role string
---@param owner string
---@return nil
function mote.extensions.use(role, owner) end

---Estimate the tokens of plain `text` with the request budget's estimator
---(about one token per four characters by default).
---@param text string
---@return number
function mote.tokens.estimate(text) end

---Estimate the tokens of one message: an instruction (`kind = "instruction"`,
---`text`) or a conversation entry (`kind = "conversation"`, `entry`).
---@param message MoteMessageData
---@return number
function mote.tokens.estimate_message(message) end

---Append an extension entry to the open session's history, stamped with your
---extension's owner. `kind` names the entry; `payload` is arbitrary JSON data
---(or nil). Returns the new record position. Raises without an open session
---or when the history cannot be appended to.
---@param kind string
---@param payload MoteJsonValue|nil
---@return number
function mote.history.record_extension(kind, payload) end

---The display width in terminal cells of `text`, after ignoring control
---characters and counting wide characters as two cells.
---@param text string
---@return number
function mote.ui.display_width(text) end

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

--- Small per-user storage for this extension, kept under the user's settings
--- directory and shared by all Mote processes. No extension can read another's.
--- It is keyed by the extension's name, which for a plugin loaded by path is the
--- path as written in `init.lua`.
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
---@return string|nil err
function mote.settings.set(key, value) end

---Draw the composer, or a static style for it. A `MoteComposerHandler` gets
---`MoteComposerContext` and returns a `MoteComposerStyle` (or UI lines for the
---composer surface). Without a handler, the table is the style. Replaces the
---previous look or registration for this surface.
---@param registration MoteComposerRegistration
---@return nil
function mote.ui.register_composer(registration) end

---Draw or style the transcript messages around the user's and assistant's
---text. The handler gets a `MoteMessagesContext` with the `role`, and
---returns UI lines or a `MoteUiValue`. Part of a look; replaces its previous
---registration.
---@param registration MoteMessagesRegistration
---@return nil
function mote.ui.register_messages(registration) end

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

--- Draw a message that a plugin sent with `mote.agent.send`. Return rows, or
--- `nil` for the native look: a heading behind the mark of the `messages` role
--- `message`, and the body muted under it.
---@param callback fun(message: MoteAgentMessage, ctx: MoteAgentMessageContext): MoteUiReturn|nil
---@return nil
function mote.ui.register_agent_message(callback) end

---Draw one tool call's header row (the single-call surface) as UI lines, or
---return nil to keep the native look. Replaces the previous look's tools
---surface. See `mote.ui.register_tool_group` for a group's calls.
---@param registration MoteToolsRegistration
---@return nil
function mote.ui.register_tools(registration) end

---Register an explicit detailed-rendering override for one tool name.
---Returning nil defers to the tool-owned renderer or generic fallback.
---@param name string
---@param callback MoteToolDetailRenderer
---@return nil
function mote.ui.register_tool_detail(name, callback) end

---Draw the compact group of tool calls in the transcript. The handler gets a
---`MoteToolGroupContext` with the available width and the ordered calls, and
---returns UI lines (or nil for the native look). Replaces the previous group
---surface.
---@param registration MoteToolGroupRegistration
---@return nil
function mote.ui.register_tool_group(registration) end

---Draw the startup dashboard shown in a fresh, empty interactive session.
---The handler gets a `MoteStartupContext` with cached facts and dimensions and
---returns UI lines, or a static `MoteStartupStyle`. Replaces the previous
---startup surface.
---@param registration MoteStartupRegistration
---@return nil
function mote.ui.register_startup(registration) end

---Draw or style the footer status row. The handler gets a
---`MoteStatusContext` and returns UI lines or a `MoteStatusPresentation`.
---Replaces the previous status surface.
---@param registration MoteStatusRegistration
---@return nil
function mote.ui.register_status(registration) end

---Draw or style the list picker (such as `/model` choices). A handler gets a
---`MotePickerContext` and returns a `MotePickerStyle` or UI lines; a table is
---a static `MotePickerStyle`. Replaces the previous picker surface.
---@param registration MotePickerRegistration
---@return nil
function mote.ui.register_picker(registration) end

---Draw or style Markdown blocks in the transcript. A handler gets a
---`MoteMarkdownContext` and returns a `MoteMarkdownStyle`; a table is that
---style. Replaces the previous markdown surface.
---@param registration MoteMarkdownRegistration
---@return nil
function mote.ui.register_markdown(registration) end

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

---Set the gap between transcript blocks and the gutter before Rust-drawn
---prose and notices. A table gives `gap` (0-3) and `gutter` (0-8); a function
---is called for the current registration. Replaces previous settings.
---@param registration MoteTranscriptRegistration|fun(ctx: table): MoteTranscriptRegistration
---@return nil
function mote.ui.register_transcript(registration) end

-- ---------------------------------------------------------------------------
-- Plugin environment globals
-- ---------------------------------------------------------------------------

---@class MoteLuaGlobals
---@field null MoteNull

---@type MoteLuaGlobals
lua = { null = mote.null }
