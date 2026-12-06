import { For, Show, createMemo, createResource, createSignal } from 'solid-js'
import ChevronUp from 'lucide-solid/icons/chevron-up'
import ChevronDown from 'lucide-solid/icons/chevron-down'
import Undo2 from 'lucide-solid/icons/undo-2'
import Trash2 from 'lucide-solid/icons/trash'
import Copy from 'lucide-solid/icons/copy'
import Check from 'lucide-solid/icons/check'
import Laptop from 'lucide-solid/icons/laptop'
import { backgroundOn, call, state, updateSettings } from '../../lib/store'
import { paired, providerLabel, providerOf, providers } from '../../lib/catalog'
import { agoText, clock } from '../../lib/format'
import { createPairingCode, machineLook, machineWord, seenAgo, type PairingCode } from '../../lib/machines'
import type { Machine } from '../../proto/Machine'
import { Btn, IconBtn, ProviderIcon, inputClass } from '../bits'
import { Card, InlineConfirm, Section } from './shared'

export function MachinesTab() {
  const hubUp = () => state.conn === 'open'
  return (
    <>
      <Machines />
      <Show when={hubUp()}>
        <Data />
        <Trash />
      </Show>
    </>
  )
}

function Machines() {
  const [updating, setUpdating] = createSignal<Record<string, boolean>>({})
  const [savingPref, setSavingPref] = createSignal<Record<string, boolean>>({})
  const [pairing, setPairing] = createSignal<PairingCode | null>(null)
  const [pairingBusy, setPairingBusy] = createSignal(false)
  const [copied, setCopied] = createSignal(false)
  const [error, setError] = createSignal('')
  const list = createMemo(() =>
    Object.values(state.machines)
      .filter((m) => m.status !== 'destroyed')
      .sort((a, b) => Number(b.status === 'connected') - Number(a.status === 'connected') || b.created_at - a.created_at),
  )
  const gone = (m: Machine) => providers().length > 0 && !providerOf(m.provider)
  const extraDetail = (m: Machine) => {
    const parts: string[] = []
    if (m.ephemeral && m.expires_at) parts.push(`until ${clock(m.expires_at)}`)
    if (m.info?.disk_used_mb) parts.push(`${(m.info.disk_used_mb / 1024).toFixed(1)} GB of disk`)
    if (m.status === 'offline' && m.last_seen) parts.push(seenAgo(m.last_seen))
    return parts
  }
  const remove = (id: string) =>
    call({ op: 'remove_machine', machine: id }).catch((e) => {
      setError((e as Error).message)
    })
  const destroy = (id: string) =>
    call({ op: 'destroy_machine', machine: id }).catch((e) => {
      setError((e as Error).message)
    })
  const togglePref = async (m: Machine, patch: { use_hub_claude?: boolean; apply_kit?: boolean }) => {
    setError('')
    setSavingPref((p) => ({ ...p, [m.id]: true }))
    try {
      await call({ op: 'update_machine', machine: m.id, ...patch })
    } catch (e) {
      setError((e as Error).message)
    } finally {
      setSavingPref((p) => ({ ...p, [m.id]: false }))
    }
  }
  const startPair = async () => {
    setError('')
    setPairingBusy(true)
    setCopied(false)
    try {
      setPairing(await createPairingCode())
    } catch (e) {
      setError((e as Error).message)
    } finally {
      setPairingBusy(false)
    }
  }
  const copyCommand = async (cmd: string) => {
    try {
      await navigator.clipboard.writeText(cmd)
      setCopied(true)
      window.setTimeout(() => setCopied(false), 2000)
    } catch {
      setError("Couldn't copy to clipboard")
    }
  }
  const formattedCode = (code: string) => (code.length === 8 ? `${code.slice(0, 4)}-${code.slice(4)}` : code)
  const updateRunner = async (id: string) => {
    setError('')
    setUpdating((u) => ({ ...u, [id]: true }))
    try {
      await call({ op: 'update_runner', machine: id })
    } catch (e) {
      setError((e as Error).message)
    } finally {
      setUpdating((u) => ({ ...u, [id]: false }))
    }
  }
  return (
    <Section
      title="Machines"
      hint={
        state.conn === 'open'
          ? 'Cloud machines sleep after 15 idle minutes with their disk kept. Paired computers use their own Claude login and leave local config untouched unless opted in.'
          : undefined
      }
    >
      <Show when={state.conn === 'open'}>
        <div class="mb-3 flex flex-wrap items-center gap-2">
          <Btn small disabled={pairingBusy()} onClick={() => void startPair()}>
            <Laptop size={13} />
            {pairingBusy() ? 'Creating code…' : 'Pair a computer'}
          </Btn>
        </div>
        <Show when={pairing()}>
          {(p) => (
            <div class="mb-3 rounded-xl border border-line bg-raised p-3.5 text-[13px]">
              <div class="flex flex-wrap items-center justify-between gap-2">
                <div>
                  <div class="text-[11.5px] font-medium tracking-wide text-faint uppercase">One-time pairing code</div>
                  <div class="mt-1 font-mono text-[20px] font-semibold tracking-[0.14em] text-ink">{formattedCode(p().code)}</div>
                </div>
                <div class="flex items-center gap-1.5">
                  <Btn small kind="ghost" onClick={() => void startPair()}>
                    New code
                  </Btn>
                  <Btn small kind="ghost" onClick={() => setPairing(null)}>
                    Done
                  </Btn>
                </div>
              </div>
              <div class="mt-2.5 flex items-center gap-2 rounded-lg border border-line bg-panel px-2.5 py-2">
                <code class="min-w-0 flex-1 overflow-x-auto font-mono text-[12px] whitespace-nowrap text-ink">{p().command}</code>
                <button
                  type="button"
                  aria-label="Copy pair command"
                  onClick={() => void copyCommand(p().command)}
                  class="flex shrink-0 items-center gap-1 rounded-md px-2 py-1 text-[12px] text-mute hover:bg-ink/[0.06] hover:text-ink"
                >
                  <Show when={copied()} fallback={<Copy size={13} />}>
                    <Check size={13} class="text-ok" />
                  </Show>
                  {copied() ? 'Copied' : 'Copy'}
                </button>
              </div>
              <p class="mt-2 text-[12px] text-faint">Single-use code · expires in 10 minutes.</p>
            </div>
          )}
        </Show>
      </Show>
      <Card>
        <For each={list()} fallback={<p class="px-3.5 py-3 text-[13px] text-mute">No machines yet.</p>}>
          {(m) => (
            <div class="px-3.5 py-2.5">
              <div class="flex items-center gap-3">
                <span class="flex size-8 shrink-0 items-center justify-center rounded-lg bg-ink/[0.05] text-mute">
                  <ProviderIcon provider={m.provider} size={15} />
                </span>
                <div class="min-w-0 flex-1">
                  <div class="flex flex-wrap items-center gap-2 text-[13.5px] font-medium">
                    <span class="truncate">{m.name}</span>
                    <span class={`shrink-0 text-[12px] font-medium ${machineLook(m).tone}`}>{machineWord(m)}</span>
                    <Show when={m.ephemeral}>
                      <span class="rounded-md bg-ink/[0.07] px-1.5 py-0.5 text-[11px] font-medium text-mute">Temporary</span>
                    </Show>
                    <Show when={m.update_pending}>
                      <span class="rounded-md bg-warn/15 px-1.5 py-0.5 text-[11px] font-medium text-warn">Runner update pending</span>
                    </Show>
                  </div>
                  <div class="truncate text-[12.5px] text-mute">
                    <Show when={!gone(m)} fallback={`From ${m.provider}, no longer in corra`}>
                      <span>{paired(m.provider) ? 'Personal computer' : providerLabel(m.provider)}</span>
                      <Show when={m.project && state.projects[m.project] && !state.projects[m.project]!.personal}>
                        {' · '}
                        <a href={`#/project/${m.project}`} class="underline-offset-2 hover:text-ink hover:underline">
                          {state.projects[m.project!].name}
                        </a>
                      </Show>
                      <For each={extraDetail(m)}>{(part) => <> · {part}</>}</For>
                    </Show>
                  </div>
                </div>
                <Show when={m.update_pending}>
                  <Show
                    when={backgroundOn(m.id)}
                    fallback={
                      <Btn small disabled={!!updating()[m.id]} onClick={() => void updateRunner(m.id)}>
                        {updating()[m.id] ? 'Updating…' : 'Update runner'}
                      </Btn>
                    }
                  >
                    <InlineConfirm
                      label="Update runner"
                      confirmLabel="Stop background work and update"
                      danger
                      class="max-md:h-10"
                      title="Updating restarts the runner, which stops the commands and agents running in the background on this machine."
                      onConfirm={() => updateRunner(m.id)}
                    />
                  </Show>
                </Show>
                <Show when={!paired(m.provider) && !gone(m) && m.status !== 'destroying'}>
                  <InlineConfirm
                    label="Delete"
                    confirmLabel="Delete machine"
                    danger
                    class="max-md:h-10"
                    title={
                      m.ephemeral
                        ? 'Deletes this temporary cloud machine and its disk.'
                        : 'Deletes the machine and its saved disk. Anything not pushed is lost. The next message starts a fresh one.'
                    }
                    onConfirm={() => destroy(m.id)}
                  />
                </Show>
                <Show when={paired(m.provider) && !gone(m)}>
                  <InlineConfirm
                    label="Remove"
                    confirmLabel="Remove"
                    danger
                    class="max-md:h-10"
                    title="Signs its runner out and removes it from corra. Its threads keep their history."
                    onConfirm={() => remove(m.id)}
                  />
                </Show>
                <Show when={gone(m)}>
                  <Btn
                    small
                    kind="ghost"
                    title="Removes it from corra. Anything it left on its provider stays there."
                    onClick={() => void call({ op: 'destroy_machine', machine: m.id })}
                  >
                    Forget
                  </Btn>
                </Show>
              </div>
              <Show when={paired(m.provider) && !gone(m) && state.conn === 'open'}>
                <div class="mt-2.5 ml-11 flex flex-col gap-1.5 border-t border-line/60 pt-2.5 text-[12.5px]">
                  <label class="flex cursor-pointer items-start gap-2">
                    <input
                      type="checkbox"
                      class="mt-0.5 accent-[var(--accent)]"
                      disabled={!!savingPref()[m.id]}
                      checked={m.use_hub_claude}
                      onChange={() => void togglePref(m, { use_hub_claude: !m.use_hub_claude })}
                    />
                    <span>
                      <span class="font-medium text-ink">Use hub&apos;s Claude token</span>
                      <span class="block text-[12px] text-mute">Off uses this computer&apos;s own Claude login.</span>
                    </span>
                  </label>
                  <label class="flex cursor-pointer items-start gap-2">
                    <input
                      type="checkbox"
                      class="mt-0.5 accent-[var(--accent)]"
                      disabled={!!savingPref()[m.id]}
                      checked={m.apply_kit}
                      onChange={() => void togglePref(m, { apply_kit: !m.apply_kit })}
                    />
                    <span>
                      <span class="font-medium text-ink">Apply hub setup &amp; kit</span>
                      <span class="block text-[12px] text-mute">Off leaves ~/.claude, git remotes, and local setup untouched.</span>
                    </span>
                  </label>
                </div>
              </Show>
            </div>
          )}
        </For>
      </Card>
      <Show when={error()}>
        <p class="mt-2 text-[12.5px] text-bad">{error()}</p>
      </Show>
    </Section>
  )
}

