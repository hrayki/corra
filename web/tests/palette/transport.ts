import type { Searched } from '../../src/proto/Searched'
import { hear, type Call } from '../heard'

export * from '../../src/lib/transport'

declare global {
  interface Window {
    answer(query: string, found: Searched): void
    openSwitcher(): void
  }
}

const waiting = new Map<unknown, (found: Searched) => void>()
window.answer = (query, found) => waiting.get(query)?.(found)

export const call = (c: Call) =>
  hear(c, () => {
    if (c.op === 'search') return new Promise((done) => waiting.set(c.query, done))
    return c.op === 'subscribe' ? new Promise(() => {}) : null
  })
