import { For, Show, createEffect, createSignal, untrack, type JSX } from 'solid-js'
import ArrowUpRight from 'lucide-solid/icons/arrow-up-right'
import Plus from 'lucide-solid/icons/plus'
import { errorText, useAction, type Action } from '../../lib/action'
import { agoText, clock, listed } from '../../lib/format'
import { managers, projectList } from '../../lib/managers'
import {
  addMcp,
  changeMcp,
  giveMcp,
  holdersOf,
  hostOf,
  lookAtMcp,
  mcpFailed,
  mcpServer,
  mcpServers,
  mcpTrouble,
  needsTheUser,
  removeMcp,
  shortAddress,
  signOutOfMcp,
  switchMcpTool,
  tryMcp,
} from '../../lib/mcp'
import { leaveSignIn, openSignIn, signInPage } from '../../lib/mcpsignin'
import { hubConnected } from '../../lib/state'
import type { McpFound } from '../../proto/McpFound'
import type { McpHolder } from '../../proto/McpHolder'
import type { McpKey } from '../../proto/McpKey'
import type { McpNeeds } from '../../proto/McpNeeds'
import type { McpServerInfo } from '../../proto/McpServerInfo'
import type { McpToolInfo } from '../../proto/McpToolInfo'
import { AddRow, Btn, InlineConfirm, Toggle, takesFocus } from '../controls'
import { NameTile, ProjectIcon } from '../icons'
import { Card, Fold, Line, Section } from '../kit'
import { Chip, FixServer, NEW_SERVER, PageLink, serverToShow, setServerToShow } from '../Mcp'
import { Menu, type MenuItem } from '../menus'
import { NameField } from '../NameField'
import { formPill } from '../ProjectForm'
import { Dot } from '../status'
import { Alert, KeyForm, field, mono } from './McpKeyForm'
import { counted } from './shared'

const [open, setOpen] = createSignal<Record<string, boolean>>({})
const unfold = (id: string, on: boolean) => setOpen({ ...open(), [id]: on })

export function McpServers() {
  const [adding, setAdding] = createSignal(false)
  let box!: HTMLDivElement
  createEffect(() => {
    const asked = serverToShow()
    if (!asked || !mcpServers()) return
    setServerToShow(undefined)
    if (asked === NEW_SERVER) setAdding(true)
    else unfold(asked, true)
    requestAnimationFrame(() => box.querySelector(`[data-server="${asked}"]`)?.scrollIntoView({ block: 'center' }))
  })
  return (
    <div ref={box}>
      <Section title="MCP servers">
        <Card>
          <Show when={!mcpServers()}>
            <p class="px-4 py-3 text-[13px] text-mute">{mcpFailed() ? errorText(mcpFailed()) : 'Loading…'}</p>
          </Show>
          <For each={(mcpServers() ?? []).map((s) => s.id)}>{(id) => <Show when={mcpServer(id)}>{(s) => <ServerRow s={s()} />}</Show>}</For>
          <Show when={adding()} fallback={<AddRow label="Add a server" onClick={() => setAdding(true)} />}>
            <NewServer close={() => setAdding(false)} />
          </Show>
        </Card>
      </Section>
    </div>
  )
}

