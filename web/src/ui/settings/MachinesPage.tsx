import { For, Show, createMemo, createSignal } from 'solid-js'
import ChevronDown from 'lucide-solid/icons/chevron-down'
import Copy from 'lucide-solid/icons/copy'
import Check from 'lucide-solid/icons/check'
import Plus from 'lucide-solid/icons/plus'
import { backgroundOn, call, state, updateSettings } from '../../lib/store'
import { paired, providerLabel, providerOf, providers } from '../../lib/catalog'
import { clock } from '../../lib/format'
import { createPairingCode, machineWord, projectMachine, seenAgo, type PairingCode } from '../../lib/machines'
import type { Machine } from '../../proto/Machine'
import type { Project } from '../../proto/Project'
import { Btn, ProviderIcon, hasBrandIcon } from '../bits'
import { RepoPicker } from '../RepoPicker'
import { AddRow, Card, Dot, IconBox, InlineConfirm, Page, Problem, Row, Section, Toggle, type Tone } from './shared'

const code = 'font-mono text-[12px]'

export function MachinesPage() {
  const hubUp = () => state.conn === 'open'
  const [pairing, setPairing] = createSignal<PairingCode | null>(null)
  const [busy, setBusy] = createSignal(false)
  const [error, setError] = createSignal('')
  const list = createMemo(() =>
    Object.values(state.machines)
      .filter((m) => m.status !== 'destroyed')
      .sort((a, b) => Number(b.status === 'connected') - Number(a.status === 'connected') || b.created_at - a.created_at),
  )
  const awake = () => list().filter((m) => m.status === 'connected' && !m.sleeping).length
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
      subtitle={list().length ? `${awake()} awake · ${list().length} in all` : undefined}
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
      <Machines list={list()} />
      <Projects />
      <Show when={hubUp()}>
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

function Machines(props: { list: Machine[] }) {
  const [error, setError] = createSignal('')
  return (
    <section>
      <Card>
        <For each={props.list} fallback={<p class="px-4 py-3 text-[13px] text-mute">No machines yet.</p>}>
          {(m) => <MachineRow m={m} onError={setError} />}
        </For>
      </Card>
      <p class="mt-2 px-1 text-[12.5px] text-mute">Cloud machines sleep after 15 idle minutes and keep their disk.</p>
      <Problem text={error()} />
    </section>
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
            <ProviderIcon provider={m().provider} size={hasBrandIcon(m().provider) ? 13 : 16} />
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
        <Row inset indent title="Use the hub's agent keys" detail="Off uses this computer's own logins.">
          <Toggle
            label="Use the hub's agent keys"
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

function Projects() {
  const list = createMemo(() =>
    Object.values(state.projects)
      .filter((p) => !p.personal)
      .sort((a, b) => a.name.localeCompare(b.name)),
  )
  const openThreads = (p: Project) => Object.values(state.threads).filter((t) => t.project === p.id && !t.hidden_at && !t.settled_at).length
  return (
    <Section title="Projects" hint="The sidebar shows a project once it has open threads">
      <Card>
        <For each={list()} fallback={<p class="px-4 py-3 text-[13px] text-mute">No projects yet.</p>}>
          {(p) => {
            const m = () => projectMachine(p)
            const open = () => openThreads(p)
            return (
              <Row
                icon={
                  <IconBox>
                    <ProviderIcon provider={p.provider} size={p.provider === 'modal' ? 13 : 16} />
                  </IconBox>
                }
                title={
                  <>
                    <a href={`#/project/${p.id}`} class="min-w-0 truncate underline-offset-2 hover:underline">
                      {p.name}
                    </a>
                    <Show when={m()} fallback={<Dot tone="off" text="No machine yet" />}>
                      {(mm) => <Dot tone={machineTone(mm())} text={machineWord(mm())} />}
                    </Show>
                  </>
                }
                detail={
                  <span class="block truncate">
                    {paired(p.provider) ? (m()?.name ?? 'Personal computer') : providerLabel(p.provider)}
                    {' · '}
                    {open() ? `${open()} open ${open() === 1 ? 'thread' : 'threads'}` : 'No open threads'}
                  </span>
                }
              >
                <a
                  href={`#/project/${p.id}`}
                  class="inline-flex h-7 items-center rounded-lg border border-line bg-raised px-2.5 text-[12.5px] font-medium hover:border-faint"
                >
                  Settings
                </a>
              </Row>
            )
          }}
        </For>
        <Show when={state.conn === 'open'}>
          <AddRow label="New project" onClick={() => (location.hash = '#/new-project')} />
        </Show>
      </Card>
    </Section>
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
