---@meta
-- Options, exports and events of mote.activity.

---@class MoteActivityTurn
---@field turn integer
---@field status "running"|"completed"|"failed"|"interrupted"
---@field step integer model replies so far
---@field attempt integer above 1 while a request is being retried
---@field retry? { reason: string, delay_ms: integer, max_attempts: integer } why the request is sent again, and how long Mote waits first
---@field running string[] names of the tools running now
---@field call? MoteActivityCall the call that runs, or the last one until the next reply
---@field elapsed_ms integer
---@field usage MoteUsage the turn so far; a counter the provider does not report is missing
---@field error? string
---@field text table<MoteActivityPart, string> ready-made text; a part with nothing to say is missing

---@class MoteActivityCall
---@field id string
---@field name string
---@field argument? string what the call is about, such as its command or path
---@field arguments? string all the arguments, for a call with no `argument`
---@field status "running"|"done"|"failed"
---@field waiting integer calls of the same reply that run after it
---@field elapsed_ms? integer since it was first drawn; only with `working.call`

---@class MoteActivityCallStyle
---@field icons? table<string, string> by tool name, and `other`
---@field tokens? table<string, MoteSemanticToken> of the icons, by tool name, and `other` and `failed`

---@alias MoteActivityPart "status"|"step"|"attempt"|"retry"|"tools"|"input"|"output"|"cache"|"elapsed"|"age"

---Draw a row yourself. `default` is what the plugin would have drawn.
---@alias MoteActivityRender fun(turn: MoteActivityTurn, ctx: MoteViewContext, default: MoteViewNode): MoteUiReturn

---@class MoteActivityWorking
---@field frames? string[] one frame stops the animation
---@field interval_ms? integer time between frames
---@field label? string shown when no tool runs
---@field suffix? string after the label
---@field bold? boolean the label
---@field around? string[] what comes before and after the parts
---@field hint? string|false after the key that interrupts, as the last part
---@field call? boolean|MoteActivityCallStyle show what the running call does, after the parts, in place of the tool names
---@field parts? MoteActivityPart[]
---@field tokens? { icon?: MoteSemanticToken, label?: MoteSemanticToken, parts?: MoteSemanticToken }
---@field render? MoteActivityRender

---@class MoteActivitySummary
---@field prefix? string
---@field parts? MoteActivityPart[]
---@field token? MoteSemanticToken
---@field render? MoteActivityRender

---@class MoteActivityOptions
---@field view? boolean `false` draws nothing; the exports and the event still work
---@field separator? string
---@field gap? integer blank rows between the text and the row
---@field margin? integer|{ left?: integer, right?: integer } blank columns at the sides; what is not given is that of `mote.widgets`, of the look, or 0
---@field working? MoteActivityWorking|false
---@field summary? MoteActivitySummary|false

---Exports: `mote.extensions.get("mote.activity", "get")`
---@class MoteActivityExports
---@field draws_working fun(): boolean whether it shows a running turn, so that a look need not
---@field get fun(): MoteActivityTurn|nil the running turn, or the last one of this session
---@field format fun(turn: MoteActivityTurn, parts: MoteActivityPart[]): string

---Event `activity.changed`, with the turn as `get` returns it: sent when a turn
---starts or ends, a reply arrives, a tool finishes or a request is retried.
