import { For, Show, createResource } from 'solid-js'
import { call } from '../../lib/transport'
import { hubAround, state } from '../../lib/state'
import { updateSettings } from '../../lib/hub'
import { ThemePicker } from './ThemePicker'
import { openOnlyReason, pushState, turnOff, turnOn, type PushState } from '../../lib/notify'
import { Btn, Toggle } from '../controls'
import { Card, Page, Problem, Section, Setting } from '../kit'
import { Dictation } from './Dictation'
import { FlashNote, useFlash } from './shared'
import type { NotifyKinds } from '../../proto/NotifyKinds'
import { useAction } from '../../lib/action'

export function GeneralPage() {
  const hubUp = hubAround
  return (
    <Page title="General">
      <Section title="Appearance">
        <Card>
          <ThemePicker />
        </Card>
      </Section>
      <Show when={hubUp()}>
        <Notifications />
        <Dictation />
      </Show>
    </Page>
  )
}

const KINDS: { key: keyof NotifyKinds; label: string }[] = [
  { key: 'needs', label: 'Needs you' },
  { key: 'done', label: 'Finishes' },
  { key: 'failed', label: 'Fails' },
]

function Notifications() {
  const [push, { refetch: recheck }] = createResource<PushState>(() => pushState())
  const { run, busy, error: note } = useAction()
  const testFlash = useFlash()
  const kinds = (): NotifyKinds => state.settings?.notify ?? { needs: true, done: true, failed: true }
  const setKind = (k: keyof NotifyKinds, on: boolean) => run(() => updateSettings({ notify: { ...kinds(), [k]: on } }))
  const act = async (f: () => Promise<unknown>, text?: string) => {
    const ok = await run(f)
    await recheck()
    if (ok && text) testFlash.flash()
    return ok
  }
  const on = () => push() === 'on' || push() === 'open'
  const stuck = () => push() === 'blocked' || push() === 'unsupported'
  const reason = () => {
    switch (push()) {
      case 'open':
        return openOnlyReason()
      case 'blocked':
        return "Blocked in this browser's site settings."
      case 'unsupported':
        return "This browser can't show notifications."
      default:
        return ''
    }
  }
  return (
    <Section title="Notifications">
      <Card>
        <Setting name={push() === 'desktop' ? 'This app' : 'This browser'} note={reason() || undefined}>
          <Show when={push() === 'desktop' || on()}>
            <Btn small kind="ghost" disabled={busy()} onClick={() => void act(() => call({ op: 'push_test' }), 'Test sent')}>
              Send a test
            </Btn>
          </Show>
          <Show when={push() !== 'desktop'}>
            <Toggle
              label="Notifications in this browser"
              on={on()}
              disabled={busy() || !push() || stuck()}
              onChange={(v) => void act(v ? turnOn : turnOff)}
            />
          </Show>
          <FlashNote show={testFlash.on()} text="Test sent" />
        </Setting>
        <Setting name="When a thread">
          <For each={KINDS}>
            {(k) => (
              <label class="flex h-7 cursor-pointer items-center gap-1.5 pl-2 max-md:h-10">
                <input
                  data-ui="input"
                  type="checkbox"
                  class="size-3.5 accent-[var(--accent)]"
                  checked={kinds()[k.key]}
                  disabled={busy()}
                  onChange={async (e) => {
                    const box = e.currentTarget
                    if (!(await setKind(k.key, box.checked))) box.checked = kinds()[k.key]
                  }}
                />
                {k.label}
              </label>
            )}
          </For>
        </Setting>
      </Card>
      <Problem text={note()} />
    </Section>
  )
}