function NewServer(props: { close: () => void }) {
  const [url, setUrl] = createSignal('')
  const [name, setName] = createSignal('')
  const [found, setFound] = createSignal<McpFound>()
  const look = useAction()
  const act = useAction()
  const add = async (key: McpKey, signIn = false) => {
    const added = await addMcp({ url: url().trim(), name: name(), key })
    unfold(added.id, true)
    props.close()
    if (signIn) await openSignIn(added.id)
  }
  const connect = () =>
    look.run(async () => {
      const f = await lookAtMcp({ url: url().trim() })
      setName(f.name)
      setFound(f)
      if (f.needs === 'nothing' && !f.can_sign_in) await act.run(() => add({ kind: 'none' }))
    })
  return (
    <div class="bg-panel px-4 py-3" data-server={NEW_SERVER}>
      <form
        onSubmit={(e) => {
          e.preventDefault()
          if (url().trim()) void connect()
        }}
      >
        <input
          data-ui="input"
          ref={takesFocus}
          class={mono}
          aria-label="Address"
          placeholder="Paste the server’s address"
          inputmode="url"
          autocapitalize="off"
          autocomplete="off"
          spellcheck={false}
          value={url()}
          onInput={(e) => {
            setUrl(e.currentTarget.value)
            setFound(undefined)
            look.clear()
            act.clear()
          }}
        />
        <Alert text={look.error()} />
        <Show when={!found()}>
          <div class="mt-3 flex items-center gap-1">
            <Btn small kind="primary" type="submit" class="max-md:h-10" disabled={!url().trim() || look.busy() || !hubConnected()}>
              {look.busy() ? 'Connecting…' : 'Connect'}
            </Btn>
            <Btn small kind="ghost" class="max-md:h-10" onClick={props.close}>
              Cancel
            </Btn>
          </div>
        </Show>
      </form>
      <Show when={found()}>
        {(f) => (
          <KeyForm url={url()} found={f()} add act={act} go={add} close={props.close}>
            <label class="mt-3 block text-[12.5px] text-mute">
              Name
              <input
                data-ui="input"
                class={`${field} mt-1 text-ink`}
                maxLength={32}
                autocapitalize="off"
                spellcheck={false}
                value={name()}
                onInput={(e) => setName(e.currentTarget.value)}
              />
            </label>
          </KeyForm>
        )}
      </Show>
    </div>
  )
}

const namesOf = (s: McpServerInfo) => {
  const { managers, projects, threads } = holdersOf(s)
  return [...managers.map((t) => t.title), ...projects.map((p) => p.name), ...threads.map((t) => t.title)]
}

function ServerRow(props: { s: McpServerInfo }) {
  const act = useAction()
  const [asked, setAsked] = createSignal(0)
  const askForm = () => {
    unfold(props.s.id, true)
    setAsked(asked() + 1)
  }
  const shown = () => !!open()[props.s.id]
  const names = () => namesOf(props.s)
  const used = () => (names().length > 2 ? `${names()[0]} and ${names().length - 1} more` : listed(names()) || 'Not used')
  const signing = () => !!signInPage(props.s)
  const waits = () => needsTheUser(props.s.state)
  const offersMore = () => !!props.s.wants_more && !signing() && !waits() && !shown()
  return (
    <div data-server={props.s.id} class="[&>*:first-child]:rounded-[inherit]">
      <Fold
        name={props.s.name}
        detail={
          <Show
            when={signing() || mcpTrouble(props.s)}
            fallback={
              <Show when={!shown()}>
                <span class="font-mono text-[12px]">{shortAddress(props.s.url)}</span>
              </Show>
            }
          >
            <Dot tone={signing() ? 'accent' : 'warn'} text={signing() ? `Waiting for ${hostOf(props.s.url)}` : mcpTrouble(props.s)} />
          </Show>
        }
        value={
          <span class="block max-w-44 truncate max-sm:max-w-36" classList={{ 'max-sm:hidden': waits() || offersMore() }}>
            {used()}
          </span>
        }
        action={
          <>
            <Show when={waits()}>
              <FixServer s={props.s} act={act} onForm={askForm} />
            </Show>
            <Show when={offersMore()}>
              <Btn
                small
                class="max-md:h-10"
                disabled={!hubConnected() || act.busy()}
                onClick={() => void act.run(() => openSignIn(props.s.id))}
              >
                Sign in for more
                <ArrowUpRight size={13} />
              </Btn>
            </Show>
          </>
        }
        problem={act.error()}
        open={shown()}
        onToggle={() => unfold(props.s.id, !shown())}
      >
        <Line name="Name">
          <NameField label="Server name" name={props.s.name} save={async (name) => (await changeMcp(props.s.id, { name })).name} />
        </Line>
        <Address s={props.s} />
        <SignIn s={props.s} act={act} asked={asked()} />
        <Show when={props.s.state.kind === 'away' && props.s.state}>
          {(away) => (
            <Fact
              name="Last answer"
              action={
                <Btn
                  small
                  class="max-md:h-10"
                  disabled={!hubConnected() || act.busy()}
                  onClick={() => void act.run(() => tryMcp(props.s.id))}
                >
                  {act.busy() ? 'Trying…' : 'Try again'}
                </Btn>
              }
            >
              {props.s.answered_at ? `${clock(props.s.answered_at)}. ` : 'None yet. '}
              {`Now: ${away().why}.`}
            </Fact>
          )}
        </Show>
        <GivenTo s={props.s} act={act} />
        <Tools s={props.s} act={act} />
        <div class="px-4 py-2.5">
          <InlineConfirm
            label="Remove"
            danger
            kind="danger-ghost"
            class="-ml-2.5 max-md:h-10"
            disabled={!hubConnected()}
            detail={names().length ? `${listed(names())} ${names().length === 1 ? 'loses' : 'lose'} it at once.` : undefined}
            onConfirm={() => act.run(() => removeMcp(props.s.id))}
          />
        </div>
      </Fold>
    </div>
  )
}