const WHOLE = /^[1-9][0-9]*$/

function DaysField(props: {
  label: string
  saved: string
  invalid: string
  save: (v: string) => Promise<unknown>
  onError: (e: string) => void
}) {
  const [draft, setDraft] = createSignal<string | null>(null)
  let seq = 0
  const shown = () => draft() ?? props.saved
  const commit = async (v: string) => {
    if (v && !WHOLE.test(v)) {
      props.onError(props.invalid)
      return
    }
    props.onError('')
    const mine = ++seq
    setDraft(v)
    try {
      await props.save(v)
      if (mine === seq) setDraft(null)
    } catch (e) {
      props.onError((e as Error).message)
    }
  }
  const typed = () => {
    const v = draft()?.trim()
    if (v === undefined) return
    if (v === props.saved) setDraft(null)
    else void commit(v)
  }
  const step = (by: number) => {
    const v = shown().trim()
    const base = WHOLE.test(v) ? Number(v) : WHOLE.test(props.saved) ? Number(props.saved) : 0
    const next = base + by
    void commit(next < 1 ? '' : String(next))
  }
  const arrow = 'flex flex-1 items-center justify-center rounded-[5px] text-mute hover:bg-ink/5 hover:text-ink'
  return (
    <div class="relative">
      <input
        aria-label={props.label}
        class={`${inputClass} w-24 pr-8 text-right tabular-nums max-md:h-11 max-md:pr-10`}
        inputmode="numeric"
        placeholder="never"
        value={shown()}
        onInput={(e) => setDraft(e.currentTarget.value)}
        onBlur={typed}
        onKeyDown={(e) => {
          if (e.key === 'Enter') typed()
          else if (e.key === 'ArrowUp' || e.key === 'ArrowDown') {
            e.preventDefault()
            step(e.key === 'ArrowUp' ? 1 : -1)
          }
        }}
      />
      <div class="absolute inset-y-0.5 right-0.5 flex w-6 flex-col max-md:w-9">
        <button
          type="button"
          tabIndex={-1}
          aria-label="One day more"
          title="One day more"
          class={arrow}
          onMouseDown={(e) => e.preventDefault()}
          onClick={() => step(1)}
        >
          <ChevronUp size={12} stroke-width={2.4} />
        </button>
        <button
          type="button"
          tabIndex={-1}
          aria-label="One day less"
          title="One day less"
          class={arrow}
          onMouseDown={(e) => e.preventDefault()}
          onClick={() => step(-1)}
        >
          <ChevronDown size={12} stroke-width={2.4} />
        </button>
      </div>
    </div>
  )
}

