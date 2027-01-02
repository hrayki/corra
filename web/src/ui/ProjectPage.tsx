import { For, Show, createMemo, createSignal, type JSX } from 'solid-js'
import { produce } from 'solid-js/store'
import ArrowLeft from 'lucide-solid/icons/arrow-left'
import Plus from 'lucide-solid/icons/plus'
import X from 'lucide-solid/icons/x'
import { setState, state, synced } from '../lib/state'
import { putProject } from '../lib/model'
import { call } from '../lib/transport'
import type { Project } from '../proto/Project'
import { providerOf } from '../lib/catalog'
import { projectMachine } from '../lib/machines'
import { projectIconPng } from '../lib/projectIcon'
import { href } from '../lib/route'
import { goUp } from '../lib/nav'
import { errorText, useAction } from '../lib/action'
import { Btn, InlineConfirm } from './controls'
import { ProjectIcon } from './icons'
import { Card, Fold, Line, Problem, Section } from './kit'
import { NameField } from './NameField'
import { MachineLine, SetupRun, useSetup, type Fields } from './ProjectMachine'
import { RepoPicker } from './RepoPicker'
import { SetupLines } from './SetupLines'
import { families } from '../lib/lists'
import { ThreadLine } from './ThreadLine'

const NEWEST = 5
const SETTLED_PAGE = 20

export function ProjectPage(props: { id: string }) {
  const p = () => {
    const found = state.projects[props.id] as Project | undefined
    return found?.trusted ? undefined : found
  }
  const setup = useSetup(p)
  const { run, runEach, busy, error } = useAction()
  const iconAction = useAction()
  const machineAction = useAction()
  let iconInput: HTMLInputElement | undefined

  const send = async (fields: Fields) => {
    await call({ op: 'update_project', project: props.id, ...fields })
    void setup.runtime.ask()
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
                  <MachineLine p={project()} machine={machine()} stage={setup.stage()} act={machineAction} update={updateMachine} />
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
                      project={props.id}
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
                        log={setup.log()}
                        unread={setup.unread()}
                        onRead={() => void setup.runtime.ask()}
                        stage={setup.stage()}
                        held={project().script_by === 'agent' && !makes()}
                        busy={busy()}
                        onRun={() => run(setup.again)}
                      />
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

type Run = (f: () => Promise<unknown>) => Promise<boolean>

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
