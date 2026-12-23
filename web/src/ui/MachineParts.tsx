import { Show } from 'solid-js'
import { backgroundOn } from '../lib/state'
import { call } from '../lib/transport'
import { runnerFailed, waitText } from '../lib/agentupdates'
import { machineLook } from '../lib/machines'
import type { Machine } from '../proto/Machine'
import { titleOf } from './AgentUpdates'
import { Btn, InlineConfirm } from './controls'
import { Dot } from './status'

export function MachineStanding(props: { machine?: Machine; missing?: string; warning?: string }) {
  const warning = () => (props.machine?.update_pending ? 'update waiting' : props.warning)
  return (
    <Show when={props.machine} fallback={<Dot tone="off" text={props.missing ?? 'No machine yet'} />}>
      {(m) => (
        <Show when={warning()} fallback={<Dot tone={machineLook(m()).tone} text={machineLook(m()).word} />}>
          <Dot
            tone="warn"
            text={
              <>
                {machineLook(m()).word}
                <span class="max-sm:hidden">, {warning()}</span>
              </>
            }
          />
        </Show>
      )}
    </Show>
  )
}

export function UpdateRunner(props: { machine: Machine; disabled?: boolean; run: (f: () => Promise<unknown>) => Promise<boolean> }) {
  const update = () => props.run(() => call({ op: 'update_runner', machine: props.machine.id }))
  const step = () => props.machine.updating
  const background = () => backgroundOn(props.machine.id)
  const said = () => {
    const s = step()
    if (!s) return ''
    return s.state === 'updating' ? 'Updating its runner…' : (runnerFailed(s) ?? waitText(s, titleOf))
  }
  const offered = () => !step() || step()!.state === 'failed' || (step()!.state === 'waiting' && background())
  const label = () => (step()?.state === 'failed' ? 'Try again' : 'Update runner')
  return (
    <>
      <Show when={said()}>
        <span role="status" class={`text-[12.5px] ${step()?.state === 'failed' ? 'text-bad' : 'text-mute'}`}>
          {said()}
        </span>
      </Show>
      <Show when={offered()}>
        <Show
          when={background()}
          fallback={
            <Btn small class="max-md:h-10" disabled={props.disabled} onClick={() => void update()}>
              {label()}
            </Btn>
          }
        >
          <InlineConfirm
            label={label()}
            kind="plain"
            confirmLabel="Stop background work and update"
            danger
            disabled={props.disabled}
            class="max-md:h-10"
            detail="Updating restarts the runner. Commands and agents running in the background on this machine stop."
            onConfirm={update}
          />
        </Show>
      </Show>
    </>
  )
}
