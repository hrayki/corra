import { For, Show, createSignal, type JSX } from 'solid-js'
import ArrowUpRight from 'lucide-solid/icons/arrow-up-right'
import ChevronsUpDown from 'lucide-solid/icons/chevrons-up-down'
import Plus from 'lucide-solid/icons/plus'
import X from 'lucide-solid/icons/x'
import Plugs from '~glyph/plugs'
import type { McpHolder } from '../proto/McpHolder'
import type { McpServerInfo } from '../proto/McpServerInfo'
import { errorText, useAction, type Action } from '../lib/action'
import { listed } from '../lib/format'
import { giveMcp, mcpFailed, mcpServer, mcpServers, mcpTrouble, needsTheUser, shortAddress } from '../lib/mcp'
import { leaveSignIn, openSignIn, signInPage } from '../lib/mcpsignin'
import { go } from '../lib/nav'
import { hubConnected } from '../lib/state'
import { Btn, quietMenu } from './controls'
import { Fold } from './kit'
import { Menu, type MenuItem } from './menus'
import { formPill } from './ProjectForm'

export const NEW_SERVER = 'new'

export const [serverToShow, setServerToShow] = createSignal<string>()

export function showServer(server: string) {
  setServerToShow(server)
  go({ kind: 'settings', page: 'accounts' })
}

const newServer = (): MenuItem => ({ label: 'New server…', icon: <Plus size={14} />, onSelect: () => showServer(NEW_SERVER) })

export function Chip(props: {
  icon?: JSX.Element
  warn?: string
  disabled?: boolean
  remove: string
  onRemove: () => void
  children: JSX.Element
}) {
  return (
    <span
      class="inline-flex h-8 max-w-full items-center gap-1.5 rounded-md bg-ink/[0.05] pr-1 pl-2 text-[12.5px] max-md:h-10"
      title={props.warn}
    >
      {props.icon}
      <span class="truncate">{props.children}</span>
      <Show when={props.warn}>
        <span class="size-1.5 shrink-0 rounded-full bg-warn" role="img" aria-label={props.warn} />
      </Show>
      <button
        data-ui="button"
        type="button"
        aria-label={props.remove}
        disabled={props.disabled}
        class="relative tap flex size-6 shrink-0 items-center justify-center rounded-sm text-faint hover:text-ink disabled:opacity-40"
        onClick={props.onRemove}
      >
        <X size={12} />
      </button>
    </span>
  )
}

export function McpPicker(props: { has: string[]; disabled?: boolean; onChange: (server: string, given: boolean) => void }) {
  const rest = () => (mcpServers() ?? []).filter((s) => !props.has.includes(s.id))
  const items = (): MenuItem[] => [
    ...rest().map((s) => ({ label: s.name, detail: shortAddress(s.url), onSelect: () => props.onChange(s.id, true) })),
    ...(rest().length ? (['sep'] as const) : []),
    newServer(),
  ]
  return (
    <div class="flex flex-wrap items-center gap-1.5">
      <For each={props.has}>
        {(id) => (
          <Show when={mcpServer(id)}>
            {(s) => (
              <Chip
                warn={mcpTrouble(s())}
                disabled={props.disabled}
                remove={`Take ${s().name} away`}
                onRemove={() => props.onChange(id, false)}
              >
                {s().name}
              </Chip>
            )}
          </Show>
        )}
      </For>
      <Show when={mcpServers()} fallback={<span class="text-[12.5px] text-mute">{mcpFailed() ? errorText(mcpFailed()) : 'Loading…'}</span>}>
        <Menu label="Add an MCP server" disabled={props.disabled} class={`${formPill} disabled:opacity-40 max-md:h-10`} items={items()}>
          <Plus size={14} class="text-faint" />
          Add
        </Menu>
      </Show>
    </div>
  )
}

