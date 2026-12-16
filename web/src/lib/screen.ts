import type { HubPhase } from './model'

export type Screen = 'loading' | 'setup' | 'signin' | 'unreachable' | 'ready'

export type ScreenInputs = { hub: HubPhase; local: boolean; offline: boolean; setupOpen: boolean }

export function screenOf(i: ScreenInputs): Screen {
  if (i.setupOpen) return 'setup'
  if (i.offline) return 'ready'
  if (i.hub === 'signin') return 'signin'
  if (i.hub === 'open' || i.local) return 'ready'
  if (i.hub === 'unset') return 'setup'
  if (i.hub === 'unreachable') return 'unreachable'
  return 'loading'
}

export function canLeaveSetup(i: ScreenInputs): boolean {
  if (!i.setupOpen) return false
  const under = screenOf({ ...i, setupOpen: false })
  return under !== 'setup' && under !== 'loading'
}
