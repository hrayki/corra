import { Show, createEffect, createSignal, onCleanup, type JSX } from 'solid-js'
import { Portal } from 'solid-js/web'
import CircleArrowUp from 'lucide-solid/icons/circle-arrow-up'
import ArrowUpRight from 'lucide-solid/icons/arrow-up-right'
import RefreshCw from 'lucide-solid/icons/refresh-cw'
import Check from 'lucide-solid/icons/check'
import { state } from '../lib/state'
import { pushToast } from '../lib/toast'
import { named, versionName } from '../lib/hubversion'
import { desktop } from '../lib/bridge'
import { desktopUpdate, desktopUpdateReady } from '../lib/desktop'
import { changes, checkForUpdates } from '../lib/updates'
import { wantsYou, type AgentChange } from '../lib/agentupdates'
import { AgentUpdates, updateAgent, updatingAgent } from './AgentUpdates'
import { Btn } from './controls'
import { escapeCloses } from '../lib/keymap'
import { SwitchConfirm, going, switchHub } from './HubSwitch'
import { errorText } from '../lib/action'

export function UpdateButton() {
  const [open, setOpen] = createSignal(false)
  const [error, setError] = createSignal('')
  const [pos, setPos] = createSignal({ x: 0, y: 0, h: 0 })
  const [desktopBusy, setDesktopBusy] = createSignal(false)
  const [hubConfirm, setHubConfirm] = createSignal(false)
  let btn!: HTMLButtonElement

  const hubUpdate = () => {
    const u = state.hubUpdate
    return u?.version ? { version: u.version, changes: u.changes } : null
  }
  const desk = () => desktop()
  const deskState = () => desktopUpdate()
  const deskChecking = () => deskState()?.status === 'checking' && !!deskState()?.availableVersion
  const hasDeskUpdate = () => desktopUpdateReady(deskState()) || deskChecking()
  const hasHubUpdate = () => !!hubUpdate() || !!going()
  const agents = () => changes().filter((c) => c.state !== 'away')
  const apart = () => (hasDeskUpdate() ? 1 : 0) + (hasHubUpdate() ? 1 : 0)
  const updateCount = () => apart() + agents().length
  const calls = () => apart() + agents().filter(wantsYou).length
  const checks = () => state.hubUpdate !== null || !!desk() || Object.keys(state.machines).length > 0
  const startable = (): (() => Promise<void>)[] => [
    ...agents()
      .filter((c) => (c.state === 'ready' || c.state === 'failed') && !updatingAgent(c))
      .map((c: AgentChange) => () => updateAgent(c)),
    ...(hubUpdate() && !going() ? [() => switchHub(hubUpdate()!.version)] : []),
    ...(hasDeskUpdate() && deskState()?.status === 'available' ? [installApp] : []),
  ]

  const [checking, setChecking] = createSignal(false)
  const [current, setCurrent] = createSignal(false)
  const [found, setFound] = createSignal(false)
  const [checked, setChecked] = createSignal(false)
  let quiet: number | undefined
  onCleanup(() => clearTimeout(quiet))

  const updating = () => !!going() || desktopBusy()

  const checkNow = async () => {
    if (checking()) return
    const listed = open()
    setChecking(true)
    setChecked(false)
    setCurrent(false)
    try {
      const got = await checkForUpdates(state.hubUpdate !== null)
      setChecked(!got.error)
      if (got.error && (listed || !got.found)) {
        failed(`Couldn't check for updates: ${got.error}`)
      } else if (got.found) {
        setFound(!listed)
      } else {
        close()
        setCurrent(true)
        pushToast('Corra is up to date.', 'info')
        clearTimeout(quiet)
        quiet = window.setTimeout(() => setCurrent(false), 3000)
      }
    } finally {
      setChecking(false)
    }
  }

  const hubNamed = () => versionName(hubUpdate()?.version ?? '')
  const deskNamed = () => versionName(deskState()?.availableVersion ?? '')
  const tip = () => {
    if (updateCount() > 1) return `${updateCount()} updates available`
    if (!apart()) return `${agents()[0].name} update available`
    if (hasDeskUpdate()) {
      const when = deskNamed().when
      return when ? `Desktop update available · released ${when}` : 'Desktop update available'
    }
    const when = hubNamed().when
    return going() ? `Updating to ${named(going()!.to)}` : when ? `Hub update available · released ${when}` : 'Update available'
  }

  const failed = (message: string) => {
    setError(message)
    if (!open()) pushToast(message)
  }

  const installApp = async () => {
    const next = await desk()!.updates.install()
    if (next.status === 'error' && next.error) throw new Error(next.error)
  }

  const start = async (steps: (() => Promise<void>)[]) => {
    if (desktopBusy()) return
    setError('')
    setDesktopBusy(true)
    try {
      for (const step of steps) await step()
    } catch (e) {
      setError(errorText(e))
      pushToast(errorText(e))
    } finally {
      setDesktopBusy(false)
    }
  }

  const close = () => setOpen(false)
  createEffect(() => !updateCount() && close())
  escapeCloses(open, close)
  const show = () => {
    setError('')
    setChecked(false)
    setHubConfirm(false)
    const r = btn.getBoundingClientRect()
    setPos({ x: r.left, y: r.top, h: r.height })
    setOpen(true)
  }
  const toggle = () => {
    if (open()) return close()
    show()
    if (!updating()) void checkNow()
  }
  createEffect(() => {
    if (found() && updateCount() > 0 && btn) {
      setFound(false)
      if (!open()) show()
    }
  })
  const style = (): JSX.CSSProperties => {
    const p = pos()
    const vw = window.innerWidth
    const vh = window.innerHeight
    const width = Math.min(356, vw - 16)
    const below = p.y + p.h / 2 < vh / 2
    return {
      position: 'fixed',
      ...(below ? { top: `${p.y + p.h + 6}px` } : { bottom: `${vh - p.y + 6}px` }),
      left: `${Math.max(8, Math.min(p.x, vw - width - 8))}px`,
      width: `${width}px`,
    }
  }

  const deskProgressLabel = () => {
    const s = deskState()?.status
    if (s === 'downloading') return `Downloading desktop update… ${deskState()?.progressPct ?? 0}%`
    if (s === 'verifying') return 'Verifying release signature…'
    if (s === 'restarting') return 'Restarting Corra Desktop…'
    return ''
  }

  const idleTip = () => (checking() ? 'Checking for updates' : current() ? 'Up to date' : 'Check for updates')
  return (
    <Show
      when={updateCount() > 0}
      fallback={
        <Show when={checks()}>
          <button
            data-ui="button"
            type="button"
            title={idleTip()}
            aria-label={idleTip()}
            aria-busy={checking()}
            disabled={checking()}
            onClick={() => void checkNow()}
            class="flex size-9 shrink-0 items-center justify-center rounded-lg text-mute transition-colors duration-100 hover:bg-ink/[0.06] hover:text-ink disabled:cursor-default max-md:size-10"
          >
            <Show when={current()} fallback={<RefreshCw size={15} class={checking() ? 'spin' : ''} />}>
              <Check size={16} class="text-ok" />
            </Show>
          </button>
        </Show>
      }
    >
      <button
        data-ui="button"
        ref={btn}
        type="button"
        title={tip()}
        aria-label={tip()}
        aria-haspopup="dialog"
        aria-expanded={open()}
        onClick={toggle}
        class="relative flex size-9 shrink-0 items-center justify-center rounded-lg text-mute transition-colors duration-100 hover:bg-ink/[0.06] hover:text-ink max-md:size-10"
        classList={{ 'bg-ink/[0.07] text-ink': open() }}
      >
        <CircleArrowUp size={17} class={updating() ? 'animate-pulse' : ''} />
        <Show when={calls() === 1}>
          <span class="absolute top-1.5 right-1.5 size-1.5 rounded-full bg-accent ring-2 ring-panel" />
        </Show>
        <Show when={calls() > 1}>
          <span class="num absolute top-0.5 right-0.5 flex h-4 min-w-4 items-center justify-center rounded-full bg-accent px-1 text-[10px] font-semibold text-white ring-2 ring-panel">
            {calls()}
          </span>
        </Show>
      </button>
      <Show when={open()}>
        <Portal>
          <div class="fixed inset-0 z-40" onClick={close} />
          <div
            role="dialog"
            aria-label="Updates"
            data-ui="dialog"
            style={style()}
            class="z-50 max-h-[min(34rem,calc(100dvh-5rem))] overflow-y-auto rounded-xl border border-line p-4 text-[13px] shadow-[var(--shadow)]"
          >
            <div class="flex items-center gap-1.5 text-[11.5px] text-faint">
              <span class="flex-1 font-medium">{updateCount() > 1 ? `${updateCount()} updates available` : 'Update available'}</span>
              <span role="status">{checking() ? 'Checking…' : checked() ? 'Checked just now' : ''}</span>
              <button
                data-ui="button"
                type="button"
                title="Check again"
                aria-label="Check again"
                disabled={checking() || updating()}
                onClick={() => {
                  setError('')
                  void checkNow()
                }}
                class="-my-1.5 -mr-2 flex size-7 shrink-0 items-center justify-center rounded-md text-mute hover:bg-ink/[0.06] hover:text-ink disabled:pointer-events-none max-md:-my-3 max-md:-mr-3.5 max-md:size-10"
              >
                <RefreshCw size={12} class={checking() ? 'spin' : ''} />
              </button>
            </div>

            <Show when={hasDeskUpdate() && deskState()}>
              {(d) => (
                <div class="mt-3">
                  <div class="text-[12px] font-medium text-mute">Desktop</div>
                  <div class="mt-0.5 flex min-w-0 items-baseline gap-1.5" title={d().availableVersion}>
                    <span class="truncate text-[14px] font-semibold">{deskNamed().when ?? d().availableVersion}</span>
                    <Show when={deskNamed().id}>
                      <span class="shrink-0 font-mono text-[11.5px] text-faint">{deskNamed().id}</span>
                    </Show>
                  </div>
                  <Show when={d().changesUrl}>
                    {(url) => (
                      <a
                        class="mt-1 inline-flex items-center gap-0.5 text-[12px] text-mute underline-offset-2 hover:text-ink hover:underline"
                        href={url()}
                        target="_blank"
                        rel="noreferrer"
                      >
                        What's new
                        <ArrowUpRight size={12} />
                      </a>
                    )}
                  </Show>
                  <Show
                    when={d().status === 'available' || deskChecking()}
                    fallback={
                      <div class="mt-2">
                        <Show when={d().status === 'downloading'}>
                          <div class="h-1.5 w-full overflow-hidden rounded-full bg-ink/10">
                            <div class="h-full bg-accent transition-all" style={{ width: `${d().progressPct ?? 0}%` }} />
                          </div>
                        </Show>
                        <p class="mt-1 text-[12px] text-mute">{deskProgressLabel()}</p>
                      </div>
                    }
                  >
                    <div class="mt-2.5 flex items-center gap-2">
                      <Btn
                        small
                        kind={hasHubUpdate() ? 'plain' : 'primary'}
                        disabled={desktopBusy() || deskChecking()}
                        onClick={() => void start([installApp])}
                      >
                        Update desktop
                      </Btn>
                    </div>
                  </Show>
                </div>
              )}
            </Show>

            <Show when={hasDeskUpdate() && hasHubUpdate()}>
              <div class="my-3.5 border-t border-line" />
            </Show>

            <Show when={hasHubUpdate()}>
              <div class={hasDeskUpdate() ? '' : 'mt-2'}>
                <div class="mb-0.5 text-[12px] font-medium text-mute">Hub</div>
                <Show when={hubUpdate()}>
                  {(u) => (
                    <div class="flex min-w-0 items-baseline gap-1.5" title={u().version}>
                      <span class="truncate text-[14px] font-semibold">{hubNamed().when ?? u().version}</span>
                      <Show when={hubNamed().id}>
                        <span class="shrink-0 font-mono text-[11.5px] text-faint">{hubNamed().id}</span>
                      </Show>
                    </div>
                  )}
                </Show>
                <Show when={hubUpdate()?.changes}>
                  {(c) => (
                    <a
                      class="mt-1 inline-flex items-center gap-0.5 text-[12.5px] text-mute underline-offset-2 hover:text-ink hover:underline max-md:py-2"
                      href={c()}
                      target="_blank"
                      rel="noreferrer"
                    >
                      What's new
                      <ArrowUpRight size={12} />
                    </a>
                  )}
                </Show>
                <Show
                  when={going()}
                  fallback={
                    <Show when={hubUpdate()}>
                      {(u) => (
                        <Show
                          when={!hasDeskUpdate() || hubConfirm()}
                          fallback={
                            <div class="mt-2.5 flex items-center gap-2">
                              <Btn small onClick={() => setHubConfirm(true)}>
                                Update hub
                              </Btn>
                            </div>
                          }
                        >
                          <SwitchConfirm
                            class="mt-2.5"
                            to={u().version}
                            onCancel={hasDeskUpdate() ? () => setHubConfirm(false) : close}
                            onError={failed}
                          />
                        </Show>
                      )}
                    </Show>
                  }
                >
                  {(g) => (
                    <p class="mt-2.5 text-[12.5px] text-ink">
                      {g().restarting ? 'Restarting hub into ' : 'Getting '}
                      <span class="font-medium break-all">{named(g().to)}</span>…
                    </p>
                  )}
                </Show>
              </div>
            </Show>

            <Show when={agents().length}>
              <Show when={apart()}>
                <div class="my-3.5 border-t border-line" />
              </Show>
              <div classList={{ 'mt-2.5': !apart() }}>
                <AgentUpdates changes={changes()} onError={failed} />
              </div>
            </Show>

            <Show when={startable().length > 1}>
              <div class="mt-3.5 flex justify-end border-t border-line pt-3">
                <Btn small kind="primary" class="max-md:h-10" disabled={updating()} onClick={() => void start(startable())}>
                  Update all
                </Btn>
              </div>
            </Show>

            <Show when={error()}>
              <p class="mt-2 text-[12.5px] text-bad">{error()}</p>
            </Show>
          </div>
        </Portal>
      </Show>
    </Show>
  )
}
