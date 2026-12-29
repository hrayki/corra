import { For, Match, Show, Switch, createEffect, createMemo, createResource, createSignal, type JSX } from 'solid-js'
import { produce } from 'solid-js/store'
import ArrowLeft from 'lucide-solid/icons/arrow-left'
import KeyRound from '~glyph/key'
import Plus from 'lucide-solid/icons/plus'
import X from 'lucide-solid/icons/x'
import { setState, state, synced } from '../lib/state'
import { putProject } from '../lib/model'
import { createKept } from '../lib/kept'
import { call } from '../lib/transport'
import type { KindInfo } from '../proto/KindInfo'
import type { Machine } from '../proto/Machine'
import type { Project } from '../proto/Project'
import type { SetupLog } from '../proto/SetupLog'
import type { Unpushed } from '../proto/Unpushed'
import { agoText, minutesText } from '../lib/format'
import { cpuLabel, fitSize, kindOf, paired, parseSize, providerLabel, providerOf, sizeLabel } from '../lib/catalog'
import { diskText, isAwake, projectMachine, seenAgo } from '../lib/machines'
import { agentVersions } from '../lib/agentversions'
import { projectIconPng } from '../lib/projectIcon'
import { href } from '../lib/route'
import { goUp } from '../lib/nav'
import { errorText, useAction, type Action } from '../lib/action'
import type { CallOf } from '../lib/reply'
import { Btn, InlineConfirm } from './controls'
import { ProjectIcon, ProviderIcon } from './icons'
import { Card, Fold, Line, Problem, Section } from './kit'
import { LogBox } from './LogBox'
import { DeleteMachine, MachineStanding, MachineTrouble, UpdateRunner } from './MachineParts'
import { NameField } from './NameField'
import { PlaceAndKindPicker, SizePicker, projectPlaces, type ProjectPlace } from './ProjectForm'
import { RepoPicker } from './RepoPicker'
import { counted, listed as together } from './settings/shared'
import { MainLine, SetupLines } from './SetupLines'
import { Dot } from './status'
import { families } from '../lib/lists'
import { ThreadLine } from './ThreadLine'

const NEWEST = 5
const SETTLED_PAGE = 20

