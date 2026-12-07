import { For, Show, createMemo, createSignal } from 'solid-js'
import ChevronDown from 'lucide-solid/icons/chevron-down'
import Copy from 'lucide-solid/icons/copy'
import Check from 'lucide-solid/icons/check'
import Plus from 'lucide-solid/icons/plus'
import { backgroundOn, call, state, updateSettings } from '../../lib/store'
import { paired, providerLabel, providerOf, providers } from '../../lib/catalog'
import { clock } from '../../lib/format'
import { createPairingCode, machineWord, seenAgo, type PairingCode } from '../../lib/machines'
import type { Machine } from '../../proto/Machine'
import type { KindInfo } from '../../proto/KindInfo'
import type { ProviderInfo } from '../../proto/ProviderInfo'
import { Btn, ProviderIcon } from '../bits'
import { RepoPicker } from '../RepoPicker'
import { Card, Dot, IconBox, InlineConfirm, Page, Problem, Row, Section, Toggle, type Tone } from './shared'

const code = 'font-mono text-[12px]'

export function MachinesPage() {
  const hubUp = () => state.conn === 'open'
  const [pairing, setPairing] = createSignal<PairingCode | null>(null)
  const [busy, setBusy] = createSignal(false)
  const [error, setError] = createSignal('')
  const startPair = async () => {
    setError('')
    setBusy(true)
    try {
      setPairing(await createPairingCode())
    } catch (e) {
      setError((e as Error).message)
    } finally {
      setBusy(false)
    }
  }
  return (
    <Page
      title="Machines"
      action={
        <Show when={hubUp()}>
          <Btn kind="primary" disabled={busy()} onClick={() => void startPair()}>
            <Plus size={15} />
            {busy() && !pairing() ? 'Making a code…' : 'Pair a computer'}
          </Btn>
        </Show>
      }
    >
      <Show when={pairing()}>
        {(p) => <PairingCard code={p()} busy={busy()} onNew={() => void startPair()} onDone={() => setPairing(null)} />}
      </Show>
      <Show when={error()}>
        <Problem text={error()} />
      </Show>
      <Machines />
      <Show when={hubUp()}>
        <Providers />
        <Setup />
      </Show>
    </Page>
  )
}

function PairingCard(props: { code: PairingCode; busy: boolean; onNew: () => void; onDone: () => void }) {
  const [copied, setCopied] = createSignal(false)
  const [error, setError] = createSignal('')
  const shown = () => (props.code.code.length === 8 ? `${props.code.code.slice(0, 4)}-${props.code.code.slice(4)}` : props.code.code)
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(props.code.command)
      setCopied(true)
      window.setTimeout(() => setCopied(false), 2000)
    } catch {
      setError("Couldn't copy it. Select the command and copy it by hand.")
    }
  }
  return (
    <Section title="Pair a computer" hint="The code works once, within 10 minutes">
      <Card>
        <Row
          title={<span class="font-mono text-[17px] font-semibold tracking-[0.14em]">{shown()}</span>}
          detail="Run this on a computer that has corra-runner installed."
        >
          <Btn small kind="ghost" disabled={props.busy} onClick={props.onNew}>
            New code
          </Btn>
          <Btn small onClick={props.onDone}>
            Done
          </Btn>
        </Row>
        <div class="flex items-center gap-2 bg-panel px-4 py-3">
          <code class="min-w-0 flex-1 overflow-x-auto font-mono text-[12px] whitespace-nowrap">{props.code.command}</code>
          <Btn small kind="ghost" onClick={() => void copy()}>
            <Show when={copied()} fallback={<Copy size={13} />}>
              <Check size={13} class="text-ok" />
            </Show>
            {copied() ? 'Copied' : 'Copy'}
          </Btn>
        </div>
      </Card>
      <Problem text={error()} />
    </Section>
  )
}

function machineTone(m: Machine): Tone {
  if (m.sleeping) return 'off'
  switch (m.status) {
    case 'connected':
      return 'ok'
    case 'failed':
      return 'bad'
    case 'offline':
      return 'warn'
    default:
      return 'off'
  }
}

function Machines() {
  const [error, setError] = createSignal('')
  const list = createMemo(() =>
    Object.values(state.machines)
      .filter((m) => m.status !== 'destroyed')
      .sort((a, b) => Number(b.status === 'connected') - Number(a.status === 'connected') || b.created_at - a.created_at),
  )
  const awake = () => list().filter((m) => m.status === 'connected' && !m.sleeping).length
  return (
    <Section
      title="Machines"
      hint={list().length ? `${awake()} awake · ${list().length} in all` : undefined}
      note="Cloud machines sleep after 15 idle minutes and keep their disk."
    >
      <Card>
        <For each={list()} fallback={<p class="px-4 py-3 text-[13px] text-mute">No machines yet.</p>}>
          {(m) => <MachineRow m={m} onError={setError} />}
        </For>
      </Card>
      <Problem text={error()} />
    </Section>
  )
}

