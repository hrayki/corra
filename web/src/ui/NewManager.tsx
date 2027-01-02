import { Show, createEffect, createSignal, on } from 'solid-js'
import ArrowLeft from 'lucide-solid/icons/arrow-left'
import { atBottom } from '../lib/bottom'
import { useAction } from '../lib/action'
import { paired } from '../lib/catalog'
import { changeThread } from '../lib/changeThread'
import { projectMachine } from '../lib/machines'
import { createManager, isManager, makeManager, type NewManager as Making } from '../lib/managers'
import { giveMcp, mcpOfThread, mcpServers, stillThere } from '../lib/mcp'
import { replaceRoute } from '../lib/nav'
import { href } from '../lib/route'
import { hubConnected, loaded, state, synced } from '../lib/state'
import { ThreadMark } from './agentmark'
import { InputBox, SendButton, useInput } from './Composer'
import { Btn, inputClass, takesFocus } from './controls'
import { Card, Problem } from './kit'
import { PlacePicker, managerPlaces } from './ManagerParts'
import { McpMenu, McpPicker } from './Mcp'
import { createChoice, createStarter } from './starting'

const starter = createStarter('new-manager')
const choice = createChoice()
const [name, setName] = createSignal('')
const [picked, setServers] = createSignal<string[]>([])
const servers = () => stillThere(picked())

const withServer = (has: string[], server: string, given: boolean) => (given ? [...has, server] : has.filter((id) => id !== server))

function usePlace() {
  const [key, setKey] = createSignal<string>()
  const places = () => managerPlaces()
  const usual = () =>
    places().find((p) => p.to.on === 'new') ?? places().find((p) => state.machines[p.key]?.status === 'connected') ?? places()[0]
  const place = () => places().find((p) => p.key === key()) ?? usual()
  const machine = () => state.machines[place()?.key ?? ''] ?? (place()?.home ? projectMachine(place()!.home!) : undefined)
  return { places, place, machine, pick: (p: { key: string }) => setKey(p.key) }
}

export function NewManager(props: { from?: string }) {
  return (
    <Show when={props.from} keyed fallback={<Chat />}>
      {(from) => <Turn from={from} />}
    </Show>
  )
}

function Turn(props: { from: string }) {
  const thread = () => state.threads[props.from]
  const [name, setName] = createSignal(thread()?.title ?? '')
  const { places, place, pick } = usePlace()
  const { run, busy, error } = useAction()
  const row = 'grid grid-cols-1 gap-x-4 gap-y-1.5 px-4 py-3 sm:grid-cols-[96px_1fr]'
  const label = 'text-[13.5px] font-medium sm:pt-1.5'
  createEffect(on(thread, (now, before) => now && !before && !name() && setName(now.title)))
  createEffect(() => {
    if (!busy() && isManager(thread())) replaceRoute({ kind: 'manager', id: props.from })
  })
  const held = () => {
    const t = thread()
    return t && !isManager(t) ? mcpOfThread(t) : []
  }
  const [picked, setPicked] = createSignal<string[]>()
  const chosen = () => stillThere(picked() ?? held().map((h) => h.server.id))
  const handOver = async (t: string, chosen: string[], own: string[]) => {
    for (const server of chosen.filter((id) => !own.includes(id))) await giveMcp(server, { thread: t }, true)
    for (const server of own.filter((id) => !chosen.includes(id))) await giveMcp(server, { thread: t }, false)
  }
  const stays = () => {
    const t = thread()
    const old = state.machines[t?.machine ?? '']
    if (!old || old.id === place()?.key) return undefined
    if (old.ephemeral) return 'Files it didn’t push are deleted with its temporary machine.'
    return paired(old.provider)
      ? `Its files stay on ${old.name}.`
      : `Files it didn’t push stay on ${state.projects[t.project]?.name ?? 'its old'}’s machine.`
  }
  const make = () => {
    const p = place()
    if (!p || !name().trim()) return
    const own = held().flatMap((h) => (h.own ? [h.server.id] : []))
    const servers = mcpServers() && chosen()
    void run(async () => {
      if (servers) await handOver(props.from, servers, own)
      await makeManager(props.from, p.to)
      const t = thread()
      const title = name().trim()
      if (t && title !== t.title) await changeThread(t.id, { title })
      if (t?.settled_at) await changeThread(t.id, { settled: false })
      replaceRoute({ kind: 'thread', id: props.from })
    })
  }
  return (
    <div class="min-h-0 flex-1 overflow-y-auto">
      <div class="mx-auto max-w-2xl px-4 pt-4 pb-16 sm:px-6 md:pt-10">
        <div class="mb-5 flex items-center gap-2">
          <a
            href={href({ kind: 'thread', id: props.from })}
            data-nav="back"
            aria-label="Back to the thread"
            class="-ml-1 flex size-10 items-center justify-center rounded-lg text-mute hover:bg-ink/5"
          >
            <ArrowLeft size={18} />
          </a>
          <h1 class="text-[20px] font-semibold tracking-tight">Make it a manager</h1>
        </div>
        <Show when={thread()} fallback={<p class="text-[13.5px] text-mute">{synced() ? 'This thread isn’t on the hub.' : 'Loading'}</p>}>
          {(t) => (
            <>
              <Card>
                <div class={row}>
                  <span class={label}>Thread</span>
                  <span class="flex min-h-8 min-w-0 items-center gap-2 text-[13.5px]">
                    <ThreadMark t={t()} status="idle" size={18} />
                    <span class="truncate" title={t().title}>
                      {t().title}
                    </span>
                  </span>
                </div>
                <div class={row}>
                  <label class={label} for="manager-name">
                    Name
                  </label>
                  <input
                    data-ui="input"
                    id="manager-name"
                    ref={(el) => {
                      takesFocus(el)
                      queueMicrotask(() => el.select())
                    }}
                    class={`${inputClass} w-full max-md:h-10 sm:max-w-md`}
                    placeholder="Personal"
                    value={name()}
                    onInput={(e) => setName(e.currentTarget.value)}
                  />
                </div>
                <div class={row}>
                  <span class={label}>Runs on</span>
                  <div class="min-w-0">
                    <PlacePicker places={places()} place={place()} onPick={pick} />
                    <Show when={stays()}>{(text) => <p class="mt-1.5 text-[12.5px] text-mute">{text()}</p>}</Show>
                  </div>
                </div>
                <div class={row}>
                  <span class={label}>MCP servers</span>
                  <McpPicker
                    has={chosen()}
                    disabled={busy()}
                    onChange={(server, given) => setPicked(withServer(chosen(), server, given))}
                  />
                </div>
              </Card>
              <div class="mt-4">
                <Btn kind="primary" class="max-md:h-10" disabled={!hubConnected() || !name().trim() || !place() || busy()} onClick={make}>
                  {busy() ? 'Moving it…' : 'Make it a manager'}
                </Btn>
              </div>
              <Problem text={error()} />
            </>
          )}
        </Show>
      </div>
    </div>
  )
}

