import { For, Show, createMemo, createSignal, onCleanup, onMount } from 'solid-js'
import ChevronDown from 'lucide-solid/icons/chevron-down'
import Lock from '~glyph/lock-simple'
import Search from '~glyph/magnifying-glass'
import { createKept } from '../lib/kept'
import { call } from '../lib/transport'
import { closes } from '../lib/nav'
import { ago } from '../lib/format'
import { errorText } from '../lib/action'
import { takesFocus } from './controls'
import { Told } from './Told'

export function RepoPicker(props: {
  value?: string
  placeholder?: string
  exclude?: string[]
  compact?: boolean
  onPick: (repo: string) => void
}) {
  const [open, setOpen] = createSignal(false)
  const [q, setQ] = createSignal('')
  let box!: HTMLDivElement
  let button!: HTMLButtonElement
  const listed = createKept(
    'repos',
    () => open() && {},
    () => call({ op: 'list_repos' }),
    { rows: 'full_name' },
  )
  const repos = listed.value
  const error = () => (listed.error() ? errorText(listed.error()) : '')
  const typed = () => {
    const t = q()
      .trim()
      .replace(/^https:\/\/github\.com\//, '')
      .replace(/\.git$/, '')
    return /^[\w.-]+\/[\w.-]+$/.test(t) ? t : ''
  }
  const shown = createMemo(() => {
    const needle = q().trim().toLowerCase()
    return (repos() ?? [])
      .filter((r) => !props.exclude?.includes(r.full_name))
      .filter((r) => !needle || r.full_name.toLowerCase().includes(needle) || (r.description ?? '').toLowerCase().includes(needle))
      .slice(0, 100)
  })
  const close = () => {
    setOpen(false)
    if (button.isConnected) button.focus({ preventScroll: true })
  }
  const pick = (r: string) => {
    props.onPick(r)
    close()
    setQ('')
  }
  const onDoc = (e: PointerEvent) => {
    if (open() && !box.contains(e.target as Node)) setOpen(false)
  }
  closes(open, close)
  onMount(() => document.addEventListener('pointerdown', onDoc, true))
  onCleanup(() => document.removeEventListener('pointerdown', onDoc, true))
  return (
    <div ref={box} class={`relative ${props.compact ? 'w-56 max-w-full' : 'w-full sm:max-w-md'}`}>
      <button
        ref={button}
        data-ui="button"
        type="button"
        class="flex h-8 w-full items-center gap-2 rounded-lg border border-line bg-raised px-2.5 text-left text-[13px] hover:border-faint max-md:h-10"
        aria-expanded={open()}
        onClick={() => setOpen(!open())}
      >
        <span class="min-w-0 flex-1 truncate" classList={{ 'text-faint': !props.value, 'font-mono text-[12.5px]': !!props.value }}>
          {props.value || props.placeholder || 'Pick a repo'}
        </span>
        <ChevronDown size={14} class="shrink-0 text-faint" />
      </button>
      <Show when={open()}>
        <div
          data-ui="menu"
          class={`absolute top-full right-0 mt-1 z-30 overflow-hidden rounded-xl border border-line shadow-[var(--shadow)] ${props.compact ? 'w-80 max-w-[calc(100vw-2rem)]' : 'left-0'}`}
        >
          <label class="flex h-10 items-center gap-2 border-b border-line px-3 text-mute">
            <Search size={14} />
            <input
              data-ui="input"
              class="min-w-0 flex-1 bg-transparent text-[13.5px] text-ink placeholder:text-faint"
              aria-label="Find a repo"
              placeholder="Find a repo, or type owner/name"
              ref={takesFocus}
              value={q()}
              onInput={(e) => setQ(e.currentTarget.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter') {
                  const first = typed() || shown()[0]?.full_name
                  if (first) pick(first)
                }
              }}
            />
          </label>
          <div class="max-h-64 overflow-y-auto py-1">
            <Show when={error()}>
              <p class="px-3 py-2 text-[13px] text-bad">
                <Told text={error()} />
              </p>
            </Show>
            <Show when={repos() || error()} fallback={<p class="px-3 py-2 text-[13px] text-faint">Loading your repos…</p>}>
              <For each={shown()}>
                {(r) => (
                  <button
                    data-ui="button"
                    type="button"
                    class="flex w-full items-center gap-3 px-3 py-2 text-left hover:bg-ink/[0.04]"
                    onClick={() => pick(r.full_name)}
                  >
                    <span class="min-w-0 flex-1">
                      <span class="flex items-center gap-1.5 text-[13.5px]">
                        <span class="truncate">{r.full_name}</span>
                        <Show when={r.private}>
                          <Lock size={11} class="shrink-0 text-faint" />
                        </Show>
                      </span>
                      <Show when={r.description}>
                        <span class="block truncate text-[12px] text-mute">{r.description}</span>
                      </Show>
                    </span>
                    <span class="num shrink-0 text-[11.5px] text-faint">{r.pushed_at ? ago(Date.parse(r.pushed_at)) : ''}</span>
                  </button>
                )}
              </For>
              <Show when={typed() && !shown().some((r) => r.full_name.toLowerCase() === typed().toLowerCase())}>
                <button
                  data-ui="button"
                  type="button"
                  class="w-full px-3 py-2 text-left text-[13px] hover:bg-ink/[0.04]"
                  onClick={() => pick(typed())}
                >
                  Use <span class="font-mono text-[12.5px]">{typed()}</span>
                </button>
              </Show>
              <Show when={!shown().length && !typed() && repos()}>
                <p class="px-3 py-2 text-[13px] text-faint">No repos match.</p>
              </Show>
            </Show>
          </div>
        </div>
      </Show>
    </div>
  )
}