function MachineRow(props: { m: Machine; onError: (e: string) => void }) {
  const [options, setOptions] = createSignal(false)
  const [updating, setUpdating] = createSignal(false)
  const [saving, setSaving] = createSignal(false)
  const m = () => props.m
  const gone = () => providers().length > 0 && !providerOf(m().provider)
  const personal = () => paired(m().provider)
  const run = (p: Promise<unknown>) =>
    p.catch((e) => {
      props.onError((e as Error).message)
    })
  const details = () => {
    const parts: string[] = []
    if (m().ephemeral && m().expires_at) parts.push(`until ${clock(m().expires_at!)}`)
    if (m().info?.disk_used_mb) parts.push(`${(m().info!.disk_used_mb! / 1024).toFixed(1)} GB of disk`)
    if (m().status === 'offline' && m().last_seen) parts.push(seenAgo(m().last_seen!))
    return parts
  }
  const project = () => {
    const p = m().project ? state.projects[m().project!] : undefined
    return p && !p.personal ? p : undefined
  }
  const updateRunner = async () => {
    props.onError('')
    setUpdating(true)
    try {
      await call({ op: 'update_runner', machine: m().id })
    } catch (e) {
      props.onError((e as Error).message)
    } finally {
      setUpdating(false)
    }
  }
  const setPref = async (patch: { use_hub_claude?: boolean; apply_kit?: boolean }) => {
    props.onError('')
    setSaving(true)
    try {
      await call({ op: 'update_machine', machine: m().id, ...patch })
    } catch (e) {
      props.onError((e as Error).message)
    } finally {
      setSaving(false)
    }
  }
  return (
    <>
      <Row
        icon={
          <IconBox>
            <ProviderIcon provider={m().provider} size={m().provider === 'modal' ? 13 : 16} />
          </IconBox>
        }
        title={
          <>
            <span class="min-w-0 truncate">{m().name}</span>
            <Dot tone={machineTone(m())} text={machineWord(m())} />
            <Show when={m().ephemeral}>
              <span class="rounded-md bg-ink/[0.07] px-1.5 py-0.5 text-[11px] font-medium text-mute">Temporary</span>
            </Show>
            <Show when={m().update_pending}>
              <span class="rounded-md bg-warn/15 px-1.5 py-0.5 text-[11px] font-medium text-warn">Runner update pending</span>
            </Show>
          </>
        }
        detail={
          <span class="block truncate">
            <Show when={!gone()} fallback={`From ${m().provider}, no longer in corra`}>
              {personal() ? 'Personal computer' : providerLabel(m().provider)}
              <Show when={project()}>
                {(p) => (
                  <>
                    {' · '}
                    <a href={`#/project/${p().id}`} class="underline-offset-2 hover:text-ink hover:underline">
                      {p().name}
                    </a>
                  </>
                )}
              </Show>
              <For each={details()}>{(part) => <> · {part}</>}</For>
            </Show>
          </span>
        }
      >
        <Show when={m().update_pending}>
          <Show
            when={backgroundOn(m().id)}
            fallback={
              <Btn small disabled={updating()} onClick={() => void updateRunner()}>
                {updating() ? 'Updating…' : 'Update runner'}
              </Btn>
            }
          >
            <InlineConfirm
              label="Update runner"
              kind="plain"
              confirmLabel="Stop background work and update"
              danger
              title="Updating restarts the runner, which stops the commands and agents running in the background on this machine."
              onConfirm={updateRunner}
            />
          </Show>
        </Show>
        <Show when={personal() && !gone() && state.conn === 'open'}>
          <Btn small kind="ghost" class={options() ? 'bg-ink/5 text-ink' : ''} onClick={() => setOptions(!options())}>
            Options
            <ChevronDown size={14} class="transition-transform duration-150" classList={{ 'rotate-180': options() }} />
          </Btn>
        </Show>
        <Show when={!personal() && !gone() && m().status !== 'destroying'}>
          <InlineConfirm
            label="Delete"
            confirmLabel="Delete machine"
            danger
            class="max-md:h-10"
            title={
              m().ephemeral
                ? 'Deletes this temporary cloud machine and its disk.'
                : 'Deletes the machine and its saved disk. Anything not pushed is lost. The next message starts a fresh one.'
            }
            onConfirm={() => run(call({ op: 'destroy_machine', machine: m().id }))}
          />
        </Show>
        <Show when={personal() && !gone()}>
          <InlineConfirm
            label="Remove"
            confirmLabel="Remove"
            danger
            class="max-md:h-10"
            title="Signs its runner out and removes it from corra. Its threads keep their history."
            onConfirm={() => run(call({ op: 'remove_machine', machine: m().id }))}
          />
        </Show>
        <Show when={gone()}>
          <Btn
            small
            kind="ghost"
            title="Removes it from corra. Anything it left on its provider stays there."
            onClick={() => void run(call({ op: 'destroy_machine', machine: m().id }))}
          >
            Forget
          </Btn>
        </Show>
      </Row>
      <Show when={options() && personal() && !gone() && state.conn === 'open'}>
        <Row inset indent title="Use the hub's Claude token" detail="Off uses this computer's own Claude login.">
          <Toggle
            label="Use the hub's Claude token"
            on={m().use_hub_claude}
            disabled={saving()}
            onChange={(v) => void setPref({ use_hub_claude: v })}
          />
        </Row>
        <Row inset indent title="Apply hub setup and kit" detail="Off leaves ~/.claude, git remotes and local setup untouched.">
          <Toggle label="Apply hub setup and kit" on={m().apply_kit} disabled={saving()} onChange={(v) => void setPref({ apply_kit: v })} />
        </Row>
      </Show>
    </>
  )
}

