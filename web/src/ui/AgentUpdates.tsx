import { For, Show, createMemo, createSignal } from 'solid-js'
import { errorText } from '../lib/action'
import { waitText, type AgentChange } from '../lib/agentupdates'
import { state } from '../lib/state'
import { call } from '../lib/transport'
import { Btn } from './controls'
import { AgentIcon } from './icons'

const [asked, setAsked] = createSignal<string[]>([])

export const updatingAgent = (c: AgentChange) => c.state === 'updating' || asked().includes(c.key)

export async function updateAgent(c: AgentChange) {
  setAsked([...asked(), c.key])
  try {
    await call({ op: 'update_agent', machine: c.machine, agent: c.agent })
  } finally {
    setAsked(asked().filter((k) => k !== c.key))
  }
}

export const titleOf = (thread: string) => state.threads[thread]?.title

export function changeText(c: AgentChange): string {
  if (c.state === 'waiting') return waitText(c.step, titleOf) || 'Updating its runner first…'
  if (updatingAgent(c)) return c.from ? `Updating from ${c.from}…` : 'Installing…'
  if (c.state === 'failed') return c.error ?? 'It didn’t update'
  if (c.state === 'away') return c.alone ? `${c.from}, updates when it wakes` : `${c.from}, offline`
  return c.alone ? `${c.from}, updates by itself soon` : `${c.from}, installed outside Corra`
}

export function UpdateAgentButton(props: { change: AgentChange; onError: (message: string) => void }) {
  return (
    <Show when={(props.change.state === 'ready' || props.change.state === 'failed') && !updatingAgent(props.change)}>
      <Btn small class="max-md:h-10" onClick={() => void updateAgent(props.change).catch((e) => props.onError(errorText(e)))}>
        {props.change.state === 'failed' ? 'Try again' : 'Update'}
      </Btn>
    </Show>
  )
}

export function AgentUpdates(props: { changes: AgentChange[]; onError: (message: string) => void }) {
  const kinds = createMemo(() => {
    const kinds = [...new Set(props.changes.filter((c) => c.state !== 'away').map((c) => c.agent))]
    return kinds.map((kind) => props.changes.filter((c) => c.agent === kind))
  })
  return (
    <div class="space-y-3.5">
      <For each={kinds()}>
        {(cs) => {
          const away = cs.filter((c) => c.state === 'away' && c.alone).length
          return (
            <div>
              <div class="flex items-center gap-1.5 text-[13.5px] font-semibold">
                <AgentIcon agent={cs[0].agent} size={14} />
                {cs[0].name} <span class="num">{cs[0].to}</span>
              </div>
              <For each={cs.filter((c) => c.state !== 'away')}>
                {(c) => (
                  <div class="mt-1.5 flex min-h-8 items-center gap-3">
                    <div class="min-w-0 flex-1">
                      <div class="truncate text-[13px]">{c.on}</div>
                      <div
                        class="text-[12px] break-words"
                        classList={{ 'text-bad': c.state === 'failed', 'text-mute': c.state !== 'failed' }}
                      >
                        {changeText(c)}
                      </div>
                    </div>
                    <UpdateAgentButton change={c} onError={props.onError} />
                  </div>
                )}
              </For>
              <Show when={away}>
                <p class="mt-1.5 text-[12px] text-faint">
                  {away === 1 ? '1 machine gets it when it wakes.' : `${away} machines get it when they wake.`}
                </p>
              </Show>
            </div>
          )
        }}
      </For>
    </div>
  )
}
