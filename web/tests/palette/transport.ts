import type { Searched } from '../../src/proto/Searched'

export * from '../../src/lib/transport'

declare global {
  interface Window {
    asked: string[]
    answer(query: string, found: Searched): void
    openSwitcher(): void
  }
}

const waiting = new Map<string, (found: Searched) => void>()
window.asked = []
window.answer = (query, found) => waiting.get(query)?.(found)

export function call(c: { op: string; query?: string }): Promise<unknown> {
  if (c.op === 'search' && c.query !== undefined) {
    const query = c.query
    window.asked.push(query)
    return new Promise((done) => waiting.set(query, done))
  }
  return c.op === 'subscribe' ? new Promise(() => {}) : Promise.resolve(null)
}
