import { Show, createEffect, createSignal, on, untrack } from 'solid-js'
import { Btn } from './controls'

export const SETUP_HINTS = {
  rules: 'What every agent in this project reads first, in its system prompt.',
  script:
    'Bash, run in the project folder on every new machine and again when it changes. It stops at the first command that fails. For a repo with a mise.toml, run mise install here. Agents here can change it.',
}

const unsavedText = new Map<string, string>()

export function moveUnsaved(from: string, to: string) {
  const text = unsavedText.get(from)
  if (text === undefined || from === to) return
  unsavedText.delete(from)
  unsavedText.set(to, text)
}

export const hasUnsaved = (scope: string) => unsavedText.has(scope)

export function TextBox(props: {
  value: string
  label: string
  placeholder: string
  rows?: number
  mono?: boolean
  code?: boolean
  busy?: boolean
  scope?: string
  onInput?: (text: string) => void
  onSave?: (text: string) => Promise<boolean>
}) {
  const [draft, setDraft] = createSignal(props.scope ? (unsavedText.get(props.scope) ?? props.value) : props.value)
  const remember = (scope: string | undefined, text: string, saved: string) => {
    if (!scope) return
    if (text !== saved) unsavedText.set(scope, text)
    else unsavedText.delete(scope)
  }
  createEffect(
    on(
      () => [props.scope, props.value] as const,
      ([scope, value], prev) => {
        if (!prev) {
          if (scope && unsavedText.get(scope) === value) unsavedText.delete(scope)
          return
        }
        const [oldScope, oldValue] = prev
        if (scope !== oldScope) {
          if (oldScope) remember(oldScope, untrack(draft), oldValue)
          const stored = scope ? unsavedText.get(scope) : undefined
          if (scope && stored !== undefined && stored !== value) setDraft(stored)
          else {
            remember(scope, value, value)
            setDraft(value)
          }
          return
        }
        if (untrack(draft) === oldValue) setDraft(value)
        if (scope && untrack(draft) === value) unsavedText.delete(scope)
      },
    ),
  )
  const dirty = () => !!props.onSave && draft() !== props.value
  const save = async () => {
    if (!props.onSave) return
    const text = draft()
    const scope = props.scope
    if (!(await props.onSave(text))) return
    if (draft() === text) {
      if (scope && props.scope === scope && props.value === text) unsavedText.delete(scope)
    } else if (scope && props.scope === scope) {
      remember(scope, draft(), props.value)
    }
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
          const text = e.currentTarget.value
          setDraft(text)
          remember(props.scope, text, props.value)
          props.onInput?.(text)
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
              if (props.scope) unsavedText.delete(props.scope)
            }}
          >
            Discard
          </Btn>
        </div>
      </Show>
    </div>
  )
}
