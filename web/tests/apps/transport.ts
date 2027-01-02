import { hear, type Call } from '../heard'

export * from '../../src/lib/transport'

export const call = (c: Call) => hear(c, () => ({ result: {} }))
