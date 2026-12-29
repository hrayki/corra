import { Show, createSignal } from 'solid-js'
import { backgroundOn } from '../lib/state'
import { call } from '../lib/transport'
import { runnerFailed, waitText } from '../lib/agentupdates'
import { machineLook } from '../lib/machines'
import type { Deletion } from '../proto/Deletion'
import type { Machine } from '../proto/Machine'
import type { MachineStep } from '../proto/MachineStep'
import { titleOf } from './AgentUpdates'
import { Btn, InlineConfirm } from './controls'
import { listed } from './settings/shared'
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

const FAILED: Record<MachineStep, string> = {
  start: 'Couldn’t start it.',
  wake: 'Couldn’t wake it.',
  sleep: 'Couldn’t put it to sleep, so it may still cost money.',
  delete: 'Couldn’t delete it yet, so it may still cost money. Corra keeps trying.',
}

export function MachineTrouble(props: { machine?: Machine }) {
  return (
    <Show when={props.machine?.trouble}>
      {(t) => (
        <div class="flex gap-3 border-t border-line px-4 py-2.5 text-[12.5px]" role="status">
          <span class="flex h-[1.5em] w-5 shrink-0 items-center justify-center">
            <span class="size-2 rounded-full bg-warn" />
          </span>
          <p class="min-w-0 [overflow-wrap:anywhere] text-mute">
            <span class="text-warn">{FAILED[t().step]}</span> {t().why}
          </p>
        </div>
      )}
    </Show>
  )
}

export function DeleteMachine(props: {
  machine?: Machine
  detail: string
  class?: string
  disabled?: boolean
  run: (f: () => Promise<unknown>) => Promise<boolean>
  remove: (anyway: boolean) => Promise<Deletion>
}) {
  const [unsaved, setUnsaved] = createSignal<string[]>([])
  const warning = () => {
    const names = unsaved().map((id) => `“${titleOf(id) ?? 'a thread'}”`)
    const its = names.length === 1 ? 'its agent' : 'their agents'
    const wake = props.machine?.status === 'asleep' ? ' Wake the machine first and Corra saves it.' : ''
    return `The latest of ${listed(names)} is only on this machine. The messages stay, but ${its} would forget what came after the last save.${wake}`
  }
  const remove = async () => {
    let kept: string[] = []
    const ran = await props.run(async () => {
      kept = (await props.remove(unsaved().length > 0)).unsaved
    })
    setUnsaved(kept)
    return ran && !kept.length
  }
  return (
    <InlineConfirm
      label="Delete machine"
      confirmLabel={unsaved().length ? 'Delete anyway' : undefined}
      kind="danger-ghost"
      danger
      class={props.class}
      disabled={props.disabled}
      detail={unsaved().length ? warning() : props.detail}
      onConfirm={remove}
      onCancel={() => setUnsaved([])}
    />
  )
}
