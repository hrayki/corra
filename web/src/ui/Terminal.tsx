import { createEffect, createMemo, createSignal, on, onCleanup, Show } from 'solid-js'
import { init, Terminal, FitAddon } from 'ghostty-web'
import { b64bytes, listenTerm } from '../lib/connect'
import { call } from '../lib/transport'
import { look } from '../lib/theme'
import { state } from '../lib/state'
import { machineAway } from '../lib/machines'
import { WakeNotice } from './panel/WakeNotice'
import { errorText } from '../lib/action'
import { desktop } from '../lib/bridge'
import { copyText } from '../lib/clipboard'
import type { MenuItem } from './menus'
import { offers } from './rightclick'

let ready: Promise<void> | undefined

const COLORS = ['black', 'red', 'green', 'yellow', 'blue', 'magenta', 'cyan', 'white']
const ANSI = [...COLORS, ...COLORS.map((c) => 'bright' + c[0].toUpperCase() + c.slice(1))]

const inPanel = () => !!document.activeElement?.closest('[data-ui="side-panel"]')

export function TerminalPanel(props: { thread: string }) {
  let host!: HTMLDivElement
  const [status, setStatus] = createSignal<'starting' | 'open' | 'closed' | 'error'>('starting')
  const [error, setError] = createSignal('')
  let term: Terminal | undefined
  let id: string | undefined
  let stop: (() => void) | undefined
  let observer: ResizeObserver | undefined
  let latest = 0

  const start = async (known?: string) => {
    const run = ++latest
    const stale = () => run !== latest
    const wanted = inPanel()
    setStatus('starting')
    setError('')
    ready ??= init()
    try {
      await ready
    } catch (e) {
      ready = undefined
      if (stale()) return
      setStatus('error')
      setError(errorText(e))
      return
    }
    if (stale()) return
    term?.dispose()
    host.replaceChildren()
    const css = getComputedStyle(document.documentElement)
    const v = (n: string) => css.getPropertyValue(n).trim()
    const probe = document.createElement('span')
    document.body.append(probe)
    const hex = (color: string) => {
      probe.style.color = color
      const c = getComputedStyle(probe).color
      const m = c.match(/[\d.]+/g) ?? ['0', '0', '0']
      const k = c.startsWith('color(') ? 255 : 1
      return (
        '#' +
        m
          .slice(0, 3)
          .map((x) =>
            Math.round(Number(x) * k)
              .toString(16)
              .padStart(2, '0'),
          )
          .join('')
      )
    }
    const theme: Record<string, string> = {
      background: hex(v('--bg')),
      foreground: hex(v('--ink')),
      cursor: hex(v('--accent')),
      selectionBackground: hex(v('--line')),
    }
    ANSI.forEach((name, i) => {
      const c = v(`--ansi-${i}`)
      if (c) theme[name] = hex(c)
    })
    probe.remove()
    term = new Terminal({
      fontSize: 13,
      fontFamily: v('--font-mono'),
      theme,
    } as never)
    const fit = new FitAddon()
    term.loadAddon(fit)
    term.focus = () => {}
    term.open(host)
    fit.fit()
    const cols = term.cols
    const rows = term.rows
    try {
      const t = known ?? (await call({ op: 'term_open', thread: props.thread, cols, rows })).term
      const screen = await call({ op: 'term_attach', thread: props.thread, term: t })
      if (stale()) return
      id = t
      if (screen.data) term.write(b64bytes(screen.data))
      void call({ op: 'term_resize', thread: props.thread, term: t, cols, rows })
    } catch (e) {
      if (stale()) return
      id = undefined
      setStatus(known ? 'closed' : 'error')
      setError(errorText(e))
      return
    }
    const t = id
    stop?.()
    stop = listenTerm(t, {
      data: (b) => term?.write(b),
      exit: () => {
        id = undefined
        setStatus('closed')
      },
    })
    term.onData((d: string) => void call({ op: 'term_input', thread: props.thread, term: t, data: d }))
    observer?.disconnect()
    observer = new ResizeObserver(() => {
      if (!reachable()) return
      fit.fit()
      if (term) void call({ op: 'term_resize', thread: props.thread, term: t, cols: term.cols, rows: term.rows })
    })
    observer.observe(host)
    setStatus('open')
    if (wanted && (inPanel() || document.activeElement === document.body)) host.focus()
  }

  const items = (): MenuItem[] => {
    const text = term?.getSelection() ?? ''
    return [
      { label: 'Copy', disabled: !text, onSelect: () => void copyText(text) },
      {
        label: 'Paste',
        onSelect: () => {
          host.focus()
          void desktop()?.windows.edit({ kind: 'paste' })
        },
      },
    ]
  }

  const needsWake = () => machineAway(props.thread)
  const reachable = createMemo(() => state.conn === 'open' && !needsWake())

  createEffect(
    on(reachable, (yes) => {
      if (yes && status() !== 'closed') void start(id)
    }),
  )
  createEffect(
    on(
      look,
      () => {
        if (status() === 'open') void start(id)
      },
      { defer: true },
    ),
  )
  onCleanup(() => {
    latest++
    stop?.()
    observer?.disconnect()
    term?.dispose()
  })

  return (
    <div data-ui="terminal-panel" class="relative flex h-full flex-col">
      <WakeNotice thread={props.thread} />
      <Show when={!needsWake() && (status() === 'error' || status() === 'closed')}>
        <div class="flex items-center gap-3 border-b border-line px-3 py-2 text-[12px]">
          <span class={status() === 'error' ? 'text-bad' : 'text-mute'}>{status() === 'error' ? error() : 'Terminal closed'}</span>
          <button data-ui="button" class="h-7 rounded-lg border border-line px-2.5 hover:border-faint" onClick={() => void start()}>
            New terminal
          </button>
        </div>
      </Show>
      <Show when={!needsWake() && status() === 'starting'}>
        <p class="appear-late absolute p-3 text-[12.5px] text-mute">Opening the terminal</p>
      </Show>
      <div
        ref={(el) => {
          host = el
          offers(el, () => (status() === 'open' ? items() : []))
        }}
        class="min-h-0 flex-1 overflow-hidden p-2"
        classList={{ hidden: needsWake() }}
      />
    </div>
  )
}
