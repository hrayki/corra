import { Show } from 'solid-js'
import { paired, providerLabel } from '../lib/catalog'
import { clock } from '../lib/format'
import { machineLook } from '../lib/machines'
import { toneText } from '../lib/status'
import type { ThreadFacts } from '../lib/threadFacts'
import { ProviderIcon } from './icons'

export function Machine(props: { facts: ThreadFacts }) {
  return (
    <Show when={props.facts.machine()} fallback={<span class="truncate text-mute">No machine yet</span>}>
      {(m) => (
        <span
          class="flex min-w-0 items-center gap-1.5"
          title={m().ephemeral && m().expires_at ? `${m().name} · temporary machine until ${clock(m().expires_at!)}` : m().name}
        >
          <ProviderIcon provider={m().provider} mono size={14} class="shrink-0" />
          <Show when={machineLook(m()).tone === 'ok'}>
            <span class="truncate">{m().ephemeral ? 'Temporary' : paired(m().provider) ? m().name : providerLabel(m().provider)}</span>
            <span class="text-faint">·</span>
          </Show>
          <span class={`shrink-0 ${toneText[machineLook(m()).tone]}`}>{machineLook(m()).word}</span>
        </span>
      )}
    </Show>
  )
}
