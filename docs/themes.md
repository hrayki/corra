# Themes

A theme sets the colours, fonts and corners of the whole app. **Settings › General** lists every theme. On a computer
with Omarchy, Desktop adds one more, **Omarchy**, which follows the computer's Omarchy theme and is the default there.

## Add a theme

A theme is a folder in `web/src/themes/`. The folder's name is the theme's id. Its `index.ts` names the theme, says
which modes it has, and imports its stylesheet:

```ts
import './theme.css'
import type { ThemeInfo } from '..'

export default { name: 'Harbor', modes: ['light', 'dark'] } satisfies ThemeInfo
```

The app finds every folder on its own, so nothing else changes. A theme with one mode hides the **Mode** switch
(Auto, Light, Dark) while it's picked.

`theme.css` sets the theme's values, one block per mode. A theme with one mode needs only the first block.

```css
[data-theme-name='harbor'] {
  --bg: #f7f9fb;
  --ink: #14202b;
  --accent: #1f6feb;
}

[data-theme-name='harbor'][data-theme='dark'] {
  --bg: #0d151c;
  --ink: #dde6ee;
  --accent: #58a6ff;
}
```

Keep the selectors exactly this shape: the swatches in **Settings › General** draw each theme by putting the same two
attributes on a small box.

## Values

A value the theme leaves out keeps Corra's own for that mode, from the top of `web/src/index.css`.

| Value | What it colours |
| --- | --- |
| `--bg` | the page |
| `--panel` | the sidebar and other recessed areas |
| `--raised` | cards, menus and the composer |
| `--line` | borders and dividers |
| `--ink` | text |
| `--mute` | secondary text |
| `--faint` | hints and placeholders |
| `--accent` | what's picked or can be pressed, and a working thread |
| `--ok` | something that worked or is awake |
| `--warn` | a thread that needs you |
| `--bad` | errors and failed threads |
| `--done` | a finished thread you haven't read |
| `--series-1` to `--series-4` | each agent's colour in usage charts |
| `--selection` | the background of selected text |
| `--shadow` | the shadow under menus, popovers and the command palette |
| `--ansi-0` to `--ansi-15` | the terminal's 16 colours; without them it uses its own |
| `color-scheme` | `light` or `dark`, for scrollbars and form controls |

Two more aren't colours:

- `--round` scales every corner: `1` is Corra's, `0` is square, `2` is twice as round.
- `--font-sans` and `--font-mono` set the fonts. The app loads nothing from other sites, so a font ships with it: a
  package in `web/package.json`, or a file in the theme's folder.

## More than values

A theme can style anything else too. Start every such rule with `:root[data-theme-name='harbor']`, so it applies only
while the theme is picked. A theme changes how the app looks, not how it works.

## Try it

Start a dev hub and take screenshots in the theme, as [development.md](development.md) describes:

```bash
scripts/dev-hub up --seed
scripts/shots --theme harbor settings '#/'
```

`--theme` takes the folder's name. Each page comes out in light and dark; a theme with one mode shows the same mode in
both.