function Chat() {
  const { places, place, machine, pick } = usePlace()
  const { agent, settings, pickers } = choice.use(machine)
  const input = useInput(() => 'new-manager')
  const [starting, setStarting] = createSignal(false)
  const busy = () => starting() || !!starter.uploading()
  const start = async () => {
    const p = place()
    if (!input.hasContent() || !p || busy()) return
    setStarting(true)
    const making: Omit<Making, 'input'> = {
      place: p.to,
      agent: agent(),
      settings: settings(),
      name: name().trim() || undefined,
      mcp: servers(),
    }
    const started = await starter.start({
      input,
      agent: making.agent,
      settings: making.settings,
      like: JSON.stringify(making),
      make: (parts, client_id) => createManager({ ...making, input: parts, client_id }),
    })
    if (started) {
      choice.clear()
      setName('')
      setServers([])
    }
    setStarting(false)
  }
  return (
    <div class="flex min-h-0 flex-1 flex-col">
      <div class="flex h-14 shrink-0 items-center gap-1 px-2 md:hidden">
        <a
          href={href({ kind: 'home' })}
          aria-label="Back to threads"
          class="flex size-10 items-center justify-center rounded-lg text-mute hover:bg-ink/5"
        >
          <ArrowLeft size={18} />
        </a>
        <h1 class="text-[16px] font-semibold">New manager</h1>
      </div>
      <div class="min-h-0 flex-1 md:flex-[2]" />
      <div ref={atBottom} class="shrink-0 px-4 pt-1 pb-3 max-md:pb-1.5 sm:px-6">
        <div class="@container mx-auto max-w-3xl">
          <input
            data-ui="input"
            ref={takesFocus}
            class="mb-2 h-11 w-full bg-transparent px-2 text-[22px] font-semibold tracking-tight outline-none placeholder:text-faint"
            aria-label="Name"
            placeholder="Name, like Personal"
            maxLength={60}
            value={name()}
            onInput={(e) => setName(e.currentTarget.value)}
          />
          <starter.Notes input={input} />
          <Show when={loaded()}>
            <div class="mb-1.5 flex flex-wrap items-center md:gap-x-0.5">
              <PlacePicker places={places()} place={place()} onPick={pick} quiet />
              <McpMenu has={servers()} onChange={(server, given) => setServers(withServer(servers(), server, given))} />
            </div>
          </Show>
          <InputBox
            input={input}
            placeholder="What should it take care of?"
            onSubmit={() => void start()}
            place={() => ({})}
            left={pickers.mode}
            right={(mic) => (
              <>
                {pickers.model}
                {mic}
                <SendButton label="Start" disabled={!input.hasContent() || !place() || busy()} onClick={start} />
              </>
            )}
          />
        </div>
      </div>
      <div class="max-md:hidden md:flex-[3]" />
    </div>
  )
}
