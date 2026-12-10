import { Show } from 'solid-js'
import { call } from '../../lib/transport'
import { state } from '../../lib/state'
import { providerOf } from '../../lib/catalog'
import { projectOf, threadMachine } from '../../lib/machines'
import type { MachineStatus } from '../../proto/MachineStatus'
import { Btn } from '../controls'
import { useAction } from '../../lib/action'

const AWAY: Partial<Record<MachineStatus, string>> = {
  offline: 'This project’s machine isn’t answering.',
  creating: 'This project’s machine is starting.',
  failed: 'This project’s machine failed to start.',
  destroying: 'This project’s machine is being removed.',
}

export function WakeNotice(props: { thread: string; compact?: boolean }) {
  const waking = useAction()
  const p = () => projectOf(props.thread)
  const m = () => threadMachine(props.thread)
  const makes = () => !!providerOf(p()?.provider)?.creates_machines
  const stage = () => (p() ? state.projectStatus[p()!.id]?.stage : undefined)
  const needsWake = () => !!p() && makes() && m()?.status !== 'connected'
  const offline = () => !!p() && !makes() && m()?.status !== 'connected'
  const box = () =>
    props.compact
      ? 'flex items-center gap-2 border-b border-line bg-panel px-3 py-2 text-[12px]'
      : 'm-4 rounded-xl border border-line bg-panel p-4 text-[13px]'
  const wake = () => {
    const proj = p()
    if (proj) void waking.run(() => call({ op: 'wake_project', project: proj.id }))
  }
  return (
    <>
      <Show when={offline()}>
        <div class={box()}>
          <span class="min-w-0 flex-1 text-mute">{m()?.name ?? 'This thread’s computer'} is offline.</span>
        </div>
      </Show>
      <Show when={needsWake()}>
        <div class={box()}>
          <div class="min-w-0 flex-1">
            <Show
              when={stage() || waking.busy()}
              fallback={
                <span class="text-mute">
                  {m() ? (AWAY[m()!.status] ?? 'This project’s machine is asleep.') : 'This project doesn’t have a running machine yet.'}
                </span>
              }
            >
              <span class="inline-flex items-center gap-2 text-ink">
                <span class="size-2 shrink-0 rounded-full bg-accent pulse" />
                {stage() ?? 'Waking machine…'}
              </span>
            </Show>
            <Show when={waking.error()}>
              <div class="mt-1 text-[12px] text-bad">{waking.error()}</div>
            </Show>
          </div>
          <Show when={!stage() && !waking.busy()}>
            <Btn kind="primary" onClick={wake}>
              Wake machine
            </Btn>
          </Show>
        </div>
      </Show>
    </>
  )
}
