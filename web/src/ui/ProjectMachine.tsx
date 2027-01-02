import { For, Match, Show, Switch, createEffect, createMemo, createResource, createSignal, type JSX } from 'solid-js'
import { state } from '../lib/state'
import { createKept } from '../lib/kept'
import { call } from '../lib/transport'
import type { KindInfo } from '../proto/KindInfo'
import type { Machine } from '../proto/Machine'
import type { Project } from '../proto/Project'
import type { SetupLog } from '../proto/SetupLog'
import type { Unpushed } from '../proto/Unpushed'
import { agoText, listed, minutesText } from '../lib/format'
import { cpuLabel, fitSize, kindOf, paired, parseSize, providerLabel, providerOf, sizeLabel } from '../lib/catalog'
import { diskText, isAwake, seenAgo } from '../lib/machines'
import { homeName, managersIn } from '../lib/managers'
import { agentVersions } from '../lib/agentversions'
import { errorText, type Action } from '../lib/action'
import type { CallOf } from '../lib/reply'
import { Btn } from './controls'
import { ProviderIcon } from './icons'
import { Fold } from './kit'
import { LogBox } from './LogBox'
import { DeleteMachine, MachineStanding, MachineTrouble, UpdateRunner } from './MachineParts'
import { PlaceAndKindPicker, SizePicker, projectPlaces, type ProjectPlace } from './ProjectForm'
import { counted } from './settings/shared'
import { Dot } from './status'

export function useSetup(project: () => Project | undefined) {
  const runtime = createKept(
    'project-setup',
    () => project() && { project: project()!.id },
    (a) => call({ op: 'project_setup_log', project: a.project }),
    { again: () => [project()?.env.join(',')] },
  )
  const live = () => state.projectStatus[project()?.id ?? '']
  return {
    runtime,
    stage: () => live()?.stage ?? runtime.value()?.stage,
    log: () => (live()?.setups ?? runtime.value()?.setups)?.[0],
    unread: () => (runtime.value() || !runtime.error() ? undefined : errorText(runtime.error())),
    again: () => call({ op: 'rerun_setup', project: project()!.id }),
  }
}

export type Fields = Omit<CallOf<'update_project'>, 'op' | 'project'>

const panel = 'px-4 py-3 sm:pl-[var(--indent,1rem)]'

const where = (u: Unpushed) => {
  const files = u.repo ? counted(u.files, 'changed file') : counted(u.files, 'file outside a repo', 'files outside a repo')
  const work = listed(
    [
      u.commits && counted(u.commits, 'commit'),
      u.elsewhere && counted(u.elsewhere, 'commit on another branch', 'commits on other branches'),
      u.stashes && counted(u.stashes, 'stash', 'stashes'),
      u.files && files,
    ].filter((x) => typeof x === 'string'),
  )
  return { folder: u.folder.replace(/^\/root(?=\/|$)/, '~'), work }
}

export function LeaveAsk(props: {
  label: string
  says: JSX.Element
  project: string
  checks: boolean
  old: string
  kept?: string
  go: string
  anyway: string
  stay: string
  waiting: boolean
  onGo: () => void
  onStay: () => void
}) {
  const [left, { refetch }] = createResource(
    () => props.checks && props.project,
    (project) => call({ op: 'unpushed_work', project }),
  )
  const lost = () => (left.error ? [] : (left() ?? []))
  const clean = () => !left.loading && !left.error && !lost().length
  return (
    <div class="flex flex-col items-start gap-2 text-[12.5px]" role="group" aria-label={props.label}>
      <p>{props.says}</p>
      <Switch>
        <Match when={!props.checks}>
          <Show when={props.kept}>
            <p class="text-mute">{props.kept}</p>
          </Show>
        </Match>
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
            Everything in its {state.projects[props.project]?.trusted ? '' : 'project '}folder is pushed. Files Git ignores and files
            elsewhere on it are deleted with it.
          </p>
        </Match>
        <Match when={lost().length}>
          <div>
            <p class="text-warn">This isn’t pushed, and is lost if you go on:</p>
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
          onClick={() => props.onGo()}
        >
          {left.loading || clean() ? props.go : props.anyway}
        </Btn>
        <Btn small kind="ghost" class="max-md:h-10" onClick={() => props.onStay()}>
          {props.stay}
        </Btn>
      </span>
    </div>
  )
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
  const open = () => Object.values(state.threads).filter((t) => t.machine === props.from?.id && !t.settled_at && !t.hidden_at)
  const follow = () => {
    const n = open().length
    if (!n || props.p.trusted) return ''
    const busy = open().some((t) => t.status === 'running' || t.status === 'starting' || t.status === 'waiting')
    return ` ${n === 1 ? 'The open thread goes' : `The ${n} open threads go`} there too${busy ? ', once nothing is working or waiting on you' : ''}.`
  }
  return (
    <div class="mt-3">
      <LeaveAsk
        label={`Move to ${props.to}`}
        says={`${props.arriving}.${follow()} Then the ${props.old} one is deleted.`}
        project={props.p.id}
        checks
        old={props.old}
        go={`Move to ${props.to}`}
        anyway="Move anyway"
        stay="Stay"
        waiting={props.waiting}
        onGo={() => props.onMove()}
        onStay={() => props.onStay()}
      />
    </div>
  )
}

export function MachineLine(props: {
  p: Project
  machine?: Machine
  stage?: string
  act: Action
  update: (fields: Fields) => Promise<boolean>
  manager?: { picker: () => JSX.Element; asking: () => boolean; ask: () => JSX.Element }
}) {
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
    if (!m)
      return makes()
        ? `Wake it or ${props.p.trusted ? 'send a message' : 'start a thread'} to make its machine.`
        : 'Its computer is gone. Pick another place to run.'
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
            {props.manager?.picker()}
            <PlaceAndKindPicker
              places={props.manager ? [] : places()}
              selectedPlace={props.manager ? undefined : placeKey()}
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
                arriving={`${props.p.trusted ? `${homeName(props.p.id)} ${managersIn(props.p.id).length > 1 ? 'move' : 'moves'} to` : 'New threads start on'} a new ${to().label} machine`}
                waiting={waiting()}
                onMove={() => {
                  void props.update({ kind: to().name })
                  setMovingKind(undefined)
                }}
                onStay={() => setMovingKind(undefined)}
              />
            )}
          </Show>
          {props.manager?.ask()}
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
          <Show when={!movingTo() && !movingKind() && !props.manager?.asking() && makes() && (provider()?.billed || provider()?.changes)}>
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

export function SetupRun(props: {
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