function Fact(props: { name: string; action?: JSX.Element; below?: JSX.Element; children?: JSX.Element }) {
  return (
    <div class="px-4 py-2">
      <div class="flex min-h-8 flex-wrap items-center justify-end gap-x-3 gap-y-1.5">
        <div class="min-w-0 flex-1 basis-40 sm:flex sm:basis-52 sm:items-center sm:gap-4">
          <div class="w-40 shrink-0 text-[13.5px] font-medium">{props.name}</div>
          <div class="min-w-0 flex-1 text-[12.5px] text-mute wrap-anywhere">{props.children}</div>
        </div>
        <Show when={props.action}>
          <div class="flex shrink-0 items-center gap-1">{props.action}</div>
        </Show>
      </div>
      {props.below}
    </div>
  )
}

function Address(props: { s: McpServerInfo }) {
  const [typed, setTyped] = createSignal<string>()
  const { run, busy, error, clear } = useAction()
  const close = () => {
    setTyped(undefined)
    clear()
  }
  const save = async () => {
    const next = typed()?.trim()
    if (!next || next === props.s.url) return close()
    if (await run(() => changeMcp(props.s.id, { url: next }))) close()
  }
  return (
    <Fact
      name="Address"
      action={
        <Show when={typed() === undefined}>
          <Btn small class="max-md:h-10" onClick={() => setTyped(props.s.url_hidden ? '' : props.s.url)}>
            Change
          </Btn>
        </Show>
      }
      below={
        <Show when={typed() !== undefined}>
          <form
            class="mt-1"
            onSubmit={(e) => {
              e.preventDefault()
              void save()
            }}
          >
            <input
              data-ui="input"
              ref={takesFocus}
              class={mono}
              aria-label="Address"
              placeholder={props.s.url_hidden ? 'Paste the whole address again' : undefined}
              inputmode="url"
              autocapitalize="off"
              autocomplete="off"
              spellcheck={false}
              value={typed()}
              onInput={(e) => setTyped(e.currentTarget.value)}
            />
            <Show when={props.s.sign_in !== 'none'}>
              <p class="mt-1.5 text-[12.5px] text-mute">
                {props.s.sign_in === 'browser' ? 'You sign in again after this.' : 'Another site needs its token again.'}
              </p>
            </Show>
            <Alert text={error()} />
            <div class="mt-2 flex gap-1">
              <Btn small kind="primary" type="submit" class="max-md:h-10" disabled={busy() || !typed()?.trim() || !hubConnected()}>
                {busy() ? 'Saving…' : 'Save'}
              </Btn>
              <Btn small kind="ghost" class="max-md:h-10" onClick={close}>
                Cancel
              </Btn>
            </div>
          </form>
        </Show>
      }
    >
      <Show when={typed() === undefined}>
        <span class="font-mono text-[12px]">{shortAddress(props.s.url)}</span>
      </Show>
    </Fact>
  )
}

const TOKEN: McpFound = { needs: 'token', can_sign_in: false, name: '', back: '' }

