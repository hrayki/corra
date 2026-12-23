import type { HubVersion } from '../../src/proto/HubVersion'

export * from '../../src/lib/transport'

declare global {
  interface Window {
    asked: string[]
    hubAnswers(version: Partial<HubVersion>): void
  }
}

let waiting: ((version: Partial<HubVersion>) => void) | undefined
window.asked = []
window.hubAnswers = (version) => waiting?.(version)

export function call(c: { op: string }): Promise<unknown> {
  window.asked.push(c.op)
  return c.op === 'hub_version' ? new Promise((done) => (waiting = done)) : Promise.resolve(null)
}
