# Bundled theme families

These palettes are adapted from pinned upstream palette sources. The bundled
Lua 5.4 files register ordinary themes through `mote.register_theme`; no Rust code
special-cases their names or colors.

| Family | Repository | Commit | Upstream paths | Bundled file |
| --- | --- | --- | --- | --- |
| Catppuccin | https://github.com/catppuccin/palette | `07d02aa110ef9eb7e7427afca5c73ba9cf7f8ebd` | `palette.json` (`latte`, `frappe`, `macchiato`, `mocha`) | `bundled/ui/themes/catppuccin.lua` |
| Tokyo Night | https://github.com/folke/tokyonight.nvim | `590951094a8f0b422b17c45788500fd719de86aa` | `lua/tokyonight/colors/{night,storm,moon,day}.lua`, `util.lua`, `extras/opencode/tokyonight_day.json` | `bundled/ui/themes/tokyo-night.lua` |
| Rosé Pine | https://github.com/rose-pine/palette | `92af52b465ab6e47437aca223c9b8d3009a2023b` | `palette.json` (`main`, `moon`, `dawn`) | `bundled/ui/themes/rose-pine.lua` |

## Modifications

- Upstream palette values are mapped onto Mote's semantic theme tokens.
- Catppuccin semantic roles follow the Pi Catppuccin Mocha reference theme
  (`catppuccin-mocha.json`) and the quiet-transcript extension's tool icon and
  `diff-blocks.ts` palettes (inspected 2026-12-23). Accent and cursor use
  mauve, composer borders use `surface2`, user text and merged code use `text`,
  and syntax types use yellow. Dark tool rows use `surface0` for pending and
  16% green/red over `base` for success/error; light rows keep readable washes.
- `diff.addedBackground` and `diff.removedBackground` are deterministic blends.
  Catppuccin mixes upstream green/red into the variant `mantle` at 20%, with
  35% emphasis backgrounds. Other families mix upstream green/red into each
  variant's base at 20% dark/24% light, with 36%/30% emphasis backgrounds.
- User and tool rows tint the dark base or mix 8% of a palette color into
  white for light variants. Some muted text and running indicators blend
  toward the foreground to keep them legible on those rows.
- Tokyo Night `night` uses `storm` with the three background overrides from
  `colors/night.lua`; `day` uses the resolved palette from the pinned
  `extras/opencode/tokyonight_day.json` output.
- The bundled Lua 5.4 files are new adaptations, not copies of upstream theme
  implementations. Upstream license texts are retained beside this notice.