export function ProjectPage(props: { id: string }) {
  const p = () => state.projects[props.id] as Project | undefined
  const runtime = createKept(
    'project-setup',
    () => p() && { project: props.id },
    (a) => call({ op: 'project_setup_log', project: a.project }),
    { again: () => [p()?.trusted, p()?.env.join(',')] },
  )
  const { run, runEach, busy, error } = useAction()
  const iconAction = useAction()
  const machineAction = useAction()
  let iconInput: HTMLInputElement | undefined

  const send = async (fields: Fields) => {
    await call({ op: 'update_project', project: props.id, ...fields })
    void runtime.ask()
  }
  const update = (fields: Fields) => runEach(() => send(fields))
  const updateMachine = (fields: Fields) => machineAction.runEach(() => send(fields))
  const keepProject = (project: Project) => setState(produce((s) => putProject(s, project)))
  const changeIcon = async (file: File) => {
    let png: string
    try {
      png = await projectIconPng(file)
    } catch (e) {
      iconAction.fail(errorText(e))
      return
    }
    await iconAction.run(async () => {
      keepProject(await call({ op: 'set_project_icon', project: props.id, png }))
    })
  }
  const removeIcon = () =>
    iconAction.run(async () => {
      keepProject(await call({ op: 'remove_project_icon', project: props.id }))
    })
  const machine = createMemo(() => (p() ? projectMachine(p()!) : undefined))
  const liveStatus = () => state.projectStatus[props.id]
  const stage = () => liveStatus()?.stage ?? runtime.value()?.stage
  const setupLog = () => (liveStatus()?.setups ?? runtime.value()?.setups)?.[0]

  const deleteProject = () =>
    run(async () => {
      await call({ op: 'delete_project', project: props.id })
      goUp({ kind: 'home' })
    })
  const makes = () => !!providerOf(p()?.provider)?.creates_machines
  const kin = createMemo(families)
  const openThreads = createMemo(() =>
    kin()
      .open.filter((t) => t.project === props.id)
      .sort((a, b) => b.updated_at - a.updated_at),
  )
  const settled = createMemo(() =>
    kin()
      .settled.filter((t) => t.project === props.id)
      .sort((a, b) => b.updated_at - a.updated_at),
  )
  const [showSettled, setShowSettled] = createSignal(false)
  const [settledShown, setSettledShown] = createSignal(SETTLED_PAGE)
  const stay = () => {
    const n = openThreads().length + settled().length
    return n ? ` ${n === 1 ? 'Its thread stays' : `Its ${n} threads stay`} in Settled.` : ''
  }
  const [all, setAll] = createSignal(false)
  const listed = () => (all() || openThreads().length <= NEWEST + 1 ? openThreads() : openThreads().slice(0, NEWEST))

  return (
    <div class="min-h-0 flex-1 overflow-y-auto">
      <div class="mx-auto max-w-2xl px-4 pt-4 pb-16 sm:px-6 md:pt-10">
        <Show when={p()} fallback={<p class="text-[13.5px] text-mute">{synced() ? "This project isn't on the hub." : 'Loading'}</p>}>
          {(project) => (
            <>
              <div class="mb-5 flex items-center gap-2">
                <a
                  href={href({ kind: 'home' })}
                  data-nav="back"
                  aria-label="Back"
                  class="-ml-1 flex size-10 items-center justify-center rounded-lg text-mute hover:bg-ink/5 md:hidden"
                >
                  <ArrowLeft size={18} />
                </a>
                <h1 class="flex min-w-0 items-center gap-2 text-[20px] font-semibold tracking-tight">
                  <ProjectIcon project={project()} size={22} class="rounded-md" />
                  <span class="truncate">{project().name}</span>
                </h1>
                <Show when={project().trusted}>
                  <span
                    class="inline-flex shrink-0 items-center gap-1 rounded-md bg-warn/10 px-1.5 py-0.5 text-[12px] font-medium text-warn"
                    title="Manager: every repo, gh as the hub's GitHub account, and the tools that manage Corra"
                  >
                    <KeyRound size={12} />
                    <span class="max-sm:sr-only">Manager</span>
                  </span>
                </Show>
                <a
                  href={href({ kind: 'new', project: project().name })}
                  class="ml-auto inline-flex h-9 shrink-0 items-center gap-1.5 rounded-lg bg-ink px-3 text-[13px] font-medium text-bg hover:opacity-90 max-md:h-10"
                >
                  <Plus size={15} />
                  New thread
                </a>
              </div>

              <div class="space-y-7">
                <Card>
                  <MachineLine p={project()} machine={machine()} stage={stage()} act={machineAction} update={updateMachine} />
                </Card>

                <Show when={openThreads().length || settled().length}>
                  <Section
                    title="Threads"
                    hint={
                      <>
                        {openThreads().length} open
                        <Show when={settled().length}>
                          {' · '}
                          <button
                            data-ui="button"
                            type="button"
                            class="relative tap underline decoration-line underline-offset-2 hover:text-ink"
                            aria-expanded={showSettled()}
                            onClick={() => setShowSettled(!showSettled())}
                          >
                            {settled().length} settled
                          </button>
                        </Show>
                      </>
                    }
                  >
                    <Show when={openThreads().length}>
                      <ThreadList>
                        <For each={listed()}>{(t) => <ThreadLine t={t} />}</For>
                        <Show when={openThreads().length > NEWEST + 1}>
                          <MoreLine onClick={() => setAll(!all())}>{all() ? 'Show fewer' : `Show all ${openThreads().length}`}</MoreLine>
                        </Show>
                      </ThreadList>
                    </Show>
                    <Show when={showSettled() && settled().length}>
                      <h3 class="mt-4 mb-2 px-1 text-[12.5px] text-mute">Settled</h3>
                      <ThreadList>
                        <For each={settled().slice(0, settledShown())}>{(t) => <ThreadLine t={t} />}</For>
                        <Show when={settled().length > settledShown()}>
                          <MoreLine onClick={() => setSettledShown(settledShown() + SETTLED_PAGE)}>
                            {settled().length - settledShown()} more
                          </MoreLine>
                        </Show>
                      </ThreadList>
                    </Show>
                  </Section>
                </Show>

                <Section title="Settings">
                  <Card>
                    <Line name="Name">
                      <NameField label="Project name" name={project().name} save={(name) => send({ name })} />
                    </Line>
                    <Repos p={project()} busy={busy()} run={run} />
                    <SetupLines
                      setup={project()}
                      saving={{ scope: `project:${props.id}`, busy: busy(), save: update }}
                      onChange={(change) => void update(change)}
                      more={project().icon ? [] : [{ name: 'Icon', detail: 'Shown beside its name.', onSelect: () => iconInput?.click() }]}
                    >
                      <Show when={project().icon}>
                        <Line name="Icon" detail={<ProjectIcon project={project()} size={20} />}>
                          <Btn small class="max-md:h-10" disabled={iconAction.busy()} onClick={() => iconInput?.click()}>
                            {iconAction.busy() ? 'Saving…' : 'Replace'}
                          </Btn>
                          <Btn small kind="ghost" class="max-md:h-10" disabled={iconAction.busy()} onClick={() => void removeIcon()}>
                            Remove
                          </Btn>
                        </Line>
                      </Show>
                      <SetupRun
                        log={setupLog()}
                        unread={runtime.value() || !runtime.error() ? undefined : errorText(runtime.error())}
                        onRead={() => void runtime.ask()}
                        stage={stage()}
                        held={project().script_by === 'agent' && !makes()}
                        busy={busy()}
                        onRun={() => run(() => call({ op: 'rerun_setup', project: props.id }))}
                      />
                      <MainLine value={project().allow_main} onChange={(allow_main) => update({ allow_main })} />
                      <Manager p={project()} busy={busy()} set={(trusted) => update({ trusted })} />
                    </SetupLines>
                  </Card>
                  <input
                    data-ui="input"
                    ref={iconInput}
                    type="file"
                    class="hidden"
                    aria-label="Choose icon image"
                    accept="image/png,image/jpeg,image/webp,image/svg+xml,.png,.jpg,.jpeg,.webp,.svg"
                    disabled={iconAction.busy()}
                    onChange={(e) => {
                      const input = e.currentTarget
                      const file = input.files?.[0]
                      input.value = ''
                      if (file) void changeIcon(file)
                    }}
                  />
                  <Problem text={error() || iconAction.error()} />
                </Section>

                <InlineConfirm
                  label="Delete project"
                  danger
                  kind="danger-ghost"
                  class="-ml-1.5 max-md:h-10"
                  disabled={busy()}
                  detail={`Deletes ${project().name}${makes() ? ' and its cloud machine. Anything not pushed from it is lost' : `. The files on ${machine()?.name ?? 'its machine'} stay`}.${stay()}`}
                  onConfirm={deleteProject}
                />
              </div>
            </>
          )}
        </Show>
      </div>
    </div>
  )
}