function Data() {
  const [status] = createResource(() => call<{ db_bytes: number | null }>({ op: 'db_stats' }))
  const [error, setError] = createSignal('')
  const size = (n: number) => (n >= 1e9 ? `${(n / 1e9).toFixed(2)} GB` : `${(n / 1e6).toFixed(1)} MB`)
  return (
    <Section title="Data">
      <Card>
        <div class="flex items-center gap-3 px-3.5 py-3 text-[13px]">
          <span class="flex-1">Database</span>
          <span class="text-mute tabular-nums">{status()?.db_bytes != null ? size(status()!.db_bytes!) : '…'}</span>
        </div>
        <div class="flex flex-wrap items-center gap-x-3 gap-y-2 px-3.5 py-3 text-[13px]">
          <span class="flex-1">Auto-settle idle threads after</span>
          <div class="flex items-center gap-2">
            <DaysField
              label="Auto-settle idle threads after days"
              saved={String(state.settings.auto_settle_days ?? '3')}
              invalid="A whole number of days, or blank to never auto-settle."
              save={(v) => updateSettings({ auto_settle_days: v })}
              onError={setError}
            />
            <span class="text-mute">days</span>
          </div>
        </div>
        <div class="flex flex-wrap items-center gap-x-3 gap-y-2 px-3.5 py-3 text-[13px]">
          <span class="flex-1">Empty the trash after</span>
          <div class="flex items-center gap-2">
            <DaysField
              label="Empty the trash after days"
              saved={String(state.settings.retention_days ?? '30')}
              invalid="A whole number of days, or blank to keep them."
              save={(v) => updateSettings({ retention_days: v })}
              onError={setError}
            />
            <span class="text-mute">days</span>
          </div>
        </div>
      </Card>
      <p class="mt-2 text-[12.5px] text-bad">{error()}</p>
    </Section>
  )
}

