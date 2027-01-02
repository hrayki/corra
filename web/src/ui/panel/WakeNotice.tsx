import { Show } from 'solid-js'
import { call } from '../../lib/transport'
import { state } from '../../lib/state'
import { providerOf } from '../../lib/catalog'
import { projectOf, threadMachine } from '../../lib/machines'
import { isManager } from '../../lib/managers'
import type { Machine } from '../../proto/Machine'
import type { MachineStatus } from '../../proto/MachineStatus'
import type { Project } from '../../proto/Project'
import { Btn } from '../controls'
import { useAction } from '../../lib/action'

const AWAY: Partial<Record<MachineStatus, string>> = {
  offline: 'isn’t answering.',
  creating: 'is starting.',
  failed: 'failed to start.',
  destroying: 'is being removed.',
}

export const NOT_KEPT = 'Shows once the machine is back.'

export function WakeNotice(props: { thread: string; compact?: boolean }) {
  return (
    <MachineNotice
      project={projectOf(props.thread)}
      machine={threadMachine(props.thread)}
      name={
        threadMachine(props.thread)?.ephemeral
          ? 'This thread’s machine'
          : isManager(state.threads[props.thread])
            ? 'This manager’s machine'
            : 'This project’s machine'
      }
      box={
        props.compact
          ? 'flex items-center gap-2 border-b border-line bg-panel px-3 py-2 text-[12px]'
          : 'm-4 flex flex-wrap items-center gap-3 rounded-xl border border-line bg-panel p-4 text-[13px]'
      }
    />
  )
}

export function MachineNotice(props: { project?: Project; machine?: Machine; name: string; box: string }) {
  const waking = useAction()
  const p = () => props.project
  const m = () => props.machine
  const makes = () => !!providerOf(p()?.provider)?.creates_machines
  const stage = () => (p() && !alone() ? state.projectStatus[p()!.id]?.stage : undefined)
  const alone = () => !!m()?.ephemeral
  const needsWake = () => !!p() && makes() && m()?.status !== 'connected'
  const offline = () => (!!p() || !!m()) && !makes() && m()?.status !== 'connected'
  const wake = () => {
    const proj = p()
    if (proj) void waking.run(() => call({ op: 'wake_project', project: proj.id }))
  }
  return (
    <>
      <Show when={offline()}>
        <div class={props.box}>
          <span class="min-w-0 flex-1 text-mute">
            {m()?.name ?? 'This thread’s computer'} {AWAY.offline}
          </span>
        </div>
      </Show>
      <Show when={needsWake()}>
        <div class={props.box}>
          <div class="min-w-0 flex-1">
            <Show
              when={stage() || waking.busy()}
              fallback={
                <span class="text-mute">
                  {m()
                    ? `${props.name} ${AWAY[m()!.status] ?? 'is asleep.'}${alone() ? ' Send a message to wake it.' : ''}`
                    : `${p()!.trusted ? 'This manager' : 'This project'} doesn’t have a running machine yet.`}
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
          <Show when={!stage() && !waking.busy() && !alone()}>
            <Btn kind="primary" class="max-md:h-10" onClick={wake}>
              Wake machine
            </Btn>
          </Show>
        </div>
      </Show>
    </>
  )
}
