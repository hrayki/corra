import { createSignal } from 'solid-js'
import type { McpServerInfo } from '../proto/McpServerInfo'
import { desktop } from './bridge'
import { askMcp, signInToMcp } from './mcp'

const [opened, setOpened] = createSignal<Record<string, string | undefined>>({})

export const signInPage = (s: McpServerInfo) => (s.signing_in ? opened()[s.id] : undefined)

export const leaveSignIn = (server: string) => setOpened({ ...opened(), [server]: undefined })

export async function openSignIn(server: string): Promise<void> {
  const tab = desktop() ? null : window.open('', '_blank')
  if (tab) tab.opener = null
  leaveSignIn(server)
  try {
    const url = await signInToMcp(server)
    if (!/^https?:\/\//i.test(url)) throw new Error('The server gave an address that isn’t a web page.')
    if (tab) tab.location.replace(url)
    else window.open(url, '_blank', 'noopener')
    await askMcp()
    setOpened({ ...opened(), [server]: url })
  } catch (e) {
    tab?.close()
    throw e
  }
}
