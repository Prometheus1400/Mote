# Bundled theme families

These palettes are adapted from pinned upstream palette sources. The bundled
Luau files register ordinary themes through `mote.register_theme`; no Rust code
special-cases their names or colors.

| Family | Repository | Commit | Upstream paths | Bundled file |
| --- | --- | --- | --- | --- |
| Catppuccin | https://github.com/catppuccin/palette | `07d02aa110ef9eb7e7427afca5c73ba9cf7f8ebd` | `palette.json` (`latte`, `frappe`, `macchiato`, `mocha`) | `bundled/ui/themes/catppuccin.luau` |
| Tokyo Night | https://github.com/folke/tokyonight.nvim | `590951094a8f0b422b17c45788500fd719de86aa` | `lua/tokyonight/colors/{night,storm,moon,day}.lua`, `util.lua`, `extras/opencode/tokyonight_day.json` | `bundled/ui/themes/tokyo-night.luau` |
| Rosé Pine | https://github.com/rose-pine/palette | `92af52b465ab6e47437aca223c9b8d3009a2023b` | `palette.json` (`main`, `moon`, `dawn`) | `bundled/ui/themes/rose-pine.luau` |

## Modifications

- Upstream palette values are mapped onto Mote's semantic theme tokens.
- `diff.addedBackground` and `diff.removedBackground` are not upstream stops;
  they are composed from each variant's base background and upstream
  green/red at 20% for dark palettes and 24% for light palettes.
- User and tool rows tint the dark base or mix 8% of a palette color into
  white for light variants. Some muted text and running indicators blend
  toward the foreground to keep them legible on those rows.
- Tokyo Night `night` uses `storm` with the three background overrides from
  `colors/night.lua`; `day` uses the resolved palette from the pinned
  `extras/opencode/tokyonight_day.json` output.
- The bundled Luau files are new adaptations, not copies of upstream theme
  implementations. Upstream license texts are retained beside this notice.
