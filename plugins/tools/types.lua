---@meta
-- Options of mote.tools.

---Words of one kind of call, by what became of it.
---@class MoteToolVerbs
---@field running? string
---@field success? string
---@field failed? string
---@field cancelled? string
---@field unresolved? string

---@class MoteToolBlocks
---@field header? "verb"|"name" `Ran cargo test` or `Bash(cargo test)`
---@field mark? string before each header
---@field gap? integer blank rows between two calls
---@field names? table<string, string> name shown for each kind of call, such as `shell`
---@field mcp? string format of the server and the tool
---@field verbs? table<string, MoteToolVerbs> by kind of call; `generic` is every other tool
---@field explored? boolean reads one after the other are one block
---@field result? { first?: string, rest?: string, child?: string, rows?: integer, tail?: boolean, diff_rows?: integer, status?: boolean, hint?: string }
---@field words? table<string, string>
---@field tokens? table<"mark"|"verb"|"name"|"command"|"argument"|"output"|"failed_output"|"error"|"muted", MoteSemanticToken|table<"running"|"success"|"failed"|"cancelled"|"unresolved", MoteSemanticToken>> `mark` can have one for each state

---@class MoteToolSummary
---@field icons? table<string, string> by kind of call, and `skill`, `other` and `failed`
---@field tokens? table<string, MoteSemanticToken> of the icons, by kind of call, and `other`
---@field layouts? table<string, "one"|"one_if_alone"|"shared"> a preview of its own, one only when it is the only call of its kind in the group, or a shared row
---@field diff_rows? integer
---@field code_rows? integer
---@field command_rows? integer
---@field output_rows? integer
---@field duration? boolean
---@field done_todos? boolean show calls of a todo tool that succeeded

---@class MoteToolNotice
---@field mark string
---@field token MoteSemanticToken of the mark
---@field text MoteSemanticToken

---@class MoteToolNotices
---@field info MoteToolNotice also for a level that is not given
---@field warning? MoteToolNotice
---@field error? MoteToolNotice
---@field rest string before every row but the first

---What a look can offer as `tools_options`.
---@class MoteToolsLook
---@field layout? "native"|"blocks"|"summary"
---@field blocks? MoteToolBlocks
---@field summary? MoteToolSummary
---@field notices? MoteToolNotices|false false: Mote's own

---@class MoteToolsOptions : MoteToolsLook
---@field render? fun(ctx: MoteToolGroupContext, default: MoteUiLine[]?): MoteUiReturn|nil draw calls yourself. `default` is nil when Mote draws them, and so is a result of nil
