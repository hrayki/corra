# Themes

A theme sets the colours, fonts and corners of the whole app. **Settings › General** lists every theme. On a computer
with Omarchy, Desktop adds one more, **Omarchy**, which follows the computer's Omarchy theme and is the default there.

## Add a theme

A theme is a folder in `web/src/themes/`. The folder's name is the theme's id.

| File | What it holds | When it loads |
| --- | --- | --- |
| `index.ts` | the theme's name, modes and swatch colours | with the app |
| `values.css` | the theme's values, one block per mode | when the theme is picked |
| `theme.css` (optional) | every other rule, font imports and art | when the theme is picked |
| art (optional) | SVG or image files, referenced with a relative `url()` | when first drawn |

```ts
import type { ThemeInfo } from '..'

export default {
  name: 'Harbor',
  modes: ['light', 'dark'],
  swatches: {
    light: { bg: '#f7f9fb', panel: '#eef2f6', raised: '#ffffff', line: '#d5dde6',
             ink: '#14202b', mute: '#46576a', faint: '#8494a6', accent: '#1f6feb' },
    dark: { bg: '#0d151c', panel: '#121c25', raised: '#17232e', line: '#2a3a49',
            ink: '#dde6ee', mute: '#a9b8c6', faint: '#7d8d9c', accent: '#58a6ff' },
  },
} satisfies ThemeInfo
```

The app finds every folder on its own, so nothing else changes. A theme with one mode hides the **Mode** switch
(Auto, Light, Dark) while it's picked, and lists only that mode under `swatches`.

The swatches in **Settings › General** draw each theme from the eight colours in `index.ts`, so the app never loads a
theme it isn't showing. `web/tests/themes.test.ts` fails when they differ from `values.css`.

`values.css` sets values and nothing else, one block per mode. A theme with one mode needs only the first block.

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

Keep the selectors exactly this shape. Put every colour, wallpaper and dim value here, not in `theme.css`: the
contrast test in `web/tests/themes.test.ts` reads them from `values.css`.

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

Each part of the app has values of its own. Left out, each follows the value in the last column.

| Value | What it colours | Follows |
| --- | --- | --- |
| `--sidebar-bg` | the sidebar | `--panel` |
| `--sidebar-text`, `--sidebar-mute` | text in the sidebar | `--ink`, `--mute` |
| `--sidebar-border` | the sidebar's edge | `--line` |
| `--sidebar-row-hover`, `--sidebar-row-selected` | a thread row under the pointer, and the open one | a tint of `--ink` |
| `--header-bg`, `--header-border` | the bar above a thread, shown where its card has no room beside the chat | `--bg`, `--line` |
| `--chat-bg` | behind the messages | `--bg` |
| `--composer-bg`, `--composer-border` | the composer | `--raised`, `--line` |
| `--composer-focus` | the composer's border while you type | `--faint` |
| `--user-message-bg`, `--user-message-text` | your messages | `--panel`, `--ink` |
| `--agent-message-bg` | the agent's messages | transparent |
| `--code-bg` | code blocks | `--panel` |
| `--menu-bg` | menus | `--raised` |
| `--dialog-bg` | dialogs and the command palette | `--raised` |

The rest aren't colours:

- `--round` scales every corner: `1` is Corra's, `0` is square, `2` is twice as round.
- `--font-sans` and `--font-mono` set the fonts. The app loads nothing from other sites, so a font ships with it: a
  package in `web/package.json`, imported from `theme.css`, or a file in the theme's folder.
- `--sidebar-wallpaper` and `--chat-wallpaper` take a `url()` to art in the theme's folder. The art covers the area,
  behind everything in it.
- `--wallpaper-dim` is how much of the area's own colour is laid over the art, from `0` (art at full strength) to `1`
  (art hidden). The contrast test assumes the art can be black or white anywhere, so text passes at about `0.8`.
- `--glass-blur` is a length. It blurs what's behind the composer and menus, and behind the sidebar on a phone. Give
  those areas a see-through colour for it to show. Dialogs and the command palette sit on a scrim that is already
  blurred, so their own blur shows nothing: keep `--dialog-bg` solid.
- `--motion` is `1`, and `0` when the system asks for reduced motion. Write every duration as
  `calc(9s * var(--motion))`, so the theme holds still for people who asked for that.

## More than values

`theme.css` can style anything else. Start every rule with `:root[data-theme-name='harbor']`, so it applies only
while the theme is picked. A theme changes how the app looks, not how it works.

Each part of the app carries a `data-ui` attribute that stays the same when the markup changes. Select on these, not
on class names:

| `data-ui` | The part |
| --- | --- |
| `sidebar`, `sidebar-wallpaper` | the sidebar, and the layer that holds its art |
| `thread-row` | a thread in a list; the open one also has `data-selected="true"` |
| `project-icon` | a project's icon |
| `header` | the bar above a thread, shown where its card has no room beside the chat |
| `chat`, `chat-wallpaper`, `timeline` | a thread's page, the layer that holds its art, and its messages |
| `user-message`, `agent-message` | one message |
| `tool-call`, `code-block` | a tool call and a code block in a message |
| `composer` | the box you type in |
| `side-panel`, `changes-panel`, `files-panel`, `terminal-panel` | the panel beside a thread and its three tabs |
| `command-palette`, `dialog`, `menu` | what opens over the page |
| `button`, `input` | every button and text field |

The chat's art shows only in a thread. For art behind every page, give `main` the background in `theme.css` and hide
`chat-wallpaper`, as the Christmas, Glasshouse and Blueprint themes do. Lay the dim over it yourself, so the text
stays as readable as the contrast test assumed:

```css
:root[data-theme-name='harbor'] main {
  background:
    linear-gradient(rgb(from var(--chat-bg) r g b / var(--wallpaper-dim)) 0 0),
    var(--chat-wallpaper) center / cover no-repeat;
}

:root[data-theme-name='harbor'] [data-ui='chat'] {
  background-color: transparent;
}

:root[data-theme-name='harbor'] [data-ui='chat-wallpaper'] {
  display: none;
}
```

Anything else you draw behind text, such as falling snow, stays within the same limit: no stronger than
`calc(1 - var(--wallpaper-dim))`.

## Try it

Start a dev hub and take screenshots in the theme, as [development.md](development.md) describes:

```bash
scripts/dev-hub up --seed
scripts/shots --theme harbor settings '#/'
```

`--theme` takes the folder's name. Each page comes out in light and dark; a theme with one mode shows the same mode in
both.
