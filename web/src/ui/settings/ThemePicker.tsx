import { For, Show, onMount } from 'solid-js'
import { Setting } from '../kit'
import { Btn, Segmented } from '../controls'
import { themeFile } from '../../themes'
import {
  choice,
  chosen,
  fetching,
  mode,
  putOn,
  refreshShelf,
  setChoice,
  shelfState,
  theme,
  themeDetail,
  themes,
  themeSwatch,
  type Theme,
  type ThemeChoice,
} from '../../lib/theme'

const MODES: { value: ThemeChoice; label: string }[] = [
  { value: 'auto', label: 'Auto' },
  { value: 'light', label: 'Light' },
  { value: 'dark', label: 'Dark' },
]

export function ThemePicker() {
  const buttons = new Map<string, HTMLButtonElement>()
  onMount(() => void refreshShelf())
  const move = (step: number) => {
    const list = themes()
    if (!list.length) return
    const at = list.findIndex((t) => t.id === chosen())
    const next = list[(at + step + list.length) % list.length]
    putOn(next)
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
        <Show when={theme().credits?.[mode()]}>{(credit) => <p class="mt-3 text-[12px] text-faint">{credit()}</p>}</Show>
        <Show when={shelfState() === 'failed'}>
          <div class="mt-3 flex items-center gap-3 text-[13px] text-mute">
            Couldn't load the other themes.
            <Btn small onClick={() => void refreshShelf()}>
              Try again
            </Btn>
          </div>
        </Show>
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
  const on = () => chosen() === props.theme.id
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
      onClick={() => putOn(props.theme)}
    >
      <div
        data-swatch={props.theme.id}
        class="rounded-lg p-0.5 ring-1 transition-shadow"
        classList={{ 'ring-line group-hover:ring-faint': !on(), 'ring-2 ring-accent': on(), pulse: fetching() === props.theme.id }}
      >
        <div
          data-swatch-bg
          class="flex h-[4.5rem] overflow-hidden rounded-md bg-cover"
          style={{
            'background-color': colours().bg,
            'background-image': colours().art && `url(${themeFile(props.theme, colours().art!)})`,
          }}
        >
          <div
            data-swatch-panel
            class="flex w-[34%] flex-col gap-1.5 p-2"
            style={{
              background: `rgb(from ${colours().panel} r g b / ${colours().art ? 0.78 : 1})`,
              'border-right': `1px solid ${colours().line}`,
            }}
          >
            <span data-swatch-ink class="h-1 w-4/5 rounded-full" style={{ background: colours().ink }} />
            <span data-swatch-mute class="h-1 w-3/5 rounded-full" style={{ background: colours().mute }} />
            <span data-swatch-faint class="h-1 w-2/3 rounded-full" style={{ background: colours().faint }} />
          </div>
          <div class="flex flex-1 items-end p-1.5">
            <span
              data-swatch-raised
              class="flex h-3.5 flex-1 items-center justify-end rounded px-1"
              style={{ background: colours().raised, border: `1px solid ${colours().line}` }}
            >
              <span data-swatch-accent class="size-1.5 rounded-full" style={{ background: colours().accent }} />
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
