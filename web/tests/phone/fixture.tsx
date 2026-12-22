import '../../src/index.css'
import { render } from 'solid-js/web'
import { setState } from '../../src/lib/state'
import { PhonePanel } from '../../src/ui/Phone'
import type { Machine } from '../../src/proto/Machine'
import type { Thread } from '../../src/proto/Thread'
import { holdShot, initialSettings, releaseShot } from './transport'

declare global {
  interface Window {
    phoneFixture: {
      setConnection(open: boolean): void
      setPhoneEnabled(on: boolean): void
      unmount(): void
      pollCount(): number
      releaseShot(): void
    }
  }
}

const machine: Machine = {
  id: 'm-phone',
  name: 'corra-phone-7a1c',
  provider: 'agent37',
  kind: 'android',
  status: 'connected',
  size: '4x8',
  created_at: 0,
  update_pending: false,
  sleeping: false,
  ephemeral: false,
  use_hub_logins: false,
  apply_setup: false,
}

const thread: Thread = {
  id: 't-phone',
  project: 'p-phone',
  title: 'Mobile push notifications',
  agent: 'claude',
  machine: 'm-laptop',
  cwd: '~',
  settings: {},
  status: 'running',
  last_seq: 0,
  last_reply_seq: 0,
  seen_seq: 0,
  created_at: 1,
  updated_at: 1,
  nested: false,
}

setState({
  hubLoaded: true,
  conn: 'open',
  settings: initialSettings(),
  machines: { [machine.id]: machine },
  threads: { [thread.id]: thread },
  phone: { enabled: true, user: false, machine: machine.id, holder: thread.id, provider: 'agent37', sizes: ['4x8'] },
})

const polls = new Set<number>()
const realSetInterval = window.setInterval
const realClearInterval = window.clearInterval
Object.defineProperty(window, 'setInterval', {
  configurable: true,
  writable: true,
  value: (handler: TimerHandler, timeout?: number, ...args: unknown[]) => {
    const id = Reflect.apply(realSetInterval, window, [handler, timeout, ...args]) as number
    if (timeout === 1500) polls.add(id)
    return id
  },
})
Object.defineProperty(window, 'clearInterval', {
  configurable: true,
  writable: true,
  value: (id?: number) => {
    if (id !== undefined) polls.delete(id)
    Reflect.apply(realClearInterval, window, [id])
  },
})

if (new URLSearchParams(location.search).has('hold-shot')) holdShot()

const dispose = render(
  () => (
    <div class="h-screen">
      <PhonePanel />
    </div>
  ),
  document.getElementById('root')!,
)

window.phoneFixture = {
  setConnection(open) {
    setState('conn', open ? 'open' : 'closed')
  },
  setPhoneEnabled(on) {
    setState('settings', 'phone', on)
  },
  unmount() {
    dispose()
  },
  pollCount() {
    return polls.size
  },
  releaseShot,
}