const ThreadList = (props: { children: JSX.Element }) => (
  <div class="overflow-hidden rounded-xl border border-line bg-raised">{props.children}</div>
)

const MoreLine = (props: { onClick: () => void; children: JSX.Element }) => (
  <button
    data-ui="button"
    type="button"
    class="flex h-9 w-full items-center border-t border-line/60 px-3.5 text-[12.5px] text-mute hover:text-ink max-md:h-11"
    onClick={() => props.onClick()}
  >
    {props.children}
  </button>
)

type Fields = Omit<CallOf<'update_project'>, 'op' | 'project'>
type Run = (f: () => Promise<unknown>) => Promise<boolean>

const panel = 'px-4 py-3 sm:pl-[var(--indent,1rem)]'

const where = (u: Unpushed) => {
  const files = u.repo ? counted(u.files, 'changed file') : counted(u.files, 'file outside a repo', 'files outside a repo')
  const work = together(
    [
      u.commits && counted(u.commits, 'commit'),
      u.elsewhere && counted(u.elsewhere, 'commit on another branch', 'commits on other branches'),
      u.stashes && counted(u.stashes, 'stash', 'stashes'),
      u.files && files,
    ].filter((x) => typeof x === 'string'),
  )
  return { folder: u.folder.replace(/^\/root(?=\/|$)/, '~'), work }
}

