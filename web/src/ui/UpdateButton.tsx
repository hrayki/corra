import { Show, createEffect, createSignal, onCleanup, type JSX } from 'solid-js'
import { Portal } from 'solid-js/web'
import CircleArrowUp from 'lucide-solid/icons/circle-arrow-up'
import ArrowUpRight from 'lucide-solid/icons/arrow-up-right'
import RefreshCw from 'lucide-solid/icons/refresh-cw'
import Check from 'lucide-solid/icons/check'
import { call, state } from '../lib/store'
import type { HubVersion } from '../proto/HubVersion'
import { pushToast } from '../lib/toast'
import { versionName } from '../lib/hubversion'
import { desktop } from '../lib/bridge'
import { desktopUpdate, desktopUpdateReady } from '../lib/desktop'
import { Btn, escapeCloses } from './bits'
import { SwitchConfirm, going, switchHub } from './HubSwitch'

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
  const hasDeskUpdate = () => desktopUpdateReady(deskState())
  const hasHubUpdate = () => !!hubUpdate() || !!going()
  const updateCount = () => (hasDeskUpdate() ? 1 : 0) + (hasHubUpdate() ? 1 : 0)
  const managed = () => state.hubUpdate !== null || !!desk()
  const canUpdateBoth = () => !!hubUpdate() && !going() && hasDeskUpdate() && deskState()?.status === 'available'

  const [checking, setChecking] = createSignal(false)
  const [current, setCurrent] = createSignal(false)
  const [found, setFound] = createSignal(false)
  let quiet: number | undefined
  onCleanup(() => clearTimeout(quiet))

  const checkNow = async () => {
    if (checking()) return
    setChecking(true)
    setCurrent(false)
    try {
      const [hubRes, deskRes] = await Promise.allSettled([
        state.hubUpdate !== null ? call<HubVersion>({ op: 'hub_version', check: true }) : Promise.resolve(null),
        desk() ? desk()!.updates.check() : Promise.resolve(null),
      ])
      const hubVal = hubRes.status === 'fulfilled' ? hubRes.value : null
      const deskVal = deskRes.status === 'fulfilled' ? deskRes.value : null
      const hubErr = hubRes.status === 'rejected' ? (hubRes.reason as Error).message : hubVal?.check_error ? hubVal.check_error : undefined
      const deskErr =
        deskRes.status === 'rejected' ? (deskRes.reason as Error).message : deskVal?.status === 'error' ? deskVal.error : undefined
      const anyUpdate = !!hubVal?.update || desktopUpdateReady(deskVal)
      if (anyUpdate) {
        setFound(true)
      } else if (hubErr || deskErr) {
        pushToast(`Couldn't check for updates: ${hubErr || deskErr}`)
      } else {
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
    if (updateCount() === 2) return '2 updates available (Desktop and Hub)'
    if (hasDeskUpdate()) {
      const when = deskNamed().when
      return when ? `Desktop update available · released ${when}` : 'Desktop update available'
    }
    const when = hubNamed().when
    return going() ? `Updating to ${going()!.to}` : when ? `Hub update available · released ${when}` : 'Update available'
  }

  const failed = (message: string) => {
    setError(message)
    if (!open()) pushToast(message)
  }

  const installDesktop = async () => {
    const d = desk()
    if (!d || desktopBusy()) return
    setError('')
    setDesktopBusy(true)
    try {
      const next = await d.updates.install()
      if (next.status === 'error' && next.error) failed(next.error)
    } catch (e) {
      failed((e as Error).message)
    } finally {
      setDesktopBusy(false)
    }
  }

  const installBoth = async () => {
    const u = hubUpdate()
    if (!u || !desk()) return
    setError('')
    setDesktopBusy(true)
    try {
      await switchHub(u.version)
      const next = await desk()!.updates.install()
      if (next.status === 'error' && next.error) failed(next.error)
    } catch (e) {
      failed((e as Error).message)
    } finally {
      setDesktopBusy(false)
    }
  }

  const close = () => {
    setOpen(false)
    document.removeEventListener('keydown', onKey)
  }
  const onKey = escapeCloses(close)
  onCleanup(() => document.removeEventListener('keydown', onKey))
  const toggle = () => {
    if (open()) return close()
    setError('')
    setHubConfirm(false)
    const r = btn.getBoundingClientRect()
    setPos({ x: r.left, y: r.top, h: r.height })
    setOpen(true)
    document.addEventListener('keydown', onKey)
  }
  createEffect(() => {
    if (found() && updateCount() > 0 && btn) {
      setFound(false)
      toggle()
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
        <Show when={managed()}>
          <button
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
        <CircleArrowUp size={17} class={going() || desktopBusy() ? 'animate-pulse' : ''} />
        <Show
          when={updateCount() > 1}
          fallback={<span class="absolute top-1.5 right-1.5 size-1.5 rounded-full bg-accent ring-2 ring-panel" />}
        >
          <span class="num absolute top-0.5 right-0.5 flex h-4 min-w-4 items-center justify-center rounded-full bg-accent px-1 text-[10px] font-semibold text-white ring-2 ring-panel">
            {updateCount()}
          </span>
        </Show>
      </button>
      <Show when={open()}>
        <Portal>
          <div class="fixed inset-0 z-40" onClick={close} />
          <div
            role="dialog"
            aria-label={updateCount() > 1 ? 'Updates available' : hasDeskUpdate() ? 'Desktop update' : 'Hub update'}
            style={style()}
            class="z-50 rounded-xl border border-line bg-raised p-4 text-[13px] shadow-[var(--shadow)]"
          >
            <div class="text-[11.5px] font-medium tracking-wide text-faint uppercase">
              {updateCount() > 1 ? `${updateCount()} updates available` : 'Update available'}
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
                    when={d().status === 'available'}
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
                      <Btn small kind={hasHubUpdate() ? 'plain' : 'primary'} disabled={desktopBusy()} onClick={() => void installDesktop()}>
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
                <Show when={hasDeskUpdate()}>
                  <div class="mb-0.5 text-[12px] font-medium text-mute">Hub</div>
                </Show>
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
                      <span class="font-mono break-all">{g().to}</span>…
                    </p>
                  )}
                </Show>
              </div>
            </Show>

            <Show when={canUpdateBoth()}>
              <div class="mt-3.5 flex items-center justify-between gap-2 border-t border-line pt-3">
                <span class="text-[12px] text-mute">Update Hub and Desktop together</span>
                <Btn small kind="primary" disabled={desktopBusy() || !!going()} onClick={() => void installBoth()}>
                  Update both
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
