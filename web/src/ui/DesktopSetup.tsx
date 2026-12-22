import { For, Show, createSignal, onMount } from 'solid-js'
import Laptop from 'lucide-solid/icons/laptop'
import Trash2 from 'lucide-solid/icons/trash'
import { desktop, type HubProfile } from '../lib/bridge'
import { connectLocalRunner, enterOfflineMode } from '../lib/connect'
import { localConnected } from '../lib/state'
import { Btn, inputClass } from './controls'
import { errorText } from '../lib/action'

function labelForUrl(raw: string): string {
  try {
    const withScheme = /^[a-zA-Z][a-zA-Z0-9+.-]*:\/\//.test(raw)
      ? raw
      : `${/^(localhost|127\.0\.0\.1|\[::1\])(?::\d+)?(\/|$)/i.test(raw) ? 'http' : 'https'}://${raw}`
    return new URL(withScheme).host || raw
  } catch {
    return raw
  }
}

export function DesktopSetup(props: { canBack?: boolean; onBack?: () => void }) {
  const [url, setUrl] = createSignal('')
  const [hubs, setHubs] = createSignal<HubProfile[]>([])
  const [activeId, setActiveId] = createSignal<string | null>(null)
  const [busy, setBusy] = createSignal(false)
  const [offlineBusy, setOfflineBusy] = createSignal(false)
  const [error, setError] = createSignal('')

  const refreshHubs = async () => {
    const d = desktop()
    if (!d) return
    const [list, active] = await Promise.all([d.hubs.list().catch(() => []), d.hubs.active().catch(() => null)])
    setHubs(list)
    setActiveId(active?.id ?? null)
  }

  onMount(() => {
    void refreshHubs()
  })

  const connect = async () => {
    const d = desktop()
    const raw = url().trim()
    if (!d || !raw || busy()) return
    setBusy(true)
    setError('')
    try {
      await d.hubs.add({ name: labelForUrl(raw), url: raw })
    } catch (e) {
      setError(errorText(e))
      setBusy(false)
    }
  }

  const switchTo = async (id: string) => {
    const d = desktop()
    if (!d || busy()) return
    setBusy(true)
    setError('')
    try {
      await d.hubs.switch(id)
    } catch (e) {
      setError(errorText(e))
      setBusy(false)
    }
  }

  const removeHub = async (id: string) => {
    const d = desktop()
    if (!d) return
    setError('')
    try {
      await d.hubs.remove(id)
      await refreshHubs()
    } catch (e) {
      setError(errorText(e))
    }
  }

  const useLocal = async () => {
    const d = desktop()
    if (!d || offlineBusy()) return
    setOfflineBusy(true)
    setError('')
    try {
      if (!localConnected()) {
        await d.runner.start()
        await connectLocalRunner()
      }
      if (!localConnected()) {
        throw new Error("The local runner started but isn't answering yet. Try again in a moment.")
      }
      enterOfflineMode()
    } catch (e) {
      setError(errorText(e))
    } finally {
      setOfflineBusy(false)
    }
  }

  return (
    <div data-safe class="flex h-full items-center justify-center bg-bg p-6 text-ink">
      <div class="w-full max-w-sm">
        <div class="mb-6 flex items-center justify-between">
          <div class="flex items-center gap-2.5">
            <img src="/favicon.svg" alt="" class="size-7" />
            <span class="text-[16px] font-semibold tracking-tight">Corra</span>
          </div>
          <Show when={props.canBack && props.onBack}>
            <button
              data-ui="button"
              type="button"
              class="text-[13px] text-mute underline decoration-line underline-offset-4 hover:text-ink"
              onClick={() => props.onBack?.()}
            >
              Back
            </button>
          </Show>
        </div>

        <h1 class="text-[20px] font-semibold tracking-tight">Connect to a hub</h1>
        <p class="mt-1.5 text-[13.5px] text-mute">
          Enter your Corra hub address to sign in and sync your cloud machines and this computer.
        </p>

        <form
          class="mt-5"
          onSubmit={(e) => {
            e.preventDefault()
            if (url().trim()) void connect()
          }}
        >
          <input
            data-ui="input"
            type="text"
            class={`${inputClass} h-10 w-full font-mono text-[13px]`}
            placeholder="https://corra.example.com"
            autofocus
            spellcheck={false}
            autocapitalize="off"
            value={url()}
            onInput={(e) => setUrl(e.currentTarget.value)}
          />
          <div class="mt-3 flex items-center gap-2.5">
            <Btn kind="primary" type="submit" disabled={busy() || !url().trim()}>
              {busy() ? 'Connecting…' : 'Connect'}
            </Btn>
          </div>
        </form>

        <Show when={hubs().length > 0}>
          <div class="mt-6">
            <div class="mb-2 text-[11.5px] font-medium text-faint">Saved hubs</div>
            <div class="divide-y divide-line overflow-hidden rounded-xl border border-line bg-raised">
              <For each={hubs()}>
                {(h) => (
                  <div class="flex items-center gap-2 px-3 py-2">
                    <button
                      data-ui="button"
                      type="button"
                      class="min-w-0 flex-1 text-left"
                      disabled={busy()}
                      onClick={() => void switchTo(h.id)}
                    >
                      <div class="flex items-center gap-1.5 text-[13px] font-medium text-ink">
                        <span class="truncate">{h.name}</span>
                        <Show when={h.id === activeId()}>
                          <span class="rounded-sm bg-ink/[0.07] px-1.5 py-px text-[10.5px] font-medium text-mute">Current</span>
                        </Show>
                      </div>
                      <div class="truncate font-mono text-[11.5px] text-mute">{h.url}</div>
                    </button>
                    <button
                      data-ui="button"
                      type="button"
                      aria-label={`Remove ${h.name}`}
                      title="Remove hub"
                      class="flex size-7 shrink-0 items-center justify-center rounded-lg text-faint hover:bg-ink/[0.06] hover:text-bad"
                      onClick={() => void removeHub(h.id)}
                    >
                      <Trash2 size={14} />
                    </button>
                  </div>
                )}
              </For>
            </div>
          </div>
        </Show>

        <div class="mt-6 border-t border-line pt-5">
          <p class="text-[12.5px] text-mute">Or run agents directly on this computer without a hub.</p>
          <div class="mt-2.5">
            <Btn small kind="plain" disabled={offlineBusy()} onClick={() => void useLocal()}>
              <Laptop size={14} />
              {offlineBusy() ? 'Starting local runner…' : 'Use this computer offline'}
            </Btn>
          </div>
        </div>

        <Show when={error()}>
          <p class="mt-3 text-[13px] text-bad">{error()}</p>
        </Show>
      </div>
    </div>
  )
}
