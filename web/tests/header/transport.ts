import { hear, type Call } from '../heard'

export * from '../../src/lib/transport'

export const call = (c: Call) => hear(c, () => (c.op === 'subscribe' ? new Promise(() => {}) : null))
