import { createEffect, createSignal, on, onCleanup, onMount, Show } from 'solid-js'
import { init, Terminal, FitAddon } from 'ghostty-web'
import { b64bytes, listenTerm } from '../lib/connect'
import { call } from '../lib/transport'
import { look } from '../lib/theme'
import { prefs } from '../lib/prefs'
import { machineAway } from '../lib/machines'
import { WakeNotice } from './panel/WakeNotice'
import { errorText } from '../lib/action'

let ready: Promise<void> | undefined

const COLORS = ['black', 'red', 'green', 'yellow', 'blue', 'magenta', 'cyan', 'white']
const ANSI = [...COLORS, ...COLORS.map((c) => 'bright' + c[0].toUpperCase() + c.slice(1))]

export function TerminalPanel(props: { thread: string }) {
  let host!: HTMLDivElement
  const [status, setStatus] = createSignal<'starting' | 'open' | 'closed' | 'error'>('starting')
  const [error, setError] = createSignal('')
  let term: Terminal | undefined
  let id: string | undefined
  let stop: (() => void) | undefined
  let observer: ResizeObserver | undefined

  const start = async (fresh: boolean) => {
    setStatus('starting')
    setError('')
    ready ??= init()
    await ready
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
    term.open(host)
    fit.fit()
    const cols = term.cols
    const rows = term.rows
    try {
      id = fresh ? undefined : prefs.terminal(props.thread).get()
      if (id) {
        try {
          const r = await call({ op: 'term_attach', thread: props.thread, term: id })
          term.write(b64bytes(r.data))
          void call({ op: 'term_resize', thread: props.thread, term: id, cols, rows })
        } catch {
          id = undefined
        }
      }
      if (!id) {
        const r = await call({ op: 'term_open', thread: props.thread, cols, rows })
        id = r.term
        prefs.terminal(props.thread).set(id)
      }
    } catch (e) {
      setStatus('error')
      setError(errorText(e))
      return
    }
    const t = id
    stop?.()
    stop = listenTerm(t, {
      data: (b) => term?.write(b),
      exit: () => {
        setStatus('closed')
        prefs.terminal(props.thread).clear()
      },
    })
    term.onData((d: string) => void call({ op: 'term_input', thread: props.thread, term: t, data: d }))
    observer?.disconnect()
    observer = new ResizeObserver(() => {
      fit.fit()
      if (term) void call({ op: 'term_resize', thread: props.thread, term: t, cols: term.cols, rows: term.rows })
    })
    observer.observe(host)
    setStatus('open')
    term.focus()
  }

  const needsWake = () => machineAway(props.thread)

  onMount(() => {
    if (!needsWake()) void start(false)
  })
  createEffect(
    on(needsWake, (sleeping, prev) => {
      if (prev && !sleeping) void start(false)
    }),
  )
  createEffect(
    on(
      look,
      () => {
        if (status() === 'open') void start(false)
      },
      { defer: true },
    ),
  )
  onCleanup(() => {
    stop?.()
    observer?.disconnect()
    term?.dispose()
  })

  return (
    <div data-ui="terminal-panel" class="flex h-full flex-col">
      <WakeNotice thread={props.thread} />
      <Show when={!needsWake() && (status() === 'error' || status() === 'closed')}>
        <div class="flex items-center gap-3 border-b border-line px-3 py-2 text-[12px]">
          <span class={status() === 'error' ? 'text-bad' : 'text-mute'}>{status() === 'error' ? error() : 'The shell exited.'}</span>
          <button data-ui="button" class="h-7 rounded-lg border border-line px-2.5 hover:border-faint" onClick={() => void start(true)}>
            New shell
          </button>
        </div>
      </Show>
      <div ref={host} class="min-h-0 flex-1 overflow-hidden p-2" classList={{ hidden: needsWake() }} />
    </div>
  )
}
