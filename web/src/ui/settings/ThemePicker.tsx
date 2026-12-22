import { For, Show } from 'solid-js'
import { Setting } from '../kit'
import { Segmented } from '../controls'
import { choice, mode, pickTheme, setChoice, theme, themeDetail, themes, themeSwatch, type Theme, type ThemeChoice } from '../../lib/theme'

const MODES: { value: ThemeChoice; label: string }[] = [
  { value: 'auto', label: 'Auto' },
  { value: 'light', label: 'Light' },
  { value: 'dark', label: 'Dark' },
]

export function ThemePicker() {
  const buttons = new Map<string, HTMLButtonElement>()
  const move = (step: number) => {
    const list = themes()
    if (!list.length) return
    const at = list.findIndex((t) => t.id === theme().id)
    const next = list[(at + step + list.length) % list.length]
    pickTheme(next.id)
    buttons.get(next.id)?.focus()
  }
  const onKeyDown = (e: KeyboardEvent) => {
    const step = e.key === 'ArrowRight' || e.key === 'ArrowDown' ? 1 : e.key === 'ArrowLeft' || e.key === 'ArrowUp' ? -1 : 0
    if (!step) return
    e.preventDefault()
    move(step)
  }
  return (
    <>
      <div class="px-4 py-3">
        <div class="mb-3 text-[13.5px] font-medium">Theme</div>
        <div role="radiogroup" aria-label="Theme" onKeyDown={onKeyDown} class="grid grid-cols-[repeat(auto-fill,minmax(8.5rem,1fr))] gap-3">
          <For each={themes()}>{(t) => <Swatch theme={t} buttonRef={(el) => buttons.set(t.id, el)} />}</For>
        </div>
      </div>
      <Show when={theme().modes.length > 1}>
        <Setting name="Mode">
          <Segmented label="Mode" value={choice()} options={MODES} onChange={setChoice} />
        </Setting>
      </Show>
    </>
  )
}

function Swatch(props: { theme: Theme; buttonRef: (el: HTMLButtonElement) => void }) {
  const on = () => theme().id === props.theme.id
  const shown = () => (props.theme.modes.includes(mode()) ? mode() : props.theme.modes[0])
  const colours = () => themeSwatch(props.theme, shown())
  return (
    <button
      data-ui="button"
      ref={props.buttonRef}
      type="button"
      role="radio"
      aria-checked={on()}
      tabindex={on() ? 0 : -1}
      class="group min-w-0 text-left"
      onClick={() => pickTheme(props.theme.id)}
    >
      <div
        class="rounded-lg p-0.5 ring-1 transition-shadow"
        classList={{ 'ring-line group-hover:ring-faint': !on(), 'ring-2 ring-accent': on() }}
      >
        <div data-swatch={props.theme.id} class="flex h-[4.5rem] overflow-hidden rounded-md">
          <div
            data-swatch-panel
            class="flex w-[34%] flex-col gap-1.5 p-2"
            style={{ background: colours().panel, 'border-right': `1px solid ${colours().line}` }}
          >
            <span class="h-1 w-4/5 rounded-full" style={{ background: colours().ink, opacity: 0.55 }} />
            <span data-swatch-faint class="h-1 w-3/5 rounded-full" style={{ background: colours().faint }} />
            <span class="h-1 w-2/3 rounded-full" style={{ background: colours().faint }} />
          </div>
          <div data-swatch-bg class="flex flex-1 flex-col gap-1.5 p-2" style={{ background: colours().bg }}>
            <span data-swatch-ink class="h-1 w-11/12 rounded-full" style={{ background: colours().ink }} />
            <span data-swatch-mute class="h-1 w-3/4 rounded-full" style={{ background: colours().mute }} />
            <span class="mt-auto flex items-center gap-1">
              <span data-swatch-accent class="h-2.5 w-7 rounded-full" style={{ background: colours().accent }} />
              <span
                data-swatch-raised
                class="h-2.5 flex-1 rounded-full"
                style={{ background: colours().raised, border: `1px solid ${colours().line}` }}
              />
            </span>
          </div>
        </div>
      </div>
      <div class="mt-1.5 truncate px-0.5 text-[12.5px]" classList={{ 'font-medium text-ink': on(), 'text-mute': !on() }}>
        {props.theme.name}
        <Show when={themeDetail(props.theme)}>{(d) => <span class="text-faint"> · {d()}</span>}</Show>
      </div>
    </button>
  )
}
