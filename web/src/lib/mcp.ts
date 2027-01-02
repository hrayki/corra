import { createRoot, createSignal, untrack } from 'solid-js'
import type { McpHolder } from '../proto/McpHolder'
import type { McpServerInfo } from '../proto/McpServerInfo'
import type { McpState } from '../proto/McpState'
import type { Project } from '../proto/Project'
import type { Thread } from '../proto/Thread'
import { createKept } from './kept'
import { isManager } from './managers'
import type { CallOf } from './reply'
import { hubConnected, state } from './state'
import { call } from './transport'

const [wanted, setWanted] = createSignal(false)
const saved = createRoot(() =>
  createKept(
    'mcp',
    () => wanted() && {},
    () => call({ op: 'list_mcp' }),
    { when: hubConnected, rows: 'id' },
  ),
)

export function mcpServers(): McpServerInfo[] | undefined {
  untrack(() => {
    if (!wanted()) setWanted(true)
  })
  return saved.value()
}

export const mcpFailed = () => (saved.value() ? undefined : saved.error())

export const receiveMcp = (servers: McpServerInfo[]) => saved.set(servers)

export const mcpServer = (id: string) => mcpServers()?.find((s) => s.id === id)

export const stillThere = (ids: string[]) => (mcpServers() ? ids.filter(mcpServer) : ids)

export const mcpNamed = (name: string) => mcpServers()?.find((s) => s.name === name)

export const shortAddress = (url: string) => url.replace(/^https:\/\//, '').replace(/\/$/, '')

export const hostOf = (url: string) =>
  shortAddress(url)
    .replace(/^http:\/\//, '')
    .split('/')[0]

export const mcpOfProject = (project: string) => (mcpServers() ?? []).filter((s) => s.projects.includes(project))

export const mcpOfThread = (thread: Thread) =>
  (mcpServers() ?? [])
    .filter((s) => s.threads.includes(thread.id) || s.projects.includes(thread.project))
    .map((server) => ({ server, own: server.threads.includes(thread.id) }))

const byTitle = (a: Thread, b: Thread) => a.title.localeCompare(b.title)

export function holdersOf(server: McpServerInfo): { managers: Thread[]; projects: Project[]; threads: Thread[] } {
  const held = server.threads.flatMap((id) => state.threads[id] ?? []).sort(byTitle)
  return {
    managers: held.filter(isManager),
    projects: server.projects.flatMap((id) => state.projects[id] ?? []).sort((a, b) => a.name.localeCompare(b.name)),
    threads: held.filter((t) => !isManager(t)),
  }
}

export const needsTheUser = (s: McpState) => s.kind === 'sign_in' || s.kind === 'token' || s.kind === 'client'

export function mcpTrouble(s: McpServerInfo): string | undefined {
  switch (s.state.kind) {
    case 'fine':
      return undefined
    case 'sign_in':
      return s.signed_in_at ? 'Signed out' : 'Not signed in'
    case 'token':
      return 'Needs a new token'
    case 'client':
      return 'Needs a client ID'
    case 'away':
      return 'Not answering'
  }
}

export const mcpWaitingForYou = () => (mcpServers() ?? []).filter((s) => needsTheUser(s.state))

export const lookAtMcp = (at: Omit<CallOf<'look_mcp'>, 'op'>) => call({ op: 'look_mcp', ...at })

export const askMcp = () => saved.ask()

export async function addMcp(server: Omit<CallOf<'add_mcp'>, 'op'>) {
  const added = await call({ op: 'add_mcp', ...server })
  await saved.ask()
  return added
}

export async function changeMcp(server: string, change: Omit<CallOf<'change_mcp'>, 'op' | 'server'>) {
  const changed = await call({ op: 'change_mcp', server, ...change })
  await saved.ask()
  return changed
}

export const switchMcpTool = (server: string, tool: string, on: boolean) => call({ op: 'switch_mcp_tool', server, tool, on })

export const giveMcp = (server: string, to: McpHolder, given: boolean) => call({ op: 'give_mcp', server, to, given })

export const signInToMcp = async (server: string) => (await call({ op: 'sign_in_mcp', server })).url

export const signOutOfMcp = (server: string) => call({ op: 'sign_out_mcp', server })

export const tryMcp = (server: string) => call({ op: 'try_mcp', server })

export async function removeMcp(server: string) {
  await call({ op: 'remove_mcp', server })
  await saved.ask()
}
