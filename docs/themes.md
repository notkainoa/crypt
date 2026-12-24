# Themes

Crypt comes with two themes, each with a light and a dark form: **OpenCode** (the default) and
**Slate**. You can make your own: a theme is one small JSON file that starts from a built-in
and changes only the colours you name. Crypt reads your theme files when it opens and again
whenever you save one, without a restart.

## Where theme files go

In the `themes` folder beside your mail profile:

| System | Folder |
|---|---|
| macOS | `~/Library/Application Support/me.kainoa.aplos/themes` |
| Windows | `%APPDATA%\me.kainoa.aplos\themes` |
| Linux | `$XDG_DATA_HOME/me.kainoa.aplos/themes` (usually `~/.local/share/me.kainoa.aplos/themes`) |

Settings › Appearance has **Open themes folder** (it makes the folder if it isn't there yet) and
**Copy Slate as a new theme**, which writes `my-theme.json` with a few tokens to start from,
picks it, and shows it in the Finder. The command menu (⌘K) has both, and lists every theme as
"Theme: …".

A file's name is the theme's **id**: lowercase letters, digits and dashes, at most 48 characters,
ending in `.json`, and not `slate` or `opencode`. Crypt reads at most 64 files of up to 64 KB each.

## The format

```jsonc
// Comments like this one are allowed.
{
  "name": "Harbor",          // shown in Settings and ⌘K (one line, up to 40 characters)
  "extends": "slate",        // "slate" (the default) or "opencode"
  "accent": "teal",          // optional: the accent the theme comes with
  "light": {                 // any tokens, for light mode
    "page": "#f6f8f9",
    "sidebar": "oklch(0.93 0.03 215)",
    "accent": "#0b6a80"
  },
  "dark": {                  // and for dark mode
    "page": "#1d262b",
    "sidebar": "oklch(0.24 0.035 220)",
    "accent": "oklch(0.8 0.09 210)"
  }
}
```

Every key but `name` is optional. A token you don't set keeps the built-in's colour, so a theme
can change one thing. Unknown keys and tokens are errors, so a typo is caught rather than ignored.

### Colours

- `#rgb`, `#rgba`, `#rrggbb` or `#rrggbbaa` (sRGB)
- `oklch(L C H)` or `oklch(L C H / A)`: L from 0 to 1 (or 0% to 100%), C from 0 to 0.5, H in
  degrees, A from 0 to 1 (or a percentage)
- `transparent`

### Accent

`accent` names one of Crypt's nine accents: indigo, blue, teal, green, amber, vermilion, rose,
violet, ink (a built-in's own is blue). Picking the theme also picks that accent. While the accent
setting is the theme's own, the `accent` token's colour is used; choose another accent in Settings
and that accent's usual colour shows instead.

### How tokens combine

`page` also moves the colours Crypt works out from it: the segmented control's track and chosen
segment, initials avatars and, in dark, the solid button. `text` also sets `body` and the solid
button (in light; its words in dark), unless you set those yourself. Every other token replaces
exactly one colour. With the system's Increase Contrast on, the built-in's colours move a step
further apart; your own colours are drawn as you wrote them.

## Tokens

The names are the ones in Crypt's source (`apps/desktop/src/theme.rs`, `Ink`).

| Token | What it colours |
|---|---|
| `page` | The page every list and conversation sits on. Track, chosen, avatar and (in dark) primary are worked out from it unless you set them. |
| `sidebar` | The right column's ground, and the drawer's. |
| `raised` | Overlays: Settings, menus, the notice; the command menu in its dark form. In light, chosen follows it unless set. |
| `text` | Names, subjects, titles and the words on controls. Body and (in light) primary follow it unless set; on_primary too, in dark. |
| `body` | Message text. |
| `muted` | Secondary words: previews, row dates, labels. |
| `faint` | The quietest words: placeholders, counts, hints. |
| `accent` | Unread dots, keyboard focus rings, links and selected text. Used while the accent setting is the theme's own (see Accent). |
| `rule` | Hairlines between sections. |
| `edge` | A raised surface's hairline edge. |
| `hover` | A row or button under the pointer. Usually translucent (#rrggbbaa or oklch(… / A)). |
| `selected` | The cursor's row while the keys act elsewhere. |
| `list_cursor` | The mail list's cursor row while the keys act on the list. |
| `cursor` | The cursor's row in menus and other lists. |
| `selection` | The conversation open in the reader, in the list beside it. |
| `pressed` | A row or button being pressed. |
| `chip` | Keycaps and account chips. |
| `tray` | An open bundle's tray. |
| `avatar` | Initials avatars and bundle marks. In conversation turns, the fill follows the sender’s hue unless you set this token. |
| `avatar_text` | The letters on those avatars. In turns their default also follows the sender’s hue. |
| `turn_tint` | The fill behind your own conversation turns. By default it’s a translucent shade of your hue; set it to a colour such as `#789ac014` to use the same tint throughout that mode. |
| `track` | A segmented control's track. |
| `chosen` | Its chosen segment. |
| `chosen_edge` | The chosen segment's edge. |
| `primary` | The one solid button of a surface (Send, Open link). |
| `on_primary` | Its words. |
| `primary_edge` | Its edge. |

## Contrast

Crypt's own themes meet WCAG AA everywhere: words at least 4.5:1 on whatever they sit on, the
accent 4.5:1 as text and 3:1 as the unread dot. Your theme loads even if it doesn't; Settings then
says which pairs fall short, for example:

> faint.json loaded, but under WCAG AA: muted on page 2.6:1 (light), muted on list_cursor 2.1:1 (light) and 8 more.

The check covers `text`, `body`, `muted` and `faint` on `page`, `sidebar`, `raised` and the mail
list's cursor row (`list_cursor` over `page`), `accent` as text on `page` (4.5:1) and as the dot on
the cursor row (3:1), and `on_primary` on `primary`, in light and dark. Translucent fills are
blended in sRGB, as Crypt draws them.

## When a file is wrong

A file that can't be read, isn't valid JSON or names something Crypt doesn't know is left out, and
Settings › Appearance shows one line for it, such as

> broken.json isn't loaded: expected `,` or `}` at line 5 column 5

Fix the file and save it: the line goes and the theme appears. If the theme you chose is missing or
broken, Crypt draws OpenCode meanwhile and goes back to your theme once the file reads again.

## For agents and the command line

The same controls are on MCP and `inboxctl` (group Appearance):

- `list_themes`: the built-ins and your themes (id, name, what each extends, its accent), the
  files left out and why, the folder, and the chosen theme.
- `get_theme`, `set_theme`: the chosen theme by id. Setting one also sets its accent.
- `install_theme` (Manage): writes one theme file from `{"id": …, "theme": {…}}`, the theme as a
  file holds it, after checking it. It never takes a path, refuses the built-ins' ids, and replaces
  an existing file only with `"replace": true`. It doesn't pick the theme; `set_theme` does.

```sh
inboxctl control install_theme - <<'EOF'
{"id": "harbor", "theme": {"name": "Harbor", "extends": "slate",
  "light": {"page": "#f6f8f9", "sidebar": "oklch(0.93 0.03 215)", "accent": "#0b6a80"}}}
EOF
inboxctl control set_theme - <<< '{"value": "harbor"}'
```
