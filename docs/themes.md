# Themes

A theme is a whole look: colours, fonts, pictures, any CSS you like, and a moving scene if you want one. **Settings ›
General** lists the themes on [themes.corra.build](https://themes.corra.build/list.json). On a computer with Omarchy, Desktop adds
one more, **Omarchy**, which follows the computer's Omarchy theme and is the default there.

Ctrl+Alt+C (⌘⌥C on a Mac) goes back to Corra's own look at any time. So does opening the app with `?theme=corra`.

## How a theme reaches the app

The hub reads the list of themes from the shelf, a folder of static files, and fetches a theme's files when someone
picks it. It checks each file against the SHA-256 in the list and keeps a copy in its data folder, so a theme in use
needs the shelf only once. Desktop keeps a copy too. `CORRA_THEMES` points a hub at a shelf of your own, as an
`https://` address or a `file://` folder.

## Make a theme

A theme is a folder. Its name is the theme's id, in lowercase letters, digits and hyphens.

| File | What it holds |
| --- | --- |
| `theme.json` | its name, modes, scene and credits |
| `theme.css` | every value and rule |
| anything else | the pictures, fonts and scene files those two name |

```json
{
  "name": "Harbor",
  "modes": ["light", "dark"],
  "scene": { "file": "scene.js", "front": true, "files": ["boat.webp"] },
  "credits": { "dark": "Harbour at night, 1890. Public domain" }
}
```

Only `name` and `modes` are required. With one mode, the **Mode** switch hides while the theme is on. A mode's credit
shows under the themes in Settings.

A file can be `css`, `js`, `glsl`, `json`, `webp`, `avif`, `png`, `jpg`, `svg`, `woff2` or `bin`, up to 16 MB, and a
theme up to 48 MB.

```css
:root {
  --bg: #f7f9fb;
  --ink: #14202b;
  --accent: #1f6feb;
  --art: url('./harbour.webp');
}

:root[data-theme='dark'] {
  --bg: #0d151c;
  --ink: #dde6ee;
  --accent: #58a6ff;
}
```

## Try it

```bash
scripts/theme harbor /tmp/shelf
```

This opens the theme on real pages, in each mode, in a small and a wide window, with the side panel open and on a phone.
It scrolls the thread and compares every text with the pixels behind it, down to the small grey text that shows on
hover. Text needs a contrast of 4.5:1, and hints and status colours 3:1. It also refuses a theme that hides or covers a
request. A theme that passes is packed into the shelf at `/tmp/shelf`, with the swatches Settings shows. When text is
hard to read, strengthen its colour, move the bright or busy part of the picture, or raise the veil.

To use it, start a hub with `CORRA_THEMES=file:///tmp/shelf`. `CORRA_THEMES=file:///tmp/shelf scripts/dev-hub up --seed`
starts a throwaway one.

## Values

Set these on `:root`. One you leave out keeps Corra's own for that mode, from the top of `web/src/index.css`.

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
| `--step-read`, `--step-find`, `--step-edit`, `--step-run`, `--step-test`, `--step-web`, `--step-agent`, `--step-ask` | the icon of each kind of step an agent takes |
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
| `--chat-bg` | behind the messages and every other page | `--bg` |
| `--card-bg` | cards in the sidebar and on a page | `--raised` |
| `--composer-bg`, `--composer-border` | the composer, always solid | `--raised`, `--line` |
| `--composer-focus` | the composer's border while you type | `--faint` |
| `--user-message-bg`, `--user-message-text` | your messages | `--panel`, `--ink` |
| `--agent-message-bg` | the agent's messages | transparent |
| `--code-bg` | code blocks | `--panel` |
| `--menu-bg` | menus, always solid | `--raised` |
| `--dialog-bg` | dialogs and the command palette, always solid | `--raised` |

Only the sidebar's cards can be see-through. Corra makes everything else that `--raised` and `--card-bg` colour solid.

The rest aren't colours:

- `--round` scales every corner: `1` is Corra's, `0` is square, `2` is twice as round.
- `--font-sans` and `--font-mono` set the fonts. The app loads nothing from other sites, so put the font in the theme's
  folder and name it in an `@font-face`.
- `--art` takes a `url()` to a picture in the theme's folder. It covers the whole window, behind everything.
  `--art-position` is the part that stays in view when the window crops it, like `50% 30%`.
- Two veils lay an area's own colour over the picture, from `0` (the picture at full strength) to `1` (hidden).
  `--text-veil` covers a thread or a page, and `--sidebar-veil` the sidebar. Each is one even tone from edge to edge.
  Without a picture, leave both out.
- `--page-veil` takes the place of `--text-veil` on pages of small text, like Settings and Usage. It is at least `0.78`
  unless you set it.
- `--text-halo` is a `text-shadow` for text that sits on the picture. Bubbles, cards, menus and the composer leave it
  out.
- `--motion` is `1`, and `0` when the system asks for reduced motion. Write every duration as `calc(9s *
  var(--motion))`, so the theme holds still for people who asked for that.

## Rules of your own

`theme.css` can style anything else in the app. Each part carries a `data-ui` attribute that stays the same when the
markup changes, so select on these, not on class names:

| `data-ui` | The part |
| --- | --- |
| `art` | the layer behind the whole window that holds the picture |
| `scene` | the frames a scene draws in |
| `sidebar` | the sidebar |
| `project-card` | a project and its threads in the sidebar |
| `agent-card` | an agent on the All agents page; a scene gets it as a `project-card` |
| `thread-row` | a thread in a list; the open one also has `data-selected="true"` |
| `project-icon` | a project's icon |
| `chat`, `timeline` | a thread's page, and its messages |
| `content` | everything written on a thread or the New thread page, so a scene knows where the empty space is |
| `header` | the bar at the top of a thread on a phone, always solid |
| `thread-card` | the thread's details, which open beside the sidebar and from the thread's name |
| `user-message`, `agent-message` | one message |
| `tool-call`, `code-block` | a tool call and a code block in a message |
| `composer` | the box you type in |
| `side-panel`, `changes-panel`, `files-panel`, `terminal-panel` | the panel beside a thread and its three tabs |
| `command-palette`, `dialog`, `menu` | what opens over the page |
| `button`, `input` | every button and text field |

`thread-row`, `agent-card`, `chat` and `tool-call` also carry `data-status`, so a theme can show a working thread its own
way.

`url()` takes a file in the theme's folder by its name. Draw what moves on `art` with `::before` and `::after`: the
veils cover it too, and it never blocks a click. What should stay beside the text, like a moon, goes on `chat` instead,
with `z-index: -1` and a place measured from the middle, like `left: calc(50% - 450px)`.

## Scenes

A scene is a script that draws on a canvas, in 2D or WebGL, behind the app. It calls `scene()` once with a function that
gets the canvas and returns what it wants to hear about. Every part is optional.

```js
scene(({ canvas, files, mode, layer, still, move }) => {
  const g = canvas.getContext('2d')
  let cards = []
  return {
    frame(now, dt) {},
    surfaces(list) { cards = list },
  }
})
```

| It gets | What it is |
| --- | --- |
| `canvas`, `width`, `height`, `ratio` | the canvas, the window's size, and canvas pixels for each of its pixels |
| `mode` | `light` or `dark` |
| `layer` | `back`, or `front` for the second copy that `"front": true` starts in front of the app |
| `files` | what `scene.files` names: pictures as `ImageBitmap`, `js`, `glsl` and `json` as text, the rest as `ArrayBuffer` |
| `still` | `true` when the system asks for reduced motion; the scene is then drawn only when something changes |
| `move(id, { x, y, tilt, glow })` | sets `--scene-x`, `--scene-y`, `--scene-tilt` and `--scene-glow` on a surface, for `theme.css` to use |

| It returns | When it's called |
| --- | --- |
| `frame(now, dt)` | for each picture, with the time and the time since the last one, in seconds |
| `resize({ width, height, ratio })`, `mode(mode)` | when the window or the mode changes |
| `pointer(x, y)`, `press(x, y)` | when the pointer moves or presses |
| `working(count)` | when the number of working threads changes |
| `surfaces(list)` | when the app's parts move or change size, in the same frame, with each one's `id`, `kind`, `box` as `[x, y, width, height]`, corner radius `round`, and `within`, the box of the scrolling area it's in |
| `composer(box)` | the same, for the composer alone |
| `event(name, box)` | on `typed`, `sent`, `reply`, `step`, `done`, `failed` and `waiting`, with the box of what caused it when there is one |
| `calm()` | before each picture; return `true` to be drawn 30 times a second instead of 60 |

When the browser drops a scene's drawing, as it does when the graphics driver resets, or a scene throws, the app starts it
again from the beginning, up to four times in a row with longer waits between. After that it goes on without the scene.

A surface's `kind` is its `data-ui`, or `request` for an approval. Both layers share one clock, so what `now` moves
lines up between them. A scene is drawn 15 times a second while the window isn't in use, not at all while its tab is
hidden, and at a lower resolution when it can't keep up.

## What a theme can't do

- Its CSS applies to the app but not to requests, sign-in or setup, and it loads only the theme's own files.
- Its scene runs in a worker inside a sandboxed frame. It can't reach the page, the hub or the network, and knows only
  what the tables above list.
- The front layer never draws over a request, a menu, a dialog or the side panel.
- What opens over the page, and the composer, is solid whatever the theme's colours say.
- When a theme hides or covers a request, Corra takes it off, at the latest when you answer.

These keep a careless theme harmless. They don't make a hostile one safe, so point `CORRA_THEMES` only at a shelf you
trust.

## Add a picture

Use a picture only when its licence allows it, and name its source in `credits`.