function MoveAsk(props: {
  p: Project
  from?: Machine
  old: string
  to: string
  arriving: string
  waiting: boolean
  onMove: () => void
  onStay: () => void
}) {
  const [left, { refetch }] = createResource(() => call({ op: 'unpushed_work', project: props.p.id }))
  const open = () => Object.values(state.threads).filter((t) => t.machine === props.from?.id && !t.settled_at && !t.hidden_at)
  const follow = () => {
    const n = open().length
    if (!n) return ''
    const busy = open().some((t) => t.status === 'running' || t.status === 'starting' || t.status === 'waiting')
    return ` ${n === 1 ? 'The open thread goes' : `The ${n} open threads go`} there too${busy ? ', once nothing is working or waiting on you' : ''}.`
  }
  const lost = () => (left.error ? [] : (left() ?? []))
  const checked = () => !left.loading && !left.error
  const clean = () => checked() && !lost().length
  return (
    <div class="mt-3 flex flex-col items-start gap-2 text-[12.5px]" role="group" aria-label={`Move to ${props.to}`}>
      <p>
        {props.arriving}.{follow()} Then the {props.old} one is deleted.
      </p>
      <Switch>
        <Match when={left.loading}>
          <p class="text-mute" role="status">
            Checking the {props.old} machine for work that isn’t pushed…
          </p>
        </Match>
        <Match when={left.error}>
          <p class="text-warn">
            Corra couldn’t check it for work that isn’t pushed: {errorText(left.error)}{' '}
            <button data-ui="button" type="button" class="underline underline-offset-2" onClick={() => void refetch()}>
              Check again
            </button>
          </p>
        </Match>
        <Match when={clean()}>
          <p class="text-mute">
            Everything in its project folder is pushed. Files Git ignores and files elsewhere on it are deleted with it.
          </p>
        </Match>
        <Match when={lost().length}>
          <div>
            <p class="text-warn">This isn’t pushed, and is lost if you move now:</p>
            <ul class="mt-1">
              <For each={lost().map(where)}>
                {(w) => (
                  <li>
                    {w.work} in <span class="font-mono text-[12px] [overflow-wrap:anywhere]">{w.folder}</span>
                  </li>
                )}
              </For>
            </ul>
          </div>
        </Match>
      </Switch>
      <span class="inline-flex flex-wrap items-center gap-1">
        <Btn
          small
          kind={left.loading ? 'plain' : clean() ? 'primary' : 'danger'}
          class="max-md:h-10"
          disabled={props.waiting || left.loading}
          onClick={() => props.onMove()}
        >
          {left.loading || clean() ? `Move to ${props.to}` : 'Move anyway'}
        </Btn>
        <Btn small kind="ghost" class="max-md:h-10" onClick={() => props.onStay()}>
          Stay
        </Btn>
      </span>
    </div>
  )
}

