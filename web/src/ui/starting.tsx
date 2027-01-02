import { Show, createEffect, createMemo, createSignal, on } from 'solid-js'
import Pencil from '~glyph/pencil-simple'
import X from 'lucide-solid/icons/x'
import { Withdrawn, newUuidV7 } from '../lib/conn'
import { addPending, dropPending, restoreDraft, settlePending } from '../lib/feed'
import { call, waitsForHub, withdraw } from '../lib/transport'
import { onceBack, state } from '../lib/state'
import { rememberPick } from '../lib/hub'
import { UploadCancelled } from '../lib/uploaded'
import { holdSending } from '../lib/drafts'
import { replaceRoute, route } from '../lib/nav'
import { errorText } from '../lib/action'
import { MAIN } from '../lib/accounts'
import { paired } from '../lib/catalog'
import { defaultAgent, offers } from '../lib/harness'
import { prefs } from '../lib/prefs'
import type { AgentKind } from '../proto/AgentKind'
import type { AgentSettings } from '../proto/AgentSettings'
import type { InputPart } from '../proto/InputPart'
import type { Machine } from '../proto/Machine'
import type { Thread } from '../proto/Thread'
import {
  InputError,
  SettingsPickers,
  UploadBar,
  cancelUpload,
  focusComposer,
  giveBack,
  outgoing,
  partsOf,
  showSent,
  upload,
  uploadOf,
  type Sent,
  type useInput,
} from './Composer'
import { IconBtn } from './controls'

const KEPT_MS = 10 * 60_000

const dropEmpty = (thread: string) =>
  call({ op: 'update_thread', thread, hidden: true })
    .then(() => call({ op: 'delete_thread', thread }))
    .catch((e) => console.warn("couldn't delete an empty thread", e))

type Input = ReturnType<typeof useInput>
type Start = {
  input: Input
  agent: AgentKind
  settings: AgentSettings
  like: string
  make: (input: InputPart[], client_id?: string) => Promise<Thread>
}

export const newestThread = (among: (t: Thread) => boolean = () => true) =>
  Object.values(state.threads)
    .filter(among)
    .sort((a, b) => b.updated_at - a.updated_at)[0] as Thread | undefined

export function createChoice() {
  const [chosen, setChosen] = createSignal<AgentKind>()
  const [picked, setPicked] = createSignal<AgentSettings>({})
  const clear = () => {
    setChosen(undefined)
    setPicked({})
  }
  const use = (machine: () => Machine | undefined) => {
    const lastHere = prefs.lastAgent.get()
    const hubLogins = () => {
      const m = machine()
      return m && paired(m.provider) && !m.use_hub_logins ? [] : state.logins
    }
    const agent = () => defaultAgent(chosen(), lastHere ?? newestThread()?.agent, state.harnesses, machine(), hubLogins())
    const agents = createMemo(() => offers(state.harnesses, machine()))
    createEffect(
      on(
        () => [machine()?.id, agents()] as const,
        () => {
          const pick = chosen()
          if (pick && agents().some((o) => o.harness.kind === pick && !o.ready)) clear()
        },
      ),
    )
    const offered = () => agents().find((o) => o.harness.kind === agent()) ?? agents()[0]
    const settings = createMemo((): AgentSettings => {
      const { agent: _, ...last } = state.picks[agent()] ?? { agent: agent() }
      const gone = last.account && !state.accounts.some((a) => a.id === last.account)
      return { ...last, ...(gone ? { account: MAIN } : {}), ...picked() }
    })
    const pickers = SettingsPickers({
      get settings() {
        return settings()
      },
      get agent() {
        return agent()
      },
      get harness() {
        return offered()?.harness
      },
      get machine() {
        return machine()
      },
      onChange: (s) => setPicked({ ...picked(), ...s }),
      onSwitch: (a, s) => {
        setChosen(a)
        setPicked(s)
      },
      get offers() {
        return agents().map((o) =>
          !o.note && o.harness.works_without_login && !hubLogins().includes(o.harness.kind)
            ? { ...o, note: 'Free models without a login' }
            : o,
        )
      },
    })
    return { agent, settings, pickers }
  }
  return { use, clear }
}

