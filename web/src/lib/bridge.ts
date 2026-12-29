import type { CorraDesktopApi } from '../../../desktop/src/shared/bridge.ts'

export type { CorraDesktopApi, Downloading, EditMenu, HubProfile, UpdateState } from '../../../desktop/src/shared/bridge.ts'

declare global {
  interface Window {
    corraDesktop?: CorraDesktopApi
  }
}

export function desktop(): CorraDesktopApi | null {
  return typeof window !== 'undefined' && window.corraDesktop ? window.corraDesktop : null
}