function SignIn(props: { s: McpServerInfo; act: Action; asked: number }) {
  const [form, setForm] = createSignal<{ found: McpFound; start?: McpNeeds }>()
  const look = useAction()
  const key = useAction()
  const state = () => props.s.state
  const needsToken = () => state().kind === 'token'
  const needsClient = () => state().kind === 'client'
  const signedIn = () => props.s.sign_in === 'browser' && (state().kind === 'fine' || state().kind === 'away')
  const text = () => {
    const at = props.s.signed_in_at
    const now = state()
    if (now.kind === 'sign_in') return at ? `${hostOf(props.s.url)} ended it ${agoText(now.since)}` : 'Not signed in yet'
    if (now.kind === 'token') return `${hostOf(props.s.url)} stopped taking the token ${agoText(now.since)}`
    if (now.kind === 'client') return `${hostOf(now.issuer)} needs an app of your own`
    if (props.s.sign_in === 'none') return 'Not needed'
    if (props.s.sign_in === 'token') return 'With a token'
    return at ? `Signed in ${agoText(at)}` : 'Signed in'
  }
  const typeToken = () => setForm({ found: TOKEN })
  const change = (orToken: boolean) =>
    look.run(async () => {
      try {
        const found = await lookAtMcp({ server: props.s.id })
        const own = props.s.client_id || needsClient()
        const start = own ? 'client' : found.needs === 'nothing' && !found.can_sign_in ? 'token' : undefined
        setForm({ found, start })
      } catch (e) {
        if (orToken) setForm({ found: TOKEN })
        throw e
      }
    })
  const close = () => {
    setForm(undefined)
    key.clear()
  }
  createEffect(() => {
    void props.asked
    if (untrack(form)) return
    if (needsToken()) typeToken()
    if (needsClient()) void change(false)
  })
  const save = async (k: McpKey, signIn = false) => {
    await changeMcp(props.s.id, { key: k })
    close()
    if (signIn) await openSignIn(props.s.id)
  }
  return (
    <Fact
      name="Sign-in"
      action={
        <Show when={!form() && !signInPage(props.s)}>
          <Show when={signedIn()}>
            <InlineConfirm
              label="Sign out"
              danger
              kind="ghost"
              class="max-md:h-10"
              disabled={!hubConnected()}
              detail="Nobody can use it until you sign in again."
              onConfirm={() => props.act.run(() => signOutOfMcp(props.s.id))}
            />
          </Show>
          <Btn
            small
            kind={signedIn() || props.s.sign_in === 'token' ? 'ghost' : 'plain'}
            class="max-md:h-10"
            disabled={look.busy() || !hubConnected()}
            onClick={() => void change(true)}
          >
            {look.busy() ? 'Looking…' : 'Change'}
          </Btn>
          <Show when={signedIn()}>
            <Btn
              small
              class="max-md:h-10"
              disabled={!hubConnected() || props.act.busy()}
              onClick={() => void props.act.run(() => openSignIn(props.s.id))}
            >
              {props.s.wants_more ? 'Sign in for more' : 'Sign in again'}
              <ArrowUpRight size={13} />
            </Btn>
          </Show>
          <Show when={props.s.sign_in === 'token'}>
            <Btn small class="max-md:h-10" onClick={typeToken}>
              Replace token
            </Btn>
          </Show>
        </Show>
      }
      below={
        <>
          <Show when={signedIn() && props.s.wants_more}>
            <p class="mt-0.5 text-[12.5px] text-mute">Some of its tools need you to allow more.</p>
          </Show>
          <Show when={!signInPage(props.s) && props.s.sign_in_failed}>
            {(why) => <p class="mt-1 text-[12.5px] text-warn wrap-anywhere">The last sign-in didn’t work: {why()}</p>}
          </Show>
          <Alert text={look.error()} />
          <Show when={form()} keyed>
            {(f) => <KeyForm url={props.s.url} {...f} act={key} go={save} close={close} />}
          </Show>
        </>
      }
    >
      <Show when={signInPage(props.s)} fallback={text()}>
        {(url) => (
          <span class="flex flex-wrap items-center gap-2">
            <span class="size-2 shrink-0 rounded-full bg-accent pulse" />
            <span role="status">Finish at {hostOf(url())}</span>
            <Show when={!needsTheUser(state())}>
              <PageLink url={url()} class="max-md:h-10" />
            </Show>
            <Btn small kind="ghost" class="max-md:h-10" onClick={() => leaveSignIn(props.s.id)}>
              Cancel
            </Btn>
          </span>
        )}
      </Show>
      <Show when={props.s.client_id}>
        {(id) => (
          <span class="block">
            App <span class="font-mono text-[12px]">{id()}</span>
          </span>
        )}
      </Show>
    </Fact>
  )
}

