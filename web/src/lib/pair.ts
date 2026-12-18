import { createEffect, createSignal } from 'solid-js'
import { errorText } from './action'
import type { CorraDesktopApi, HubProfile } from './bridge'
import { createPairingCode } from './machines'
import { hubConnected, localConnected, thisComputer, thisComputerName } from './state'

const [pairing, setPairing] = createSignal(false)
const [autoPairError, setAutoPairError] = createSignal('')

export { pairing, autoPairError }

export async function pairThisComputer(d: CorraDesktopApi, hubUrl: string): Promise<void> {
  if (pairing()) return
  setPairing(true)
  try {
    const name = thisComputerName()
    const { code } = await createPairingCode(name)
    await d.runner.pair({ hubUrl, code, name })
    const deadline = Date.now() + 20000
    while (thisComputer().kind !== 'paired' && Date.now() < deadline) {
      await new Promise((r) => setTimeout(r, 250))
    }
    if (thisComputer().kind !== 'paired')
      throw new Error("Paired, but the runner hasn't reached the hub yet. It keeps trying in the background.")
    setAutoPairError('')
  } finally {
    setPairing(false)
  }
}

async function autoPair(d: CorraDesktopApi, hub: HubProfile): Promise<void> {
  if (!(await d.runner.claimAutoPair(hub.id))) return
  try {
    await pairThisComputer(d, hub.url)
  } catch (e) {
    setAutoPairError(`Couldn't pair this computer: ${errorText(e)}`)
    await d.runner.autoPairFailed(hub.id)
  }
}

export function initAutoPair(d: CorraDesktopApi): void {
  const [hub, setHub] = createSignal<HubProfile | null>(null)
  void d.hubs
    .active()
    .then(setHub)
    .catch((e) => console.warn("couldn't read the active hub", e))
  let handled = false
  createEffect(() => {
    const h = hub()
    if (handled || !h || !hubConnected() || !localConnected() || pairing()) return
    const link = thisComputer().kind
    if (link === 'paired') {
      handled = true
      void d.runner.claimAutoPair(h.id).catch((e) => console.warn("couldn't mark this hub as paired", e))
    } else if (link === 'unpaired') {
      handled = true
      void autoPair(d, h).catch((e) => setAutoPairError(`Couldn't pair this computer: ${errorText(e)}`))
    }
  })
}
