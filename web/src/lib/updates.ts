import type { HubVersion } from '../proto/HubVersion'
import { errorText } from './action'
import { desktop } from './bridge'
import { desktopUpdateReady } from './desktop'
import { call } from './transport'

export type Checked = { hub: HubVersion | null; found: boolean; error: string }

export async function checkForUpdates(hub: boolean): Promise<Checked> {
  const [hubRes, appRes] = await Promise.allSettled([
    hub ? call({ op: 'hub_version', check: true }) : Promise.resolve(null),
    desktop()?.updates.check() ?? Promise.resolve(null),
  ])
  const version = hubRes.status === 'fulfilled' ? hubRes.value : null
  const app = appRes.status === 'fulfilled' ? appRes.value : null
  const hubError = hubRes.status === 'rejected' ? errorText(hubRes.reason) : version?.check_error
  const appError = appRes.status === 'rejected' ? errorText(appRes.reason) : app?.status === 'error' ? app.error : undefined
  return { hub: version, found: !!version?.update || desktopUpdateReady(app), error: hubError || appError || '' }
}
