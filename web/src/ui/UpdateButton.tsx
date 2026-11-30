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
import { SwitchConfirm, going } from './HubSwitch'

export function UpdateButton() {
  const [open, setOpen] = createSignal(false)
  const [error, setError] = createSignal('')
  const [pos, setPos] = createSignal({ x: 0, y: 0, h: 0 })
  let btn!: HTMLButtonElement

  const update = () => {
    const u = state.hubUpdate
    return u?.version ? { version: u.version, changes: u.changes } : null
  }
  const managed = () => state.hubUpdate !== null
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
      const v = await call<HubVersion>({ op: 'hub_version', check: true })
      if (v.check_error) pushToast(`Couldn't check for updates: ${v.check_error}`)
      else if (v.update) setFound(true)
      else {
        setCurrent(true)
        pushToast('Corra is up to date.', 'info')
        clearTimeout(quiet)
        quiet = window.setTimeout(() => setCurrent(false), 3000)
      }
    } catch (e) {
      pushToast(`Couldn't check for updates: ${(e as Error).message}`)
    } finally {
      setChecking(false)
    }
  }
  const named = () => versionName(update()?.version ?? '')
  const tip = () => {
    const when = named().when
    return going() ? `Updating to ${going()!.to}` : when ? `Update available · released ${when}` : 'Update available'
  }

  const failed = (message: string) => {
    setError(message)
    if (!open()) pushToast(message)
  }
  const onKey = (e: KeyboardEvent) => {
    if (e.key === 'Escape') close()
  }
  const close = () => {
    setOpen(false)
    document.removeEventListener('keydown', onKey)
  }
  onCleanup(() => document.removeEventListener('keydown', onKey))
  const toggle = () => {
    if (open()) return close()
    setError('')
    const r = btn.getBoundingClientRect()
    setPos({ x: r.left, y: r.top, h: r.height })
    setOpen(true)
    document.addEventListener('keydown', onKey)
  }
  createEffect(() => {
    if (found() && update() && btn) {
      setFound(false)
      toggle()
    }
  })
  const style = (): JSX.CSSProperties => {
    const p = pos()
    const vw = window.innerWidth
    const width = Math.min(340, vw - 16)
    return {
      position: 'fixed',
      top: `${p.y + p.h + 6}px`,
      left: `${Math.max(8, Math.min(p.x, vw - width - 8))}px`,
      width: `${width}px`,
    }
  }

  const idleTip = () => (checking() ? 'Checking for updates' : current() ? 'Up to date' : 'Check for updates')
  return (
    <Show
      when={update() || going()}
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
        <CircleArrowUp size={17} class={going() ? 'animate-pulse' : ''} />
        <span class="absolute top-1.5 right-1.5 size-1.5 rounded-full bg-accent ring-2 ring-panel" />
      </button>
      <Show when={open()}>
        <Portal>
          <div class="fixed inset-0 z-40" onClick={close} />
          <div
            role="dialog"
            aria-label="Hub update"
            style={style()}
            class="z-50 rounded-xl border border-line bg-raised p-4 text-[13px] shadow-[var(--shadow)]"
          >
            <div class="text-[11.5px] font-medium tracking-wide text-faint uppercase">Update available</div>
            <Show when={update()}>
              {(u) => (
                <div class="mt-2 flex min-w-0 items-baseline gap-1.5" title={u().version}>
                  <span class="truncate text-[14px] font-semibold">{named().when ?? u().version}</span>
                  <Show when={named().id}>
                    <span class="shrink-0 font-mono text-[11.5px] text-faint">{named().id}</span>
                  </Show>
                </div>
              )}
            </Show>
            <Show when={update()?.changes}>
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
                <Show when={update()}>{(u) => <SwitchConfirm class="mt-3" to={u().version} onCancel={close} onError={failed} />}</Show>
              }
            >
              {(g) => (
                <p class="mt-3 text-[12.5px] text-ink">
                  {g().restarting ? 'Restarting into ' : 'Getting '}
                  <span class="font-mono break-all">{g().to}</span>…
                </p>
              )}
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