function MachineLine(props: { p: Project; machine?: Machine; stage?: string; act: Action; update: (fields: Fields) => Promise<boolean> }) {
  const [open, setOpen] = createSignal(false)
  const places = createMemo(() => projectPlaces())
  const provider = () => providerOf(props.p.provider)
  const makes = () => !!provider()?.creates_machines
  const placeKey = () => (makes() ? props.p.provider : `machine:${props.p.default_machine}`)
  const kinds = () => (makes() ? (provider()?.kinds ?? []) : [])
  const kind = () => (makes() ? kindOf(props.p.provider, props.p.kind) : undefined)
  const waiting = () => props.act.busy() || !!props.stage
  const name = () => places().find((x) => x.key === placeKey())?.label ?? providerLabel(props.p.provider)
  const detail = () => {
    if (!makes()) return 'Your computer'
    if (!kind()) return 'Its server was removed'
    const wanted = kind()?.limits && sizeLabel(fitSize(kind()!.limits!, props.p.size))
    return [kind()?.label, sizeNow() ?? wanted].filter(Boolean).join(' · ') || undefined
  }
  const sizeNow = () => (kind()?.limits && props.machine?.provider === props.p.provider ? sizeLabel(props.machine.size) : undefined)
  const sizeNext = () => {
    const wanted = kind()?.limits && sizeLabel(fitSize(kind()!.limits!, props.p.size))
    return sizeNow() && wanted && wanted !== sizeNow() ? `It has ${sizeNow()} now.` : undefined
  }
  const versions = () => (props.machine ? agentVersions(props.machine, state.harnesses) : [])
  const facts = () => {
    const m = props.machine
    if (!m) return makes() ? 'Wake it or start a thread to make its machine.' : 'Its computer is gone. Pick another place to run.'
    return [
      diskText(m),
      m.status === 'offline' && m.last_seen ? seenAgo(m.last_seen) : '',
      makes() ? `sleeps after ${minutesText(state.settings?.idle_minutes ?? 15)} idle` : 'Corra never starts or stops it',
    ]
      .filter(Boolean)
      .join(' · ')
      .replace(/^[a-z]/, (first) => first.toUpperCase())
  }
  const power = () => {
    if (!makes()) return undefined
    const m = props.machine
    if (!m || m.status === 'asleep' || m.status === 'failed') return { label: 'Wake', op: 'wake_project' as const }
    return isAwake(m) ? { label: 'Sleep now', op: 'sleep_project' as const } : undefined
  }
  const powerButton = (className: string) => (
    <Show when={power()}>
      {(to) => (
        <Btn
          small
          class={`max-md:h-10 ${className}`}
          disabled={waiting()}
          onClick={() => {
            const op = to().op
            void props.act.run(() => call({ op, project: props.p.id }))
          }}
        >
          {to().label}
        </Btn>
      )}
    </Show>
  )
  const move = (key: string) =>
    void props.update(
      key.startsWith('machine:')
        ? { provider: state.machines[key.slice(8)]?.provider ?? 'existing', default_machine: key.slice(8) }
        : { provider: key },
    )
  const [movingTo, setMovingTo] = createSignal<ProjectPlace>()
  const pick = (key: string) => {
    const old = props.machine
    if (key === placeKey()) return setMovingTo(undefined)
    if (old && !paired(old.provider) && key !== old.provider) setMovingTo(places().find((x) => x.key === key))
    else move(key)
  }
  const [movingKind, setMovingKind] = createSignal<KindInfo>()
  const pickKind = (name: string) => {
    if (name === kind()?.name) return setMovingKind(undefined)
    const to = kinds().find((k) => k.name === name)
    if (props.machine && to && !provider()?.kinds_share_disk) setMovingKind(to)
    else void props.update({ kind: name })
  }
  const goal = (to: ProjectPlace) => (to.provider === 'server' ? (providerOf('server')?.kinds[0]?.label ?? to.label) : to.label)
  const arriving = (to: ProjectPlace) => {
    if (to.provider === 'server') return `New threads start on ${goal(to)}`
    const limits = kindOf(to.provider, undefined)?.limits
    const size = limits && parseSize(fitSize(limits, props.p.size_chosen ? props.p.size : undefined))
    const sized = size ? ` with ${cpuLabel(size.cpu)} and ${size.memory_gb} GB` : ''
    return paired(to.provider) ? `New threads run on ${to.label}` : `New threads start on a new ${to.label} machine${sized}`
  }
  return (
    <div class="[&>*:first-child]:rounded-t-[inherit] [&>*:last-child]:rounded-b-[inherit]">
      <Fold
        icon={<ProviderIcon provider={props.machine?.provider ?? props.p.provider} size={17} />}
        name={name()}
        detail={detail()}
        value={
          <MachineStanding
            machine={props.machine}
            missing={makes() ? undefined : 'Gone'}
            warning={versions().some((v) => v.failed) ? 'an agent’s update failed' : undefined}
          />
        }
        action={powerButton('max-sm:hidden')}
        problem={props.act.error()}
        open={open()}
        onToggle={() => setOpen(!open())}
      >
        <div class={panel}>
          <div class="flex flex-wrap items-center gap-1.5">
            <PlaceAndKindPicker
              places={places()}
              selectedPlace={placeKey()}
              fallbackLabel={name()}
              onSelectPlace={pick}
              kinds={kinds()}
              selectedKind={kind()}
              onSelectKind={pickKind}
            />
            <Show when={kind()?.limits}>
              {(limits) => (
                <SizePicker
                  limits={limits()}
                  size={props.p.size}
                  diskGb={props.p.disk_gb}
                  onChange={(size) => void props.update({ size })}
                  onDiskChange={(disk_gb) => void props.update({ disk_gb })}
                />
              )}
            </Show>
          </div>
          <Show when={movingKind()}>
            {(to) => (
              <MoveAsk
                p={props.p}
                from={props.machine}
                old={kindOf(props.machine?.provider ?? '', props.machine?.kind)?.label ?? 'old'}
                to={to().label}
                arriving={`New threads start on a new ${to().label} machine`}
                waiting={waiting()}
                onMove={() => {
                  void props.update({ kind: to().name })
                  setMovingKind(undefined)
                }}
                onStay={() => setMovingKind(undefined)}
              />
            )}
          </Show>
          <Show when={movingTo()}>
            {(to) => (
              <MoveAsk
                p={props.p}
                from={props.machine}
                old={providerLabel(props.machine?.provider)}
                to={goal(to())}
                arriving={arriving(to())}
                waiting={waiting()}
                onMove={() => {
                  move(to().key)
                  setMovingTo(undefined)
                }}
                onStay={() => setMovingTo(undefined)}
              />
            )}
          </Show>
          <Show when={!movingTo() && !movingKind() && makes() && (provider()?.billed || provider()?.changes)}>
            <p class="mt-2 text-[12.5px] text-mute">
              {sizeNext()} {provider()?.billed} {provider()?.changes}
            </p>
          </Show>
        </div>
        <div class={`${panel} text-[12.5px] text-mute`}>
          <p class="tabular-nums">{facts()}</p>
          <Show when={versions().length}>
            <p class="mt-1 tabular-nums">
              <For each={versions()}>
                {(v, i) => (
                  <>
                    {i() ? ' · ' : ''}
                    <span title={v.title}>
                      {v.name}
                      <Show when={v.note}>
                        {', '}
                        <span classList={{ 'text-warn': v.failed }}>{v.note}</span>
                      </Show>
                    </span>
                  </>
                )}
              </For>
            </p>
          </Show>
          <div class="mt-2.5 flex flex-wrap items-center gap-2 empty:hidden">
            {powerButton('sm:hidden')}
            <Show when={props.machine?.update_pending}>
              <UpdateRunner machine={props.machine!} disabled={waiting()} run={props.act.run} />
            </Show>
            <Show when={props.machine && makes()}>
              <DeleteMachine
                machine={props.machine}
                class={`max-md:h-10 ${props.machine?.update_pending ? '' : 'sm:-ml-2.5'}`}
                disabled={waiting()}
                detail="Deletes the machine and its saved disk. Anything not pushed is lost. The next message or Wake starts a fresh one."
                run={props.act.run}
                remove={(anyway) => call({ op: 'reset_machine', project: props.p.id, anyway })}
              />
            </Show>
          </div>
        </div>
      </Fold>
      <MachineTrouble machine={props.stage || props.act.error() ? undefined : props.machine} />
      <Show when={props.stage}>
        <div class="flex items-center gap-3 border-t border-line px-4 py-2.5 text-[12.5px] text-mute" role="status">
          <span class="flex w-5 shrink-0 justify-center">
            <span class="size-2 rounded-full bg-accent pulse" />
          </span>
          {props.stage}
        </div>
      </Show>
    </div>
  )
}