function Trash() {
  const threads = createMemo(() =>
    Object.values(state.threads)
      .filter((t) => t.hidden_at)
      .sort((a, b) => (b.hidden_at ?? 0) - (a.hidden_at ?? 0)),
  )
  const [error, setError] = createSignal('')
  const run = (p: Promise<unknown>) => p.catch((e) => setError((e as Error).message))
  return (
    <Section title="Trash">
      <Card>
        <For each={threads()} fallback={<div class="px-3.5 py-3 text-[13px] text-mute">The trash is empty.</div>}>
          {(t) => (
            <div class="flex items-center gap-1 py-2.5 pr-2 pl-3.5">
              <div class="min-w-0 flex-1">
                <div class="truncate text-[13.5px]">{t.title}</div>
                <div class="text-[12px] text-faint">
                  {state.projects[t.project]?.name ?? 'No project'} · trashed {agoText(t.hidden_at!)}
                </div>
              </div>
              <IconBtn
                label="Restore"
                class="max-md:size-10"
                onClick={() => void run(call({ op: 'update_thread', thread: t.id, hidden: false }))}
              >
                <Undo2 size={15} />
              </IconBtn>
              <InlineConfirm
                label="Delete"
                confirmLabel="Delete forever"
                danger
                icon={<Trash2 size={15} />}
                onConfirm={() => run(call({ op: 'delete_thread', thread: t.id }))}
              />
            </div>
          )}
        </For>
      </Card>
      <p class="mt-2 text-[12.5px] text-bad">{error()}</p>
    </Section>
  )
}
