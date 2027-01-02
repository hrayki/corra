import { Show, createEffect, createSignal, untrack } from 'solid-js'
import ArrowLeft from 'lucide-solid/icons/arrow-left'
import ChevronDown from 'lucide-solid/icons/chevron-down'
import Plus from 'lucide-solid/icons/plus'
import { useAction } from '../lib/action'
import { paired, providerLabel } from '../lib/catalog'
import { changeThread } from '../lib/changeThread'
import { listed } from '../lib/format'
import { projectMachine } from '../lib/machines'
import { changeManagerHome, changeManagerRules, endManager, makeManager, managerHome, managersIn, projectList } from '../lib/managers'
import { mcpOfThread } from '../lib/mcp'
import { go, replaceRoute } from '../lib/nav'
import { prefs } from '../lib/prefs'
import { href } from '../lib/route'
import { hubConnected, state, synced } from '../lib/state'
import type { Project } from '../proto/Project'
import type { Thread } from '../proto/Thread'
import { Btn } from './controls'
import { NameTile, ProjectIcon } from './icons'
import { Card, Fold, Line, Problem, Section } from './kit'
import { PlacePicker, managerPlaces, placeNow, type Place } from './ManagerParts'
import { McpFold } from './Mcp'
import { Menu } from './menus'
import { NameField } from './NameField'
import { formPill } from './ProjectForm'
import { LeaveAsk, MachineLine, SetupRun, useSetup, type Fields } from './ProjectMachine'
import { TextBox, hasUnsaved } from './SetupFields'
import { SetupLines } from './SetupLines'

export function ManagerPage(props: { id: string }) {
  const t = () => state.threads[props.id] as Thread | undefined
  const home = () => managerHome(t())
  createEffect(() => {
    if (t() && !home()) replaceRoute({ kind: 'thread', id: props.id })
  })
  return (
    <div class="min-h-0 flex-1 overflow-y-auto">
      <div class="mx-auto max-w-2xl px-4 pt-4 pb-16 sm:px-6 md:pt-10">
        <Show when={t()} fallback={<p class="text-[13.5px] text-mute">{synced() ? 'This manager isn’t on the hub.' : 'Loading'}</p>}>
          {(t) => (
            <>
              <div class="mb-5 flex items-center gap-2">
                <a
                  href={href({ kind: 'thread', id: props.id })}
                  data-nav="back"
                  aria-label="Back to the chat"
                  title="Back to the chat"
                  class="-ml-1 flex size-10 shrink-0 items-center justify-center rounded-lg text-mute hover:bg-ink/5 hover:text-ink"
                >
                  <ArrowLeft size={18} />
                </a>
                <h1 class="flex min-w-0 items-center gap-2 text-[20px] font-semibold tracking-tight">
                  <NameTile name={t().title} size={24} class="shrink-0" />
                  <span class="truncate" title={t().title}>
                    {t().title}
                  </span>
                </h1>
              </div>
              <div class="space-y-7">
                <Card>
                  <Line name="Name">
                    <NameField label="Name" name={t().title} save={(title) => changeThread(props.id, { title })} />
                  </Line>
                  <Rules t={t()} />
                  <Servers t={t()} />
                </Card>
                <Show when={home()}>
                  {(home) => (
                    <>
                      <Home t={t()} home={home()} />
                      <TurnBack t={t()} home={home()} />
                    </>
                  )}
                </Show>
              </div>
            </>
          )}
        </Show>
      </div>
    </div>
  )
}

