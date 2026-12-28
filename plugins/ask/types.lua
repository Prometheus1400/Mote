---@meta
-- Options, exports and events of mote.ask.

---@class MoteAskOption
---@field label string
---@field description? string
---@field preview? string plain text with line breaks, shown while the option is under the cursor

---@class MoteAskQuestion
---@field question string
---@field name? string what it is about, in a word or two; names the answer
---@field options? (MoteAskOption|string)[] without any, the user types the answer
---@field multiple? boolean the user may choose several

---@class MoteAskSpec
---@field questions MoteAskQuestion[]

---@class MoteAskAnswer
---@field question string
---@field name string
---@field chosen string[] labels
---@field text? string the user's own words

---@class MoteAskResult
---@field skipped boolean the user closed it
---@field answers MoteAskAnswer[] the ones given before that

---What `render` gets.
---@class MoteAskShown
---@field question MoteAskQuestion
---@field index integer
---@field count integer
---@field cursor integer the option that `answer` takes, or one more than there are for the user's own words
---@field checked string[] labels

---@class MoteAskKeys false binds none
---@field up? string|false
---@field down? string|false
---@field answer? string|false
---@field check? string|false for questions with several answers
---@field back? string|false to the question before
---@field skip? string|false closes the question; the turn goes on

---@class MoteAskWords
---@field progress? string a format
---@field select? string
---@field check? string
---@field answer? string
---@field own? string in the row for the user's own words
---@field open? string instead of it, for a question without options
---@field back? string
---@field skip? string
---@field waiting? string in the working row
---@field more? string a format, for the rows of a preview that do not fit
---@field no_preview? string for an option without one, next to options that have one

---@class MoteAskPreview
---@field beside? integer from this many columns the preview is beside the options, and below them otherwise
---@field max_rows? integer
---@field border? string[] top left, line, top right, side, bottom left, bottom right

---@class MoteAskFrame
---@field top? string|false repeated over the row above the question; "" is a blank row
---@field bottom? string|false
---@field background? MoteSemanticToken|false

---@class MoteAskWidget
---@field frame? MoteAskFrame|false what sets it apart, from side to side
---@field cursor? string in the row for the user's own words
---@field preview? MoteAskPreview|false `false` shows none
---@field mark? string before the question
---@field marker? string before the option under the cursor
---@field margin? integer|{ left?: integer, right?: integer } blank columns at the sides; what is not given is that of `mote.widgets`, of the look, or 1 and 0
---@field indent? string
---@field numbers? boolean
---@field icons? { answered?: string, checked?: string, unchecked?: string }
---@field separator? string
---@field words? MoteAskWords
---@field hint? boolean the row that names the keys
---@field tokens? table<"mark"|"question"|"answered"|"marker"|"selected"|"option"|"description"|"hint"|"preview"|"border"|"frame"|"text"|"placeholder", MoteSemanticToken>
---@field render? fun(shown: MoteAskShown, ctx: MoteViewContext, default: MoteViewNode): MoteUiReturn draw it yourself; `default.input` is the row for the user's own words

---@class MoteAskPluginOptions
---@field about? string what the model reads about when and how to ask
---@field guard_ms? integer how long a new question ignores the answer key, which may have been meant for something else
---@field keys? MoteAskKeys
---@field widget? MoteAskWidget

---Exports: `mote.extensions.get("mote.ask", "ask")`
---@class MoteAskExports
---@field ask fun(spec: MoteAskSpec): MoteAskResult waits for the user; raises an error without a terminal

---Sent as `ask.opened` when a question comes on screen. `ask.closed` has no fields.
---@class MoteAskOpened
---@field questions MoteAskQuestion[]

---What a look can offer for `mote.ask`.
---@class MoteAskLook
---@field widget? MoteAskWidget