function Repos(props: { p: Project; busy: boolean; run: Run }) {
  const [open, setOpen] = createSignal(false)
  const names = () => props.p.repos.map((r) => r.github ?? r.name)
  return (
    <Fold
      name={names().length === 1 ? 'Repo' : 'Repos'}
      detail={names().length ? <span class="font-mono text-[12px]">{names().join(', ')}</span> : 'None'}
      open={open()}
      onToggle={() => setOpen(!open())}
    >
      <div class="flex flex-col gap-2 px-4 py-3">
        <Show when={props.p.repos.length}>
          <div class="flex flex-wrap items-center gap-1.5">
            <For each={props.p.repos}>
              {(r) => (
                <span class="inline-flex h-8 max-w-full items-center gap-1 rounded-md bg-ink/[0.05] pr-1 pl-2 font-mono text-[12px] max-md:h-10">
                  <span class="min-w-0 truncate">{r.github ?? r.name}</span>
                  <button
                    data-ui="button"
                    type="button"
                    aria-label={`Remove ${r.github ?? r.name}`}
                    title="Remove repo"
                    disabled={props.busy}
                    class="flex size-6 shrink-0 items-center justify-center rounded-sm text-faint hover:text-ink"
                    onClick={() => void props.run(() => call({ op: 'remove_repo', project: props.p.id, name: r.name }))}
                  >
                    <X size={12} />
                  </button>
                </span>
              )}
            </For>
          </div>
        </Show>
        <RepoPicker
          placeholder={props.p.repos.length ? 'Add another repo' : 'Add a repo'}
          exclude={names()}
          onPick={(r) => void props.run(() => call({ op: 'add_repo', project: props.p.id, github: r }))}
        />
      </div>
    </Fold>
  )
}

