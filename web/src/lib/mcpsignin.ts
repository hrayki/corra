import { createSignal } from 'solid-js'
import type { McpServerInfo } from '../proto/McpServerInfo'
import { desktop } from './bridge'
import { mcpServer, signInToMcp } from './mcp'
import { now } from './now'

type Opened = { url: string; before?: number; until: number }

const LASTS = 10 * 60_000

const [opened, setOpened] = createSignal<Record<string, Opened | undefined>>({})

export function signInPage(s: McpServerInfo): string | undefined {
  const page = opened()[s.id]
  return page && page.before === s.signed_in_at && page.until > now() ? page.url : undefined
}

export const leaveSignIn = (server: string) => setOpened({ ...opened(), [server]: undefined })

export async function openSignIn(server: string): Promise<void> {
  const tab = desktop() ? null : window.open('', '_blank')
  if (tab) tab.opener = null
  try {
    const url = await signInToMcp(server)
    if (!/^https?:\/\//i.test(url)) throw new Error('The server gave an address that isn’t a web page.')
    setOpened({ ...opened(), [server]: { url, before: mcpServer(server)?.signed_in_at, until: Date.now() + LASTS } })
    if (tab) tab.location.replace(url)
    else window.open(url, '_blank', 'noopener')
  } catch (e) {
    tab?.close()
    throw e
  }
}