function GivenTo(props: { s: McpServerInfo; act: Action }) {
  const give = (to: McpHolder, given: boolean) => void props.act.runEach(() => giveMcp(props.s.id, to, given))
  const has = () => holdersOf(props.s)
  const items = (): MenuItem[] => {
    const people = managers().filter((t) => !props.s.threads.includes(t.id))
    const places = projectList().filter((p) => !props.s.projects.includes(p.id))
    return [
      ...people.map((t) => ({
        label: t.title,
        icon: <NameTile name={t.title} size={16} />,
        onSelect: () => give({ thread: t.id }, true),
      })),
      ...(people.length && places.length ? (['sep'] as const) : []),
      ...places.map((p) => ({
        label: p.name,
        icon: <ProjectIcon project={p} size={16} />,
        onSelect: () => give({ project: p.id }, true),
      })),
    ]
  }
  return (
    <Fact name="Given to">
      <div class="flex flex-wrap items-center gap-1.5 max-sm:mt-1.5">
        <For each={has().managers}>
          {(t) => (
            <Chip
              icon={<NameTile name={t.title} size={16} />}
              disabled={!hubConnected()}
              remove={`Take it from ${t.title}`}
              onRemove={() => give({ thread: t.id }, false)}
            >
              {t.title}
            </Chip>
          )}
        </For>
        <For each={has().projects}>
          {(p) => (
            <Chip
              icon={<ProjectIcon project={p} size={16} />}
              disabled={!hubConnected()}
              remove={`Take it from ${p.name}`}
              onRemove={() => give({ project: p.id }, false)}
            >
              {p.name}
            </Chip>
          )}
        </For>
        <For each={has().threads}>
          {(t) => (
            <Chip disabled={!hubConnected()} remove={`Take it from ${t.title}`} onRemove={() => give({ thread: t.id }, false)}>
              {t.title}
            </Chip>
          )}
        </For>
        <Show when={items().length}>
          <Menu
            label="Give it to"
            disabled={!hubConnected()}
            class={`${formPill} text-ink disabled:opacity-40 max-md:h-10`}
            items={items()}
          >
            <Plus size={14} class="text-faint" />
            Add
          </Menu>
        </Show>
      </div>
    </Fact>
  )
}

function Tools(props: { s: McpServerInfo; act: Action }) {
  const [open, setOpen] = createSignal(false)
  const all = () => props.s.tools
  const on = () => all().filter((t) => t.on).length
  const group = (reads: boolean) => all().filter((t) => t.reads === reads)
  const none = () => (props.s.answered_at ? 'None' : 'Shown once it answers')
  return (
    <Show when={all().length} fallback={<Fact name="Tools">{none()}</Fact>}>
      <div>
        <Line
          name="Tools"
          detail={on() === all().length ? counted(on(), 'tool') : `${on()} of ${all().length} on`}
          open={open()}
          onToggle={() => setOpen(!open())}
        />
        <Show when={open()}>
          <div class="pb-2">
            <For each={[true, false].filter((r) => group(r).length)}>
              {(reads) => (
                <>
                  <h3 class="px-4 pt-2 pb-1 text-[12.5px] text-mute">{reads ? 'Only read' : 'Change things'}</h3>
                  <For each={group(reads)}>
                    {(t) => <ToolLine t={t} set={(on) => void props.act.runEach(() => switchMcpTool(props.s.id, t.name, on))} />}
                  </For>
                </>
              )}
            </For>
          </div>
        </Show>
      </div>
    </Show>
  )
}

function ToolLine(props: { t: McpToolInfo; set: (on: boolean) => void }) {
  return (
    <div class="flex min-h-9 items-center gap-3 px-4 py-1 max-md:min-h-12">
      <div class="min-w-0 flex-1 sm:flex sm:items-baseline sm:gap-4">
        <div class="font-mono text-[12.5px] wrap-anywhere sm:w-52 sm:shrink-0" classList={{ 'text-mute': !props.t.on }}>
          {props.t.name}
        </div>
        <div class="line-clamp-2 min-w-0 text-[12.5px] text-mute wrap-anywhere" title={props.t.about}>
          {props.t.about}
        </div>
      </div>
      <Toggle on={props.t.on} label={props.t.name} disabled={!hubConnected()} onChange={props.set} />
    </div>
  )
}
