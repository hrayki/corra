import { Show, createSignal } from 'solid-js'
import { SignInCode } from './SignInCode'
import { Btn, inputClass } from './controls'

export function SignInForm(props: {
  title: string
  note: string
  url: string
  code?: string
  expires?: number
  disabled?: boolean
  onSend: (code: string) => Promise<unknown>
  onCancel: () => void
}) {
  const [code, setCode] = createSignal('')
  const [busy, setBusy] = createSignal(false)
  const send = async () => {
    if (!code().trim() || busy()) return
    setBusy(true)
    await props.onSend(code().trim())
    setBusy(false)
  }
  return (
    <form
      onSubmit={(e) => {
        e.preventDefault()
        void send()
      }}
    >
      <div class="text-[14px] font-medium">{props.title}</div>
      <Show
        when={!props.code}
        fallback={
          <SignInCode
            class="mt-1.5"
            code={props.code ?? ''}
            url={props.url}
            expires={props.expires ?? 0}
            note="and it finishes on its own."
          />
        }
      >
        <p class="mt-1 text-[13px] text-mute">Sign in on that page, then paste the code it shows you, or the address it lands on.</p>
        <div class="mt-3 flex flex-wrap items-center gap-2">
          <a
            href={props.url}
            target="_blank"
            rel="noopener noreferrer"
            class="inline-flex h-8 items-center rounded-lg border border-line bg-raised px-3 text-[13px] font-medium hover:border-faint"
          >
            Open the sign-in page
          </a>
        </div>
        <input
          data-ui="input"
          class={`${inputClass} mt-3 w-full font-mono`}
          autocomplete="off"
          spellcheck={false}
          aria-label="Sign-in code"
          placeholder="Paste the code here"
          value={code()}
          onInput={(e) => setCode(e.currentTarget.value)}
        />
        <p class="mt-2 text-[12.5px] text-faint">{props.note}</p>
      </Show>
      <div class="mt-3 flex gap-2">
        <Show when={!props.code}>
          <Btn kind="primary" type="submit" disabled={!code().trim() || busy() || props.disabled}>
            {busy() ? 'Signing in…' : 'Sign in'}
          </Btn>
        </Show>
        <Btn free kind="ghost" disabled={busy() || props.disabled} onClick={props.onCancel}>
          Cancel
        </Btn>
      </div>
    </form>
  )
}
