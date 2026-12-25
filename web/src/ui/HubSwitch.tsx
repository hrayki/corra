import { createEffect, createRoot, createSignal, on } from 'solid-js'
import { call } from '../lib/transport'
import { hubConnected } from '../lib/state'
import { Btn } from './controls'
import { errorText } from '../lib/action'
import { named } from '../lib/hubversion'
import { pushToast } from '../lib/toast'

export type Going = { to: string; restarting: boolean }

const [going, setGoing] = createSignal<Going | null>(null)
export { going }

createRoot(() =>
  createEffect(
    on(
      () => hubConnected(),
      (up) => {
        const g = going()
        if (!up || !g?.restarting) return
        setGoing(null)
        void call({ op: 'hub_version', check: false })
          .then((v) => {
            if (v.version !== g.to) pushToast(`${named(g.to)} didn't start, so the hub went back to ${named(v.version)}.`)
          })
          .catch((e) => console.warn("couldn't check the hub's version after its update", e))
      },
      { defer: true },
    ),
  ),
)

export async function switchHub(to: string) {
  setGoing({ to, restarting: false })
  try {
    await call({ op: 'switch_hub', version: to })
    setGoing({ to, restarting: true })
  } catch (e) {
    setGoing(null)
    throw e
  }
}

export function SwitchConfirm(props: {
  to: string
  back?: boolean
  class?: string
  onCancel: () => void
  onStarted?: () => void
  onError: (message: string) => void
}) {
  const go = () => {
    const to = props.to
    props.onStarted?.()
    switchHub(to).catch((e) => props.onError(errorText(e)))
  }
  return (
    <div class={`rounded-xl border border-warn/40 bg-warn/[0.06] px-3.5 py-3 text-[12.5px] ${props.class ?? ''}`}>
      <div class="text-ink">
        {props.back ? 'Roll the hub back' : 'Update the hub'} to <span class="font-medium break-all">{named(props.to)}</span>? The hub
        restarts and cancels any open approval cards while apps and machines reconnect.
      </div>
      <div class="mt-2.5 flex gap-2">
        <Btn small kind="primary" class="max-md:h-10" onClick={go}>
          {props.back ? 'Roll back now' : 'Update now'}
        </Btn>
        <Btn small kind="ghost" class="max-md:h-10" onClick={() => props.onCancel()}>
          Cancel
        </Btn>
      </div>
    </div>
  )
}
