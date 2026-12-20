import { For, Show, createEffect, createMemo, createResource, createSignal } from 'solid-js'
import { produce } from 'solid-js/store'
import ArrowLeft from 'lucide-solid/icons/arrow-left'
import ChevronDown from 'lucide-solid/icons/chevron-down'
import ChevronRight from 'lucide-solid/icons/chevron-right'
import Play from 'lucide-solid/icons/play'
import Moon from 'lucide-solid/icons/moon'
import RotateCw from 'lucide-solid/icons/rotate-cw'
import Plus from 'lucide-solid/icons/plus'
import KeyRound from 'lucide-solid/icons/key-round'
import ImageUp from 'lucide-solid/icons/image-up'
import X from 'lucide-solid/icons/x'
import { backgroundOn, setState, state, synced } from '../lib/state'
import { putProject } from '../lib/model'
import { call } from '../lib/transport'
import type { Project } from '../proto/Project'
import { agoText } from '../lib/format'
import { diskRange, kindOf, providerLabel, providerOf } from '../lib/catalog'
import { RepoPicker } from './RepoPicker'
import { Btn } from './controls'
import { Menu } from './menus'
import { ProjectIcon, ProviderIcon } from './icons'
import { InlineConfirm } from './controls'
import { attach, envSecrets, savedEnv } from '../lib/envs'
import { isAwake, machineLook, projectMachine, seenAgo } from '../lib/machines'
import { toneText } from '../lib/status'
import { agentVersions } from '../lib/agentversions'
import { ThreadLine } from './ThreadLine'
import { LimitPicker, MainAndTagsPicker, projectPlaces } from './ProjectForm'
import { NamesInput, SETUP_HINTS, TextBox } from './SetupFields'
import { href } from '../lib/route'
import { go } from '../lib/nav'
import { errorText, useAction } from '../lib/action'
import { projectIconPng } from '../lib/projectIcon'
import type { CallOf } from '../lib/reply'

