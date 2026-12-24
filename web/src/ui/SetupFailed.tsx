import { Show, createSignal } from 'solid-js'
import X from 'lucide-solid/icons/x'
import { call } from '../lib/transport'
import { errorText } from '../lib/action'
import { state } from '../lib/state'
import type { SetupLog } from '../proto/SetupLog'

export function SetupFailed(props: { project: string; failure: SetupLog; onError: (message: string) => void }) {
  const [open, setOpen] = createSignal(false)
  const dismiss = () =>
    call({ op: 'dismiss_setup_failure', project: props.project, machine: props.failure.machine }).catch((e) => props.onError(errorText(e)))
  return (
    <div role="status" class="border-b border-line bg-warn/10 text-[12.5px] text-warn">
      <div class="flex items-center gap-1 py-0.5 pr-2 pl-5">
        <span class="min-w-0 flex-1 py-1">
          Setup failed on {state.machines[props.failure.machine]?.name ?? 'this machine'}. Some tools or repos may be missing.
        </span>
        <button
          data-ui="button"
          class="h-7 shrink-0 rounded-md px-2 font-medium hover:bg-warn/15 max-md:h-11"
          aria-expanded={open()}
          onClick={() => setOpen(!open())}
        >
          {open() ? 'Hide log' : 'Show log'}
        </button>
        <button
          data-ui="button"
          class="flex size-7 shrink-0 items-center justify-center rounded-md hover:bg-warn/15 max-md:size-11"
          aria-label="Dismiss"
          title="Dismiss"
          onClick={() => void dismiss()}
        >
          <X size={15} />
        </button>
      </div>
      <Show when={open()}>
        <pre class="mx-5 mb-2.5 max-h-56 overflow-auto rounded-lg border border-line bg-raised px-3 py-2 font-mono text-[11.5px] leading-relaxed whitespace-pre-wrap wrap-anywhere text-mute">
          {props.failure.log.trim() || 'No output recorded.'}
        </pre>
      </Show>
    </div>
  )
}