function Rules(props: { t: Thread }) {
  const scope = () => `manager:${props.t.id}:rules`
  const [open, setOpen] = createSignal(untrack(() => hasUnsaved(scope())))
  const { run, busy, error } = useAction()
  const rules = () => props.t.rules ?? ''
  const first = () =>
    rules()
      .trim()
      .split('\n')[0]
      .replace(/^#+\s*/, '')
  return (
    <Fold
      name="Rules"
      detail={first() || 'None'}
      value={
        <Show when={!open() && hasUnsaved(scope())}>
          <span class="text-warn">Not saved</span>
        </Show>
      }
      problem={error()}
      open={open()}
      onToggle={() => setOpen(!open())}
    >
      <div class="px-4 py-3">
        <TextBox
          label="Rules"
          value={rules()}
          rows={6}
          placeholder="Keep an eye on my projects and tell me what needs me."
          scope={scope()}
          busy={busy()}
          onSave={(text) => run(() => changeManagerRules(props.t.id, text))}
        />
        <p class="mt-1.5 text-[12.5px] text-mute">It reads these before anything else. Only this manager gets them.</p>
      </div>
    </Fold>
  )
}

function Servers(props: { t: Thread }) {
  const [open, setOpen] = createSignal(false)
  return (
    <McpFold
      to={{ thread: props.t.id }}
      has={mcpOfThread(props.t).map((h) => h.server)}
      about="Only this manager gets them. Change or remove one in Settings › Accounts."
      open={open()}
      onToggle={() => setOpen(!open())}
    />
  )
}

const cloud = (home: Project) => !paired(home.provider)

const leaves = (t: Thread, home: Project) => {
  const machine = projectMachine(home)
  const last = !managersIn(home.id, t.id).length
  const stay = last ? undefined : 'Files it didn’t push stay on the shared machine.'
  return {
    checks: last && cloud(home) && !!machine,
    old: providerLabel(home.provider),
    kept: cloud(home) ? stay : machine && `Its files stay on ${machine.name}.`,
  }
}

function Home(props: { t: Thread; home: Project }) {
  const machineAct = useAction()
  const setup = useSetup(() => props.home)
  const { run, runEach, busy, error } = useAction()
  const send = async (fields: Fields) => {
    await changeManagerHome(props.home.id, fields)
    void setup.runtime.ask()
  }
  const from = () => leaves(props.t, props.home)
  const others = () => managersIn(props.home.id, props.t.id).map((t) => t.title)
  const [to, setTo] = createSignal<Place>()
  const pick = (p: Place) => setTo(p.key === placeNow(props.home).key ? undefined : p)
  const moves = (p: Place) =>
    p.home
      ? `${props.t.title} moves to ${p.goal} and uses the env vars and setup script there.`
      : `${props.t.title} moves to ${p.goal}, with the same env vars and setup script.`
  const move = (p: Place) => {
    const { id, env, script } = props.home
    setTo(undefined)
    void machineAct.run(async () => {
      if (!p.home && !others().length) {
        await changeManagerHome(
          id,
          p.to.on === 'new' ? { provider: p.to.provider, kind: p.to.kind } : { provider: p.provider, default_machine: p.key },
        )
        return
      }
      const moved = await makeManager(props.t.id, p.to)
      if (!p.home && (env.length || script)) await changeManagerHome(moved.project, { env, script })
    })
  }
  return (
    <Section
      title="Machine"
      hint={
        others().length
          ? `${listed(others())} ${others().length > 1 ? 'use' : 'uses'} this machine, its env vars and setup script too.`
          : ''
      }
    >
      <Card>
        <MachineLine
          p={props.home}
          machine={projectMachine(props.home)}
          stage={setup.stage()}
          act={machineAct}
          update={(fields) => machineAct.runEach(() => send(fields))}
          manager={{
            picker: () => <PlacePicker places={managerPlaces(props.home)} place={placeNow(props.home)} onPick={pick} />,
            asking: () => !!to(),
            ask: () => (
              <Show when={to()} keyed>
                {(p) => (
                  <div class="mt-3">
                    <LeaveAsk
                      label={`Move to ${p.goal}`}
                      says={`${moves(p)}${from().checks ? ` Then the ${from().old} machine is deleted.` : ''}`}
                      project={props.home.id}
                      {...from()}
                      go="Move"
                      anyway="Move anyway"
                      stay="Stay"
                      waiting={machineAct.busy()}
                      onGo={() => move(p)}
                      onStay={() => setTo(undefined)}
                    />
                  </div>
                )}
              </Show>
            ),
          }}
        />
        <SetupLines
          parts={['env', 'script']}
          setup={props.home}
          saving={{ scope: `project:${props.home.id}`, busy: busy(), save: (fields) => runEach(() => send(fields)) }}
          onChange={(change) => void runEach(() => send(change))}
        >
          <Show when={props.home.script || setup.log()?.ok === false}>
            <SetupRun
              log={setup.log()}
              unread={setup.unread()}
              onRead={() => void setup.runtime.ask()}
              stage={setup.stage()}
              held={props.home.script_by === 'agent' && !cloud(props.home)}
              busy={busy()}
              onRun={() => run(() => setup.again())}
            />
          </Show>
        </SetupLines>
      </Card>
      <Problem text={error()} />
    </Section>
  )
}

function TurnBack(props: { t: Thread; home: Project }) {
  const [asking, setAsking] = createSignal(false)
  const { run, busy, error } = useAction()
  const projects = () => projectList().sort((a, b) => a.name.localeCompare(b.name))
  const [into, setInto] = createSignal<string>()
  const project = () =>
    projects().find((p) => p.id === into()) ?? projects().find((p) => p.name === prefs.lastProject.get()) ?? projects()[0]
  const from = () => leaves(props.t, props.home)
  const loses = () => listed([...(props.t.rules ? ['rules'] : []), ...(props.home.env.length ? ['env vars'] : [])])
  return (
    <Show
      when={asking()}
      fallback={
        <Btn small kind="ghost" class="-ml-1.5 max-md:h-10" disabled={!hubConnected()} onClick={() => setAsking(true)}>
          Turn back into a thread
        </Btn>
      }
    >
      <div ref={(el) => queueMicrotask(() => el.scrollIntoView({ block: 'nearest' }))} class="flex flex-col items-start gap-2.5 px-1">
        <div class="flex max-w-full flex-wrap items-center gap-1.5">
          <span class="mr-1 text-[13px]">Turn back into a thread in</span>
          <Menu
            label="Project"
            class={`${formPill} max-w-full max-md:h-10`}
            items={[
              ...projects().map((p) => ({
                label: p.name,
                icon: <ProjectIcon project={p} size={14} />,
                checked: p.id === project()?.id,
                onSelect: () => setInto(p.id),
              })),
              'sep' as const,
              { label: 'New project…', icon: <Plus size={14} />, onSelect: () => go({ kind: 'new-project' }) },
            ]}
          >
            <ProjectIcon project={project()} size={14} />
            <span class="truncate">{project()?.name ?? 'Pick a project'}</span>
            <ChevronDown size={13} class="shrink-0 text-faint" />
          </Menu>
        </div>
        <LeaveAsk
          label="Turn back into a thread"
          says={`It keeps its history. It stops managing Corra${loses() && ` and loses its ${loses()}`}.${from().checks ? ` Its ${from().old} machine is deleted.` : ''}`}
          project={props.home.id}
          {...from()}
          go="Turn back"
          anyway="Turn back anyway"
          stay="Cancel"
          waiting={busy() || !project()}
          onGo={() => void run(() => endManager(props.t.id, project().id))}
          onStay={() => setAsking(false)}
        />
        <Problem text={error()} />
      </div>
    </Show>
  )
}
