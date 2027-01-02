---@meta
-- Options, exports and events of mote.processes.

---@class MoteProcessInfo
---@field id string such as `p1`
---@field name string
---@field command string
---@field cwd? string
---@field pid integer
---@field running boolean
---@field status string `running`, `stopping`, `succeeded`, `stopped`, `failed with exit code 1` or `ended by signal 9`
---@field exit? MoteProcessExit
---@field seconds integer how long it has run, or ran

---@class MoteProcessEvent
---@field kind "matched"|"succeeded"|"failed"|"stopped" `stopped` means by the user
---@field text? string for `matched`: the watched texts and their lines
---@field exit? MoteProcessExit

---Decide what the agent hears. Return `false` for nothing, `"quiet"` for a
---message that does not wake it, or a table to change either part. Anything
---else keeps the default: every event wakes it except `stopped`.
---@alias MoteProcessNotify fun(process: MoteProcessInfo, event: MoteProcessEvent): false|"quiet"|{ text?: string, wake?: boolean }|nil

---@class MoteProcessesDock
---@field singular? string
---@field plural? string
---@field tokens? { running?: MoteSemanticToken, stopping?: MoteSemanticToken, succeeded?: MoteSemanticToken, failed?: MoteSemanticToken, stopped?: MoteSemanticToken } of the status
---@field row? fun(process: MoteProcessInfo, default: MoteDockRow): MoteDockRow|nil change a row, or return nil to leave it out

---The footer item, which shows only while no plugin shows `dock_rows`.
---@class MoteProcessesLine
---@field words? { one?: string, many?: string } with `%d` for the number
---@field separator? string before the command
---@field tokens? { count?: MoteSemanticToken, separator?: MoteSemanticToken, hint?: MoteSemanticToken }

---The words of the list that the command opens.
---@class MoteProcessesPicker
---@field title? string
---@field empty? string
---@field stop? string
---@field back? string

---@class MoteProcessesOptions
---@field max_running? integer
---@field keep_finished? integer
---@field grace_ms? integer how long `start` waits for a command that fails at once
---@field tail_lines? integer last lines in a message about the end
---@field output_lines? integer default of the `output` action
---@field block_background? boolean refuse `&`, `nohup`, `setsid` and `disown` in the shell tool
---@field notify? MoteProcessNotify
---@field dock? MoteProcessesDock
---@field command? string|false its name
---@field line? MoteProcessesLine|false `false` offers no footer item
---@field picker? MoteProcessesPicker

---@alias MoteProcessAttention "turn"|"context"|"ignore"

---@class MoteProcessWatch
---@field pattern string literal by default; maximum 512 bytes
---@field mode? "literal"|"regex"
---@field stream? "stdout"|"stderr"|"both" defaults to both
---@field ['repeat']? boolean keep watching after the first match
---@field on? MoteProcessAttention defaults to turn

---@class MoteProcessNotifications
---@field log_matches? MoteProcessWatch[]
---@field exit? MoteProcessAttention ignore still records failures as context

---@class MoteProcessStart
---@field command string
---@field name? string
---@field cwd? string
---@field env? table<string, string>
---@field input? boolean
---@field notify? MoteProcessNotifications

---Exports: `mote.extensions.get("mote.processes", "list")`. An `id` may also be
---a name.
---@class MoteProcessesExports
---@field list fun(): MoteProcessInfo[]
---@field get fun(id: string): MoteProcessInfo
---@field output fun(id: string, lines?: integer): string[]
---@field start fun(spec: MoteProcessStart): MoteProcessInfo the agent is told of its end as usual
---@field stop fun(id: string) returns when it has ended
---@field write fun(id: string, text: string)
---@field dock_rows fun(): MoteDockRow[]

---Event `processes.changed`: `{ what: "started"|"stopping"|"ended", process: MoteProcessInfo }`
