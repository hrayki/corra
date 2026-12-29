import type { HubVersion } from '../proto/HubVersion'
import { errorText } from './action'
import { agentChanges } from './agentupdates'
import { desktop } from './bridge'
import { desktopUpdateReady } from './desktop'
import { hubConnected, state } from './state'
import { call } from './transport'

export type Checked = { hub: HubVersion | null; found: boolean; error: string }

export const changes = () => agentChanges(Object.values(state.machines), state.harnesses)

export async function checkForUpdates(hub: boolean): Promise<Checked> {
  const [hubRes, appRes, agentsRes] = await Promise.allSettled([
    hub ? call({ op: 'hub_version', check: true }) : Promise.resolve(null),
    desktop()?.updates.check() ?? Promise.resolve(null),
    hubConnected() ? call({ op: 'check_agents' }) : Promise.resolve(null),
  ])
  const version = hubRes.status === 'fulfilled' ? hubRes.value : null
  const app = appRes.status === 'fulfilled' ? appRes.value : null
  const hubError = hubRes.status === 'rejected' ? errorText(hubRes.reason) : version?.check_error
  const appError = appRes.status === 'rejected' ? errorText(appRes.reason) : app?.status === 'failed' ? undefined : app?.error
  const agentsError = agentsRes.status === 'rejected' ? errorText(agentsRes.reason) : undefined
  const agents = changes().some((c) => c.state !== 'away')
  return { hub: version, found: !!version?.update || desktopUpdateReady(app) || agents, error: hubError || appError || agentsError || '' }
}
