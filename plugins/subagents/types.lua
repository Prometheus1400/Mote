---@meta
-- Options, exports and events of mote.subagents.

---@alias MoteSubagentStatus "starting"|"running"|"stopping"|"finished"|"failed"|"stopped"|"saved"

---@class MoteSubagentRun
---@field id string such as `a1`
---@field agent string
---@field title string
---@field task string
---@field status MoteSubagentStatus `saved`: from before a reload or restart
---@field running boolean
---@field seconds integer how long it has run, or ran
---@field calls integer tool calls so far
---@field tokens? integer the size of its context at its newest reply
---@field activity? string what it did last, such as `read src/store/mod.rs`; only while it runs
---@field answer? string
---@field error? string why it failed
---@field session? string id of its session in `store`
---@field connection? string
---@field model? string unset until it is known, when it has the model of the open session
---@field effort? string how hard it thinks; unset while only its connection knows
---@field cwd string
---@field pid? integer

---@class MoteSubagentEvent
---@field kind "finished"|"failed"|"stopped"|"quiet" `stopped` means by the user; `quiet` that it has shown no progress for `quiet_after`
---@field text string what the agent would hear

---Decide what the agent hears. Return `false` for nothing, `"quiet"` for a
---message that does not wake it, or a table to change either part. Anything
---else keeps the default: every event wakes it except `stopped`. Not asked
---when a call waits for the answer.
---@alias MoteSubagentNotify fun(run: MoteSubagentRun, event: MoteSubagentEvent): false|"quiet"|{ text?: string, wake?: boolean }|nil

---What `launch` may change. A continued run keeps what it was started with.
---@class MoteSubagentLaunch
---@field agent string
---@field task string
---@field title string
---@field prompt string the text of its file; the rules for every agent come before it
---@field tools? string[] the only tools it gets; `*` stands for anything
---@field hide? string[] tools it does not get, nor any agent it starts; goes before `tools`
---@field connection? string needs `model`
---@field model? string unset: that of the open session
---@field effort? string
---@field cwd string
---@field depth integer 1 for an agent of the main one, 2 for an agent of that

---@class MoteSubagentModel
---@field name? string what a call, `general` and `model` in a file call it; default `model`
---@field model string
---@field connection? string default the current one
---@field effort? string

---The agent `general`, which comes with the plugin. It says nothing about one of
---your own with that name: that one has a file.
---@class MoteSubagentsGeneral
---@field model? string the model it has when a call names none, or `inherit` for that of the agent that starts it; without it, every call has to name one
---@field effort? string

---A running agent in the widget.
---@class MoteSubagentRow: MoteSubagentRun
---@field color? MoteSemanticToken from its file
---@field open boolean its conversation is on screen

---@class MoteSubagentsWidget
---@field max_rows? integer
---@field margin? integer|{ left?: integer, right?: integer } blank columns at the sides; what is not given is that of `mote.widgets`, of the look, or 0
---@field heading? string `""` leaves the heading out
---@field frames? string[] one frame stops the animation, none leaves it out
---@field interval_ms? integer time between frames
---@field separator? string
---@field parts? ("id"|"name"|"model"|"title"|"calls"|"tokens"|"time"|"activity")[] in this order; a narrow row leaves some out
---@field rail? { row?: string, last?: string } what comes before a row, and before the last one
---@field words? { starting?: string, thinking?: string, open?: string, stopping?: string, more?: string } `more` has a `%d`
---@field tokens? table<"heading"|"rail"|"mark"|"name"|"model"|"title"|"facts"|"activity"|"open"|"stopping", MoteSemanticToken>
---@field render? fun(runs: MoteSubagentRow[], ctx: MoteViewContext, default: MoteViewNode): MoteUiReturn draw it yourself

---@class MoteSubagentsDock
---@field singular? string
---@field plural? string
---@field tokens? table<MoteSubagentStatus, MoteSemanticToken>
---@field row? fun(run: MoteSubagentRun, default: MoteDockRow): MoteDockRow|nil change a row, or return nil to leave it out

---@class MoteSubagentsOptions
---@field dirs? string[] later ones win; a relative one is looked for from the repository's root down to the session's folder
---@field general? MoteSubagentsGeneral|false `false` leaves the agent `general` out
---@field models? (string|MoteSubagentModel)[] what a call may choose from; default all that `/model` offers
---@field hide? string[] tools no agent gets; `*` stands for anything
---@field background? boolean whether `start` returns at once when the call does not say
---@field max_running? integer
---@field max_depth? integer 1: agents cannot start agents
---@field max_nested? integer how many one agent may have running
---@field prompt? fun(default: string, run: MoteSubagentLaunch): string what every agent is told first
---@field quiet_after? number seconds; 0 is never
---@field store? string defaults to `agent-sessions` under `mote.store.root()`; overrides may be absolute, start with `~/`, or be relative to the open session's directory
---@field launch? fun(run: MoteSubagentLaunch): MoteSubagentLaunch|nil, string? change a run, or refuse it with a reason
---@field notify? MoteSubagentNotify
---@field widget? MoteSubagentsWidget|false `false` draws nothing above the composer
---@field command? string|false its name
---@field picker? { title?: string, empty?: string, open?: string, stop?: string, back?: string } words of the list that the command opens
---@field dock? MoteSubagentsDock

---@class MoteSubagentStart
---@field task string
---@field title? string
---@field agent? string also a hidden one
---@field model? string a name from `models`, any other model, or `inherit`; needed if the agent has none
---@field connection? string
---@field effort? string
---@field tools? string[]
---@field hide? string[] instead of `hide` in its file
---@field cwd? string

---Exports: `mote.extensions.get("mote.subagents", "list")`.
---@class MoteSubagentsExports
---@field list fun(): MoteSubagentRun[]
---@field get fun(id: string): MoteSubagentRun
---@field output fun(id: string): string its answer, or what it is doing
---@field start fun(spec: MoteSubagentStart): MoteSubagentRun the agent hears of the answer as usual
---@field message fun(id: string, text: string): MoteSubagentRun corrects it, or continues it once it has ended
---@field stop fun(id: string) returns when it has stopped
---@field show fun(id: string) puts its conversation on screen
---@field dock_rows fun(): MoteDockRow[]

---Event `subagents.changed`: `{ what: "started"|"running"|"progress"|"stopping"|"ended", run: MoteSubagentRun }`
