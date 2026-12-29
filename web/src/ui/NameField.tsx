import { createEffect, createSignal, on } from 'solid-js'
import { inputClass } from './controls'

export function NameField(props: { label: string; name: string; maxLength: number; save: (name: string) => Promise<boolean> }) {
  const [typed, setTyped] = createSignal(props.name)
  createEffect(on(() => props.name, setTyped, { defer: true }))
  const keep = async () => {
    const next = typed().trim()
    if (next === props.name) return
    if (!next || !(await props.save(next))) setTyped(props.name)
  }
  return (
    <input
      data-ui="input"
      class={`${inputClass} w-56 max-w-full max-md:h-10`}
      aria-label={props.label}
      maxLength={props.maxLength}
      spellcheck={false}
      autocapitalize="off"
      value={typed()}
      onInput={(e) => setTyped(e.currentTarget.value)}
      onBlur={() => void keep()}
      onKeyDown={(e) => e.key === 'Enter' && e.currentTarget.blur()}
    />
  )
}