export function createStarter(box: string) {
  const [uploading, setUploading] = createSignal<string | null>(null)
  const [making, setMaking] = createSignal<{ id: string; text: string }>()
  let uploadedTo: { thread: string; made: string; timer: ReturnType<typeof setTimeout> } | undefined

  function keepForNextSend(thread: string, made: string) {
    const timer = setTimeout(() => {
      uploadedTo = undefined
      void dropEmpty(thread)
    }, KEPT_MS)
    uploadedTo = { thread, made, timer }
  }

  function takeKept(made?: string): string | undefined {
    const kept = uploadedTo
    if (!kept) return undefined
    uploadedTo = undefined
    clearTimeout(kept.timer)
    if (kept.made === made && state.threads[kept.thread]) return kept.thread
    void dropEmpty(kept.thread)
    return undefined
  }

  const keep = (sent: Sent, e: unknown) => {
    if (!(e instanceof Withdrawn) || e.edit) giveBack(box, sent)
    if (e instanceof Withdrawn) focusComposer()
  }

  const start = async ({ input, agent, settings, like, make }: Start): Promise<boolean> => {
    input.setError('')
    const from = route()
    const here = () => route() === from
    let release = () => {}
    prefs.lastAgent.set(agent)
    try {
      const createId = newUuidV7()
      const sent = input.freeze()
      const made = (parts: InputPart[], client?: string) =>
        make(parts, client).catch((e: unknown) => {
          keep(sent, e)
          throw e
        })
      release = holdSending(box, sent.text, sent.images)
      input.clear(sent)
      setMaking({ id: createId, text: sent.text.trim() || 'Files' })
      if (sent.files.length || sent.images.length) {
        const thread = takeKept(like) ?? (await made([])).id
        setUploading(thread)
        const saved = await upload(thread, outgoing(sent.images, sent.files))
          .catch(async (e: unknown) => {
            if (e instanceof UploadCancelled) await dropEmpty(thread)
            else keepForNextSend(thread, like)
            giveBack(box, sent)
            throw e
          })
          .finally(() => setUploading(null))
        const parts = partsOf(sent.text, [...sent.uploaded, ...saved], sent.dictated)
        showSent(sent.images, saved)
        const client = crypto.randomUUID()
        const pending = addPending(thread, parts, false, client)
        try {
          const sentReply = await call({ op: 'send', thread, input: parts, queue: false, client_id: client })
          settlePending(thread, pending, sentReply.queued)
          if (here()) replaceRoute({ kind: 'thread', id: thread })
        } catch (e) {
          dropPending(thread, pending)
          if (here()) {
            await dropEmpty(thread)
            giveBack(box, sent, true)
          } else restoreDraft(thread, [parts])
          throw e
        }
      } else {
        takeKept()
        const parts = partsOf(sent.text, sent.uploaded, sent.dictated)
        const thread = await made(parts, createId)
        addPending(thread.id, parts, false, createId, true)
        if (here()) replaceRoute({ kind: 'thread', id: thread.id })
      }
      rememberPick(agent, settings)
      return true
    } catch (e) {
      if (!(e instanceof UploadCancelled || e instanceof Withdrawn)) input.setError(errorText(e))
      return false
    } finally {
      release()
      setMaking(undefined)
    }
  }

  const waking = () => {
    const m = state.machines[state.threads[uploading() ?? '']?.machine ?? '']
    return m?.status === 'connected' ? null : (m?.name ?? 'the machine')
  }
  const Notes = (props: { input: Input }) => (
    <>
      <InputError text={props.input.error()} onClose={() => props.input.setError('')} />
      <Show when={uploadOf(uploading() ?? '')}>
        {(p) => <UploadBar progress={p()} waking={waking()} onCancel={() => cancelUpload(uploading()!)} />}
      </Show>
      <Show when={waitsForHub(making()?.id ?? '')}>
        <div role="status" class="mb-1.5 flex items-center gap-1 rounded-xl border border-line bg-panel py-1 pr-1 pl-3 text-[13px]">
          <span class="min-w-0 flex-1 py-0.5">
            <span class="block truncate">{making()?.text}</span>
            <span class="block text-[11.5px] text-faint">{onceBack('start')}</span>
          </span>
          <IconBtn label="Edit" class="max-md:size-10" onClick={() => withdraw(making()!.id, true)}>
            <Pencil size={13} />
          </IconBtn>
          <IconBtn label="Remove" class="max-md:size-10" onClick={() => withdraw(making()!.id, false)}>
            <X size={14} />
          </IconBtn>
        </div>
      </Show>
    </>
  )
  return { start, uploading, Notes }
}