function SetupRun(props: {
  log?: SetupLog
  unread?: string
  onRead: () => void
  stage?: string
  held: boolean
  busy: boolean
  onRun: () => Promise<boolean>
}) {
  const [open, setOpen] = createSignal(false)
  createEffect(() => {
    if (props.log?.ok === false) setOpen(true)
  })
  const standing = () => {
    const log = props.log
    if (props.held) return <Dot tone="warn" text="An agent changed the script" />
    if (!log && props.unread) return <Dot tone="warn" text="Couldn’t be read" />
    if (!log) return <Dot tone="off" text="Not run yet" />
    return <Dot tone={log.ok ? 'ok' : 'bad'} text={`${log.ok ? 'Worked' : 'Failed'} ${agoText(log.at)}`} />
  }
  return (
    <Fold
      name="Last setup"
      detail={standing()}
      action={
        <Btn small kind="ghost" class="max-md:h-10" disabled={props.busy || !!props.stage} onClick={() => void props.onRun()}>
          {props.log && !props.held ? 'Run again' : 'Run it'}
        </Btn>
      }
      open={open()}
      onToggle={() => setOpen(!open())}
    >
      <div class="px-4 py-3">
        <p class="text-[12.5px] text-mute">
          {props.held
            ? 'This is your own computer, so the new script waits for you. Read it above, then run it.'
            : 'Clones the repos, installs the tools they name and runs the setup script. A change applies at once on an awake machine, or at its next wake.'}
        </p>
        <Show when={!props.held && props.log}>{(log) => <LogBox class="mt-2.5" text={log().log.trim() || 'No output recorded.'} />}</Show>
        <Show when={!props.log && props.unread}>
          {(why) => (
            <p class="mt-2.5 flex flex-wrap items-center gap-x-3 gap-y-2 text-[12.5px] text-warn">
              {why()}
              <Btn small class="max-md:h-10" onClick={() => props.onRead()}>
                Try again
              </Btn>
            </p>
          )}
        </Show>
      </div>
    </Fold>
  )
}

function Manager(props: { p: Project; busy: boolean; set: (trusted: boolean) => Promise<boolean> }) {
  const [open, setOpen] = createSignal(false)
  return (
    <Fold name="Can manage Corra" value={props.p.trusted ? 'On' : 'Off'} open={open()} onToggle={() => setOpen(!open())}>
      <div class="px-4 py-3 text-[12.5px] text-mute">
        <p>
          Makes this a manager project. Its agents push to every repo without asking, get gh signed in as the hub's GitHub account on
          machines running only manager threads, and control projects, machines, env vars, every agent's settings and every thread.
        </p>
        <div class="mt-2.5">
          <Show
            when={props.p.trusted}
            fallback={
              <InlineConfirm
                label="Let it manage Corra"
                kind="plain"
                class="max-md:h-10"
                disabled={props.busy}
                confirmLabel={`Yes, let ${props.p.name} manage Corra`}
                onConfirm={() => props.set(true)}
              />
            }
          >
            <Btn small class="max-md:h-10" disabled={props.busy} onClick={() => void props.set(false)}>
              Turn off
            </Btn>
          </Show>
        </div>
      </div>
    </Fold>
  )
}
