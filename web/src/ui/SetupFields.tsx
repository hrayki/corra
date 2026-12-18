import { For, Show, createEffect, createSignal } from 'solid-js'
import X from 'lucide-solid/icons/x'
import { Btn } from './controls'

export const SETUP_HINTS = {
  rules: 'What every agent in this project reads first, in its system prompt.',
  tools: "Installed with mise, like node@22, go@latest or npm:prettier. A repo's own mise.toml is installed too.",
  packages: 'Installed with apt, like ffmpeg or sqlite3.',
  script: 'Runs with bash in the project folder after the tools and packages, and again whenever it changes.',
}

export function NamesInput(props: {
  names: string[]
  label: string
  placeholder: string
  disabled?: boolean
  onChange: (names: string[]) => void
}) {
  const [draft, setDraft] = createSignal('')
  const add = () => {
    const more = draft()
      .split(/[\s,]+/)
      .map((n) => n.trim())
      .filter((n) => n && !props.names.includes(n))
    setDraft('')
    if (more.length) props.onChange([...props.names, ...new Set(more)])
  }
  return (
    <div class="flex min-h-9 flex-wrap items-center gap-1.5 rounded-lg border border-line bg-raised px-1.5 py-1 focus-within:border-faint">
      <For each={props.names}>
        {(n) => (
          <span class="inline-flex h-7 max-w-full items-center gap-1 rounded-md bg-ink/[0.05] pr-1 pl-2 font-mono text-[12px]">
            <span class="min-w-0 truncate">{n}</span>
            <button
              data-ui="button"
              type="button"
              aria-label={`Remove ${n}`}
              disabled={props.disabled}
              class="flex size-5 shrink-0 items-center justify-center rounded-sm text-faint hover:text-ink"
              onClick={() => props.onChange(props.names.filter((x) => x !== n))}
            >
              <X size={12} />
            </button>
          </span>
        )}
      </For>
      <input
        data-ui="input"
        aria-label={props.label}
        class="h-7 min-w-32 flex-1 bg-transparent px-1 font-mono text-[12.5px] placeholder:font-sans placeholder:text-faint"
        placeholder={props.names.length ? 'Add more' : props.placeholder}
        spellcheck={false}
        autocapitalize="off"
        disabled={props.disabled}
        value={draft()}
        onInput={(e) => setDraft(e.currentTarget.value)}
        onKeyDown={(e) => {
          if (e.key === 'Enter' || e.key === ',') {
            e.preventDefault()
            add()
          } else if (e.key === 'Backspace' && !draft() && props.names.length) {
            props.onChange(props.names.slice(0, -1))
          }
        }}
        onBlur={add}
      />
    </div>
  )
}

export function TextBox(props: {
  value: string
  label: string
  placeholder: string
  rows?: number
  mono?: boolean
  code?: boolean
  busy?: boolean
  onInput?: (text: string) => void
  onSave?: (text: string) => Promise<boolean>
}) {
  const [draft, setDraft] = createSignal(props.value)
  const [editing, setEditing] = createSignal(false)
  createEffect(() => {
    const v = props.value
    if (!editing()) setDraft(v)
  })
  const dirty = () => !!props.onSave && draft() !== props.value
  const save = async () => {
    if (await props.onSave?.(draft())) setEditing(false)
  }
  return (
    <div>
      <textarea
        data-ui="input"
        aria-label={props.label}
        rows={props.rows ?? 4}
        wrap={props.code ? 'off' : 'soft'}
        spellcheck={!props.mono}
        class="block w-full resize-y rounded-lg border border-line bg-raised px-2.5 py-2 text-[13px] leading-relaxed placeholder:font-sans placeholder:text-faint focus:border-faint"
        classList={{ 'font-mono text-[12.5px]': props.mono }}
        placeholder={props.placeholder}
        value={draft()}
        onInput={(e) => {
          setEditing(true)
          setDraft(e.currentTarget.value)
          props.onInput?.(e.currentTarget.value)
        }}
      />
      <Show when={dirty()}>
        <div class="mt-2 flex items-center gap-2">
          <Btn small kind="primary" disabled={props.busy} onClick={() => void save()}>
            Save
          </Btn>
          <Btn
            small
            kind="ghost"
            disabled={props.busy}
            onClick={() => {
              setDraft(props.value)
              setEditing(false)
            }}
          >
            Discard
          </Btn>
        </div>
      </Show>
    </div>
  )
}