const range = (xs: number[]) => {
  const lo = Math.min(...xs)
  const hi = Math.max(...xs)
  return lo === hi ? `${lo}` : `${lo}–${hi}`
}

function kindLine(k: KindInfo) {
  const parts = [
    k.limits
      ? `Up to ${Math.max(...k.limits.cpus)} CPUs, ${Math.max(...k.limits.memory_gb)} GB`
      : k.sizes.length
        ? `${range(k.sizes.map((s) => s.cpu))} cores, ${range(k.sizes.map((s) => s.memory_gb))} GB`
        : 'Any size',
  ]
  parts.push(k.kvm ? 'Has KVM' : 'No KVM')
  if (k.max_hours) parts.push(`${k.max_hours} hours at most`)
  return parts.join(' · ')
}

function Providers() {
  const list = () => providers().filter((p) => p.creates_machines)
  return (
    <Show when={list().length}>
      <Section title="Cloud providers">
        <Card>
          <For each={list()}>{(p) => <ProviderRow p={p} />}</For>
        </Card>
      </Section>
    </Show>
  )
}

function ProviderRow(props: { p: ProviderInfo }) {
  const [open, setOpen] = createSignal(false)
  return (
    <>
      <Row
        icon={
          <IconBox>
            <ProviderIcon provider={props.p.name} size={props.p.name === 'modal' ? 13 : 16} />
          </IconBox>
        }
        title={
          <>
            {props.p.label}
            <Dot tone={props.p.connected ? 'ok' : 'off'} text={props.p.connected ? 'Connected' : 'Not connected'} />
          </>
        }
        detail={props.p.about}
      >
        <Show when={!props.p.connected && props.p.credentials.length > 0}>
          <a
            href="#/settings/keys"
            class="inline-flex h-7 shrink-0 items-center justify-center rounded-lg border border-line bg-raised px-2.5 text-[12.5px] font-medium whitespace-nowrap transition-colors duration-100 hover:border-faint"
          >
            Add keys
          </a>
        </Show>
        <Show when={props.p.kinds.length > 0}>
          <Btn small kind="ghost" class={open() ? 'bg-ink/5 text-ink' : ''} onClick={() => setOpen(!open())}>
            Machine kinds
            <ChevronDown size={14} class="transition-transform duration-150" classList={{ 'rotate-180': open() }} />
          </Btn>
        </Show>
      </Row>
      <Show when={open()}>
        <For each={props.p.kinds}>
          {(k) => (
            <Row
              inset
              indent
              title={
                <>
                  {k.label}
                  <span class="text-[12px] font-normal text-faint">{kindLine(k)}</span>
                </>
              }
              detail={
                <>
                  <div>{k.about}</div>
                  <div>Asleep: {k.sleeps}</div>
                </>
              }
            />
          )}
        </For>
      </Show>
    </>
  )
}

function Setup() {
  const [saved, setSaved] = createSignal(false)
  const [error, setError] = createSignal('')
  const save = async (r: string) => {
    setError('')
    try {
      await updateSettings({ setup_repo: r })
      setSaved(true)
    } catch (e) {
      setError((e as Error).message)
    }
  }
  return (
    <Section title="Setup" note={saved() ? 'Saved. Machines pick it up when they next wake, or on Re-run setup.' : undefined}>
      <Card>
        <Row
          wide
          title="Setup repo"
          detail={
            <>
              Corra reads its <code class={code}>corra/</code> folder: <code class={code}>shared/</code> for every machine,{' '}
              <code class={code}>setups/</code> for each project setup.
            </>
          }
        >
          <RepoPicker compact value={String(state.settings.setup_repo ?? '')} placeholder="Pick a repo" onPick={(r) => void save(r)} />
        </Row>
      </Card>
      <Problem text={error()} />
    </Section>
  )
}
