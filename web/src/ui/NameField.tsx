import { Show, createEffect, createSignal, on } from 'solid-js'
import { useAction } from '../lib/action'
import { inputClass } from './controls'

export function NameField(props: { label: string; name: string; save: (name: string) => Promise<unknown> }) {
  const [typed, setTyped] = createSignal(props.name)
  const { run, error, clear } = useAction()
  createEffect(on(() => props.name, setTyped, { defer: true }))
  const keep = () => {
    const next = typed().trim()
    if (next && next !== props.name) {
      return void run(async () => {
        const kept = await props.save(next)
        setTyped(typeof kept === 'string' ? kept : next)
      })
    }
    clear()
    setTyped(props.name)
  }
  return (
    <span class="flex max-w-full min-w-0 flex-col items-end gap-1">
      <input
        data-ui="input"
        class={`${inputClass} w-56 max-w-full max-md:h-10`}
        aria-label={props.label}
        maxLength={60}
        spellcheck={false}
        autocapitalize="off"
        value={typed()}
        onInput={(e) => setTyped(e.currentTarget.value)}
        onBlur={keep}
        onKeyDown={(e) => e.key === 'Enter' && e.currentTarget.blur()}
      />
      <Show when={error()}>
        <span role="alert" class="max-w-56 text-right text-[12.5px] text-bad">
          {error()}
        </span>
      </Show>
    </span>
  )
}
