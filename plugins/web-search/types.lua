---@meta
-- Options and exports of mote.web-search.

---@class MoteWebSearchRequest
---@field query string
---@field urls string[] pages to read as well; may be empty

---@class MoteWebSearchResult
---@field text string the answer
---@field sources? MoteSource[] the pages it is based on

---@class MoteWebSearchOptions
---@field about? string what the model reads about when to search
---@field search? fun(request: MoteWebSearchRequest, mote: table): MoteWebSearchResult|string searches with another service
---@field model? string `connection:model-id` to search with, instead of the model in use
---@field effort? string for the search only
---@field instructions? string what the searching model is told
---@field max_sources? integer

---Exports: `mote.extensions.get("mote.web-search", "search")`
---@class MoteWebSearchExports
---@field search fun(request: string|{ query: string, urls?: string[] }): MoteWebSearchResult