export function McpMenu(props: { has: string[]; onChange: (server: string, given: boolean) => void }) {
  const names = () => listed(props.has.flatMap((id) => mcpServer(id)?.name ?? []))
  return (
    <Menu
      label="MCP servers"
      side="top"
      class={`${quietMenu} max-w-full min-w-0`}
      items={[
        ...(mcpServers() ?? []).map((s) => ({
          label: s.name,
          detail: shortAddress(s.url),
          checked: props.has.includes(s.id),
          soft: true,
          onSelect: () => props.onChange(s.id, !props.has.includes(s.id)),
        })),
        ...(mcpServers()?.length ? (['sep'] as const) : []),
        newServer(),
      ]}
    >
      <Plugs size={15} class="shrink-0" />
      <span class="truncate">{names() || 'No MCP servers'}</span>
      <ChevronsUpDown size={13} class="shrink-0 text-faint @max-md:hidden" />
    </Menu>
  )
}

export function McpNames(props: { servers: McpServerInfo[] }) {
  return (
    <For each={props.servers}>
      {(s, i) => (
        <>
          {i() ? ', ' : ''}
          {s.name}
          <Show when={mcpTrouble(s)}>{(text) => <span class="text-warn"> {text().toLowerCase()}</span>}</Show>
        </>
      )}
    </For>
  )
}

export function McpFold(props: { to: McpHolder; has: McpServerInfo[]; about: string; open: boolean; onToggle: () => void }) {
  const act = useAction()
  const inNeed = () => props.has.find((s) => needsTheUser(s.state))
  return (
    <Fold
      name="MCP servers"
      detail={<Show when={props.has.length} fallback={mcpServers() ? 'None' : ''} children={<McpNames servers={props.has} />} />}
      problem={act.error()}
      action={<Show when={inNeed()}>{(s) => <FixServer s={s()} act={act} />}</Show>}
      open={props.open}
      onToggle={props.onToggle}
    >
      <div class="px-4 py-3">
        <McpPicker
          has={props.has.map((s) => s.id)}
          disabled={!hubConnected()}
          onChange={(server, given) => void act.runEach(() => giveMcp(server, props.to, given))}
        />
        <p class="mt-1.5 text-[12.5px] text-mute">{props.about}</p>
      </div>
    </Fold>
  )
}

export function FixServer(props: { s: McpServerInfo; act: Action; plain?: boolean; class?: string; onForm?: () => void }) {
  const kind = () => (props.plain ? 'plain' : 'primary')
  const size = () => `max-md:h-10 ${props.class ?? ''}`
  const form = () => (props.onForm ? props.onForm() : showServer(props.s.id))
  return (
    <Show
      when={props.s.state.kind === 'sign_in'}
      fallback={
        <Btn small kind={kind()} class={size()} onClick={form}>
          {props.s.state.kind === 'token' ? 'Replace token' : 'Add client ID'}
        </Btn>
      }
    >
      <Show
        when={signInPage(props.s)}
        fallback={
          <Btn
            small
            kind={kind()}
            class={size()}
            disabled={!hubConnected() || props.act.busy()}
            onClick={() => void props.act.run(() => openSignIn(props.s.id))}
          >
            {props.s.signed_in_at ? 'Sign in again' : 'Sign in'}
            <ArrowUpRight size={13} />
          </Btn>
        }
      >
        {(url) => (
          <span class="flex items-center gap-1">
            <PageLink url={url()} class={size()} />
            <Show when={!props.onForm}>
              <Btn small kind="ghost" class="max-md:h-10" onClick={() => leaveSignIn(props.s.id)}>
                Cancel
              </Btn>
            </Show>
          </span>
        )}
      </Show>
    </Show>
  )
}

export function PageLink(props: { url: string; class?: string }) {
  return (
    <a
      href={props.url}
      target="_blank"
      rel="noopener noreferrer"
      class={`relative tap inline-flex h-7 shrink-0 items-center justify-center gap-1.5 rounded-lg border border-line bg-raised px-2.5 text-[12.5px] font-medium whitespace-nowrap hover:border-faint ${props.class ?? ''}`}
    >
      Open again
      <ArrowUpRight size={13} />
    </a>
  )
}