export function ProjectPage(props: { id: string }) {
  const p = () => state.projects[props.id] as Project | undefined
  const [runtime, { refetch: refetchRuntime }] = createResource(
    () => (p() ? [props.id, p()!.trusted, p()!.env.join(',')] : null),
    () => call({ op: 'project_setup_log', project: props.id }).catch(() => undefined),
  )
  const { run, busy, error } = useAction()
  const iconAction = useAction()
  const [confirming, setConfirming] = createSignal<'reset' | 'manager' | 'delete' | null>(null)
  const [logOpen, setLogOpen] = createSignal(false)
  let iconInput: HTMLInputElement | undefined

  const send = async (fields: Omit<CallOf<'update_project'>, 'op' | 'project'>) => {
    await call({ op: 'update_project', project: props.id, ...fields })
    void refetchRuntime()
  }
  const update = (fields: Omit<CallOf<'update_project'>, 'op' | 'project'>) => run(() => send(fields))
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
  const threadCount = createMemo(() => Object.values(state.threads).filter((t) => t.project === props.id).length)
  const liveStatus = () => state.projectStatus[props.id]
  const stage = () => liveStatus()?.stage ?? runtime()?.stage
  const setupLog = () => liveStatus()?.setup ?? runtime()?.setup
  createEffect(() => {
    if (setupLog()?.ok === false) setLogOpen(true)
  })

  const places = createMemo(() => projectPlaces())
  const makes = () => !!providerOf(p()?.provider)?.creates_machines
  const placeKey = () => (makes() ? p()?.provider : `machine:${p()?.default_machine}`)
  const kinds = () => providerOf(p()?.provider)?.kinds ?? []
  const kind = () => kindOf(p()?.provider, p()?.kind)
  const diskLimits = () => {
    const limits = kind()?.limits
    const project = p()
    return limits && project ? diskRange(limits, project.size) : undefined
  }
  const canWake = () => makes() && (!machine() || machine()!.status === 'asleep' || machine()!.status === 'failed')
  const canSleep = () => makes() && awake()

  const deleteProject = () =>
    run(async () => {
      await call({ op: 'delete_project', project: props.id })
      go({ kind: 'home' })
    })

  const placeLabel = () => {
    const l = places().find((x) => x.key === placeKey())?.label ?? providerLabel(p()?.provider)
    return makes() ? `${l} machine` : l
  }
  const look = () => (machine() ? machineLook(machine()!) : undefined)
  const awake = () => !!machine() && isAwake(machine()!)
  const versions = () => (machine() ? agentVersions(machine()!, state.harnesses) : [])
  const details = () => {
    const m = machine()
    if (!m) return makes() ? 'No machine yet: Wake it or start a thread to make one.' : 'Its machine is gone: pick another.'
    const parts: string[] = []
    if (m.info?.disk_used_mb) parts.push(`${(m.info.disk_used_mb / 1024).toFixed(1)} GB of disk`)
    if (m.status === 'offline' && m.last_seen) parts.push(seenAgo(m.last_seen))
    const minutes = state.settings?.idle_minutes ?? 15
    parts.push(
      makes()
        ? `sleeps after ${minutes} idle ${minutes === 1 ? 'minute' : 'minutes'}`
        : 'paired by hand, so Corra never starts or stops it',
    )
    return parts.join(' · ')
  }
  const openThreads = createMemo(() =>
    Object.values(state.threads)
      .filter((t) => t.project === props.id && !t.hidden_at && !t.settled_at)
      .sort((a, b) => b.updated_at - a.updated_at),
  )
  const settledCount = createMemo(
    () => Object.values(state.threads).filter((t) => t.project === props.id && !t.hidden_at && t.settled_at).length,
  )
  const row = 'grid grid-cols-1 gap-x-4 gap-y-1.5 border-t border-line px-4 py-3.5 first:border-t-0 sm:grid-cols-[132px_1fr]'
  const label = 'text-[13px] font-medium sm:pt-1'
  const help = 'mt-1.5 text-[12.5px] text-mute'
  const smallBtn =
    'inline-flex h-7 items-center gap-1.5 rounded-lg border border-line bg-raised px-2.5 text-[12.5px] text-ink hover:border-faint'
  const pickBtn = `${smallBtn} max-md:h-10`

  return (
    <div class="min-h-0 flex-1 overflow-y-auto">
      <div class="mx-auto max-w-2xl px-4 pt-4 pb-16 sm:px-6 md:pt-10">
        <Show when={p()} fallback={<p class="text-[13.5px] text-mute">{synced() ? "This project isn't on the hub." : 'Loading'}</p>}>
          <div class="mb-5 flex items-center gap-2">
            <a
              href={href({ kind: 'home' })}
              aria-label="Back"
              class="-ml-1 flex size-10 items-center justify-center rounded-lg text-mute hover:bg-ink/5 md:hidden"
            >
              <ArrowLeft size={18} />
            </a>
            <h1 class="flex min-w-0 items-center gap-1.5 text-[20px] font-semibold tracking-tight">
              <ProjectIcon project={p()} size={20} class="rounded-md" />
              <span class="truncate">{p()!.name}</span>
            </h1>
            <Show when={p()!.trusted}>
              <span
                class="inline-flex shrink-0 items-center gap-1 rounded-md bg-warn/10 px-1.5 py-0.5 text-[12px] font-medium text-warn"
                title="Manager: every repo, gh as the hub's GitHub account, and the tools that manage Corra"
              >
                <KeyRound size={12} />
                Manager
              </span>
            </Show>
            <a
              href={href({ kind: 'new', project: p()!.name })}
              class="ml-auto inline-flex h-9 shrink-0 items-center gap-1.5 rounded-lg bg-ink px-3 text-[13px] font-medium text-bg hover:opacity-90 max-md:h-10"
            >
              <Plus size={15} />
              New thread
            </a>
          </div>

          <div class="rounded-xl border border-line bg-raised p-4">
            <div class="flex items-start gap-3">
              <span
                class="flex size-10 shrink-0 items-center justify-center rounded-lg"
                classList={{
                  'bg-ok/10 text-ok': awake(),
                  'bg-ink/[0.05] text-mute': !awake(),
                }}
              >
                <ProviderIcon provider={machine()?.provider ?? p()?.provider ?? ''} size={18} />
              </span>
              <div class="grid min-w-0 flex-1 grid-cols-1 gap-x-3 sm:grid-cols-[1fr_auto]">
                <div class="flex min-w-0 flex-wrap items-center gap-1.5">
                  <Show when={places().length} fallback={<span class="text-[14px] font-semibold">{placeLabel()}</span>}>
                    <Menu
                      label="Where it runs"
                      class="-ml-1 inline-flex items-center gap-1 rounded-md px-1 py-0.5 text-[14px] font-semibold hover:bg-ink/5"
                      items={places().map((x) => ({
                        label: x.label,
                        icon: <ProviderIcon provider={x.provider} size={14} />,
                        checked: x.key === placeKey(),
                        onSelect: () =>
                          void update(
                            x.key.startsWith('machine:')
                              ? { provider: state.machines[x.key.slice(8)]?.provider ?? 'existing', default_machine: x.key.slice(8) }
                              : { provider: x.key },
                          ),
                      }))}
                    >
                      <span>{placeLabel()}</span>
                      <ChevronDown size={14} class="text-faint" />
                    </Menu>
                  </Show>
                  <Show when={makes() && kinds().length > 1}>
                    <Menu
                      label="Kind"
                      class={pickBtn}
                      items={kinds().map((k) => ({
                        label: k.label,
                        checked: k.name === kind()?.name,
                        onSelect: () => void update({ kind: k.name }),
                      }))}
                    >
                      <span>{kind()?.label}</span>
                      <ChevronDown size={13} class="text-faint" />
                    </Menu>
                  </Show>
                  <Show when={makes() && kind()?.limits}>
                    {(l) => (
                      <LimitPicker
                        limits={l()}
                        size={p()!.size}
                        pill={pickBtn}
                        provider={p()!.provider}
                        diskGb={p()!.disk_gb}
                        onChange={(size) => void update({ size })}
                        onDiskChange={(disk_gb) => void update({ disk_gb })}
                      />
                    )}
                  </Show>
                </div>
                <div
                  class="flex flex-wrap items-center gap-1.5 max-sm:order-last sm:col-start-2 sm:row-start-1"
                  classList={{ 'max-sm:mt-3': !!machine()?.update_pending || canWake() || canSleep() || (!!machine() && makes()) }}
                >
                  <Show when={machine()?.update_pending}>
                    <Show
                      when={backgroundOn(machine()!.id)}
                      fallback={
                        <Btn
                          kind="plain"
                          small
                          disabled={busy() || !!stage()}
                          onClick={() => void run(() => call({ op: 'update_runner', machine: machine()!.id }))}
                        >
                          <RotateCw size={13} />
                          Update runner
                        </Btn>
                      }
                    >
                      <InlineConfirm
                        label="Update runner"
                        confirmLabel="Stop background work and update"
                        danger
                        disabled={busy() || !!stage()}
                        title="Updating restarts the runner, which stops the commands and agents running in the background on this machine."
                        onConfirm={() => run(() => call({ op: 'update_runner', machine: machine()!.id }))}
                      />
                    </Show>
                  </Show>
                  <Show when={canWake()}>
                    <Btn
                      kind="plain"
                      small
                      disabled={busy() || !!stage()}
                      onClick={() => void run(() => call({ op: 'wake_project', project: props.id }))}
                    >
                      <Play size={13} />
                      Wake
                    </Btn>
                  </Show>
                  <Show when={canSleep()}>
                    <Btn
                      kind="plain"
                      small
                      disabled={busy() || !!stage()}
                      onClick={() => void run(() => call({ op: 'sleep_project', project: props.id }))}
                    >
                      <Moon size={13} />
                      Sleep now
                    </Btn>
                  </Show>
                  <Show when={machine() && makes() && confirming() !== 'reset'}>
                    <button
                      data-ui="button"
                      class="h-8 rounded-lg px-2 text-[13px] text-bad hover:bg-bad/5 disabled:opacity-40"
                      disabled={busy() || !!stage()}
                      onClick={() => setConfirming('reset')}
                    >
                      Delete machine
                    </button>
                  </Show>
                </div>
                <p class="mt-0.5 text-[12.5px] text-mute sm:col-span-2">
                  <Show when={look()}>
                    {(l) => (
                      <>
                        <span class={`font-medium ${toneText[l().tone]}`}>{l().word}</span>
                        {' · '}
                      </>
                    )}
                  </Show>
                  {details()}
                </p>
                <Show when={versions().length}>
                  <p class="num mt-0.5 text-[12px] text-faint sm:col-span-2">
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
                <Show when={makes() && (kind()?.about || kinds().length > 1 || kind()?.limits)}>
                  <p class="mt-0.5 text-[12px] text-faint sm:col-span-2">
                    {kind()?.about}
                    {!(kinds().length > 1 || kind()?.limits)
                      ? ''
                      : providerOf(p()?.provider)?.sleep_keeps_machine
                        ? ' A change to its kind or limit applies once its machine is deleted and made again.'
                        : ' A change to its kind or limit applies at its next wake.'}
                    <Show when={diskLimits()}> A bigger disk grows at its next wake; a smaller one applies to its next machine.</Show>
                  </p>
                </Show>
              </div>
            </div>
            <Show when={stage()}>
              <div class="mt-3 flex items-center gap-2.5 rounded-lg bg-panel px-3 py-2 text-[13px]">
                <span class="size-2 shrink-0 rounded-full bg-accent pulse" />
                <span>{stage()}</span>
              </div>
            </Show>
            <Show when={confirming() === 'reset'}>
              <div class="mt-3 rounded-lg border border-bad/30 bg-bad/5 p-3 text-[12.5px]">
                <p class="text-ink">
                  Delete this machine? Its disk is erased, so anything not pushed is lost. The next message or Wake starts a fresh one.
                </p>
                <div class="mt-2 flex gap-2">
                  <Btn
                    kind="danger"
                    disabled={busy()}
                    onClick={() =>
                      void run(async () => {
                        await call({ op: 'reset_machine', project: props.id })
                        setConfirming(null)
                      })
                    }
                  >
                    Delete machine
                  </Btn>
                  <Btn kind="ghost" disabled={busy()} onClick={() => setConfirming(null)}>
                    Cancel
                  </Btn>
                </div>
              </div>
            </Show>
          </div>

          <Show when={openThreads().length || settledCount()}>
            <h2 class="mt-7 mb-2 flex items-baseline gap-2 px-1 text-[13px] font-semibold">
              Threads
              <span class="num text-[12.5px] font-normal text-mute">
                {openThreads().length} open · {settledCount()} settled
              </span>
            </h2>
            <Show when={openThreads().length}>
              <div class="overflow-hidden rounded-xl border border-line bg-raised">
                <For each={openThreads()}>{(t) => <ThreadLine t={t} />}</For>
              </div>
            </Show>
          </Show>

          <h2 class="mt-7 mb-2 px-1 text-[13px] font-semibold">Settings</h2>
          <div class="overflow-hidden rounded-xl border border-line bg-raised">
            <div class={row}>
              <span class={label}>Icon</span>
              <div>
                <div class="flex flex-wrap items-center gap-2">
                  <Show when={p()!.icon}>
                    <span class="flex size-10 shrink-0 items-center justify-center rounded-lg border border-line bg-panel">
                      <ProjectIcon project={p()} size={32} />
                    </span>
                  </Show>
                  <input
                    data-ui="input"
                    ref={iconInput}
                    type="file"
                    class="sr-only"
                    aria-label="Choose icon image"
                    accept="image/png,image/jpeg,image/webp,image/svg+xml,.png,.jpg,.jpeg,.webp,.svg"
                    disabled={iconAction.busy() || busy()}
                    onChange={(e) => {
                      const input = e.currentTarget
                      const file = input.files?.[0]
                      input.value = ''
                      if (file) void changeIcon(file)
                    }}
                  />
                  <button
                    data-ui="button"
                    type="button"
                    class={smallBtn}
                    disabled={iconAction.busy() || busy()}
                    onClick={() => iconInput?.click()}
                  >
                    <ImageUp size={13} />
                    {iconAction.busy() ? 'Saving…' : p()!.icon ? 'Replace' : 'Choose image'}
                  </button>
                  <Show when={p()!.icon}>
                    <button
                      data-ui="button"
                      type="button"
                      class="h-7 rounded-lg px-2 text-[13px] text-mute hover:bg-ink/5 hover:text-ink disabled:opacity-40"
                      disabled={iconAction.busy() || busy()}
                      onClick={() => void removeIcon()}
                    >
                      Remove
                    </button>
                  </Show>
                </div>
                <p class={help}>PNG, JPEG, WebP or SVG, up to 2 MB. Saved as a 128 × 128 PNG.</p>
                <Show when={iconAction.error()}>
                  <p class="mt-1.5 text-[12.5px] text-bad">{iconAction.error()}</p>
                </Show>
              </div>
            </div>

            <div class={row}>
              <span class={label}>Repos</span>
              <div>
                <div class="flex flex-wrap items-center gap-1.5">
                  <For each={p()!.repos}>
                    {(r) => (
                      <span class="inline-flex h-7 max-w-full items-center gap-1 rounded-md bg-ink/[0.05] pr-1 pl-2 font-mono text-[12px]">
                        <span class="min-w-0 truncate">{r.github ?? r.name}</span>
                        <button
                          data-ui="button"
                          aria-label={`Remove ${r.github ?? r.name}`}
                          title="Remove repo"
                          disabled={busy()}
                          class="flex size-5 shrink-0 items-center justify-center rounded-sm text-faint hover:text-ink"
                          onClick={() => void run(() => call({ op: 'remove_repo', project: props.id, name: r.name }))}
                        >
                          <X size={12} />
                        </button>
                      </span>
                    )}
                  </For>
                </div>
                <div class="mt-2 max-w-sm">
                  <RepoPicker
                    placeholder="Add a repo"
                    exclude={p()!.repos.map((r) => r.github ?? '')}
                    onPick={(r) => void run(() => call({ op: 'add_repo', project: props.id, github: r }))}
                  />
                </div>
              </div>
            </div>

            <div class={row}>
              <span class={label}>Rules</span>
              <div>
                <TextBox
                  label="Rules"
                  mono
                  rows={5}
                  scope={`project:${props.id}:rules`}
                  value={p()!.rules}
                  busy={busy()}
                  placeholder="# How to work on this project"
                  onSave={(rules) => update({ rules })}
                />
                <p class={help}>{SETUP_HINTS.rules}</p>
              </div>
            </div>

            <div class={row}>
              <span class={label}>Tools</span>
              <div>
                <NamesInput
                  label="Tools"
                  names={p()!.tools}
                  disabled={busy()}
                  placeholder="node@22 go@latest"
                  onChange={(tools) => void update({ tools })}
                />
                <p class={help}>{SETUP_HINTS.tools}</p>
              </div>
            </div>

            <div class={row}>
              <span class={label}>Packages</span>
              <div>
                <NamesInput
                  label="System packages"
                  names={p()!.packages}
                  disabled={busy()}
                  placeholder="ffmpeg sqlite3"
                  onChange={(packages) => void update({ packages })}
                />
                <p class={help}>{SETUP_HINTS.packages}</p>
              </div>
            </div>

            <div class={row}>
              <span class={label}>Setup script</span>
              <div>
                <TextBox
                  label="Setup script"
                  mono
                  code
                  rows={4}
                  scope={`project:${props.id}:script`}
                  value={p()!.script}
                  busy={busy()}
                  placeholder="For what tools and packages can't do"
                  onSave={(script) => update({ script })}
                />
                <p class={help}>{SETUP_HINTS.script}</p>
              </div>
            </div>

            <div class={row}>
              <span class={label}>Setup</span>
              <div>
                <div class="flex flex-wrap items-center gap-2">
                  <button
                    data-ui="button"
                    class={smallBtn}
                    disabled={busy() || !!stage()}
                    onClick={() =>
                      void run(async () => {
                        await call({ op: 'rerun_setup', project: props.id })
                        setLogOpen(true)
                      })
                    }
                  >
                    <RotateCw size={12} />
                    Re-run setup
                  </button>
                  <span class="text-[12.5px] text-mute">A change applies at once on an awake machine, or at its next wake.</span>
                </div>
                <Show when={setupLog()}>
                  {(s) => (
                    <div class="mt-2.5 rounded-lg border border-line bg-panel">
                      <button
                        data-ui="button"
                        type="button"
                        class="flex w-full items-center gap-2 px-3 py-2 text-left text-[12.5px] hover:bg-ink/[0.03]"
                        onClick={() => setLogOpen(!logOpen())}
                      >
                        <ChevronRight
                          size={13}
                          class="shrink-0 text-faint transition-transform duration-100"
                          classList={{ 'rotate-90': logOpen() }}
                        />
                        <span class="font-medium" classList={{ 'text-ok': s().ok, 'text-bad': !s().ok }}>
                          {s().ok ? 'Last setup succeeded' : 'Last setup failed'}
                        </span>
                        <span class="text-faint">·</span>
                        <span class="text-mute">{agoText(s().at)}</span>
                      </button>
                      <Show when={logOpen()}>
                        <pre class="max-h-64 overflow-auto border-t border-line px-3 py-2 font-mono text-[11.5px] leading-relaxed whitespace-pre-wrap text-mute">
                          {s().log.trim() || 'No output recorded.'}
                        </pre>
                      </Show>
                    </div>
                  )}
                </Show>
              </div>
            </div>

            <div class={row}>
              <span class={label}>Env vars</span>
              <div>
                <div class="flex flex-wrap items-center gap-1.5">
                  <For each={p()!.env} fallback={<span class="text-[13px] text-mute">None</span>}>
                    {(k) => {
                      const saved = () => savedEnv(k)
                      return (
                        <span
                          class="inline-flex h-7 max-w-full items-center gap-1.5 rounded-md bg-ink/[0.05] pr-1 pl-2 text-[12.5px]"
                          title={saved() ? `${saved()!.label} sets ${saved()!.var}` : `Nothing saved sets ${k} yet`}
                        >
                          <Show
                            when={saved()}
                            fallback={
                              <>
                                <span class="font-mono text-[12px]">{k}</span>
                                <span class="text-warn">not set</span>
                              </>
                            }
                          >
                            {(e) => (
                              <>
                                <span class="truncate">{e().label}</span>
                                <Show when={e().label !== e().var}>
                                  <span class="font-mono text-[11.5px] text-faint">{e().var}</span>
                                </Show>
                              </>
                            )}
                          </Show>
                          <button
                            data-ui="button"
                            aria-label={`Remove ${saved()?.label ?? k}`}
                            class="flex size-5 shrink-0 items-center justify-center rounded-sm text-faint hover:text-ink"
                            onClick={() => void update({ env: p()!.env.filter((x) => x !== k) })}
                          >
                            <X size={12} />
                          </button>
                        </span>
                      )
                    }}
                  </For>
                  <Show when={(envSecrets() ?? []).some((e) => !p()!.env.includes(e.key))}>
                    <Menu
                      label="Attach an env var"
                      class={smallBtn}
                      items={(envSecrets() ?? [])
                        .filter((e) => !p()!.env.includes(e.key))
                        .map((e) => ({
                          label: e.label,
                          hint: e.label !== e.var ? e.var : undefined,
                          onSelect: () => void update({ env: attach(p()!.env, e.key) }),
                        }))}
                    >
                      Attach
                    </Menu>
                  </Show>
                </div>
                <p class={help}>Saved once in Settings, then attached here. Attaching one for a variable already here swaps it.</p>
              </div>
            </div>

            <div class={row}>
              <span class={label}>Main and tags</span>
              <MainAndTagsPicker value={p()!.allow_main} onChange={(allow_main) => void update({ allow_main })} />
            </div>

            <div class={row}>
              <span class={label}>Manager</span>
              <div>
                <label class="flex items-center gap-1.5 text-[13px] sm:pt-1">
                  <input
                    data-ui="input"
                    type="checkbox"
                    class="accent-[var(--accent)]"
                    checked={p()!.trusted}
                    onChange={(e) => {
                      const on = e.currentTarget.checked
                      if (on) {
                        e.currentTarget.checked = false
                        setConfirming('manager')
                        return
                      }
                      setConfirming(null)
                      void update({ trusted: false })
                    }}
                  />
                  Make this project a manager
                </label>
                <Show when={confirming() === 'manager'}>
                  <div class="mt-2 rounded-lg border border-warn/30 bg-warn/5 p-3 text-[12.5px]">
                    <p class="text-ink">
                      Make <span class="font-medium">{p()!.name}</span> a manager?
                    </p>
                    <div class="mt-2 flex gap-2">
                      <Btn
                        kind="primary"
                        disabled={busy()}
                        onClick={() =>
                          void run(async () => {
                            await send({ trusted: true })
                            setConfirming(null)
                          })
                        }
                      >
                        Enable manager
                      </Btn>
                      <Btn kind="ghost" disabled={busy()} onClick={() => setConfirming(null)}>
                        Cancel
                      </Btn>
                    </div>
                  </div>
                </Show>
                <p class={help}>
                  Its agents push to every repo without asking, get gh signed in as the hub's GitHub account on machines running only
                  manager threads, and control projects, machines, env vars, every agent's settings and every thread.
                </p>
                <Show when={runtime()}>
                  {(info) => (
                    <div class="mt-2.5 space-y-1.5 rounded-lg border border-line bg-panel px-3 py-2 text-[12px]">
                      <div class="flex flex-wrap items-center gap-1.5">
                        <span class="text-mute">Tools:</span>
                        <For each={info().tools}>
                          {(t) => <span class="rounded-sm bg-ink/[0.06] px-1.5 py-0.5 font-mono text-[11.5px]">{t}</span>}
                        </For>
                      </div>
                    </div>
                  )}
                </Show>
              </div>
            </div>
          </div>

          <div class="mt-6">
            <Show
              when={confirming() === 'delete'}
              fallback={
                <button
                  data-ui="button"
                  class="-ml-2 h-8 rounded-lg px-2 text-[13px] text-bad hover:bg-bad/5"
                  disabled={busy()}
                  onClick={() => setConfirming('delete')}
                >
                  Delete project…
                </button>
              }
            >
              <div class="rounded-lg border border-bad/30 bg-bad/5 p-3 text-[12.5px]">
                <p class="text-ink">
                  Delete <span class="font-medium">{p()!.name}</span> permanently? It removes the project
                  {makes() ? ', its cloud machine' : ''} and {threadCount() === 1 ? 'its 1 thread' : `all ${threadCount()} threads`}.{' '}
                  {makes() ? 'Anything unpushed on the machine is lost.' : `The files on ${machine()?.name ?? 'its machine'} stay.`}
                </p>
                <div class="mt-2 flex gap-2">
                  <Btn kind="danger" disabled={busy()} onClick={() => void deleteProject()}>
                    Confirm delete
                  </Btn>
                  <Btn kind="ghost" disabled={busy()} onClick={() => setConfirming(null)}>
                    Cancel
                  </Btn>
                </div>
              </div>
            </Show>
          </div>

          <Show when={error()}>
            <p class="mt-4 text-[12.5px] text-bad">{error()}</p>
          </Show>
        </Show>
      </div>
    </div>
  )
}
