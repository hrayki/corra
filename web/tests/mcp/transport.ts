import { hear, type Call } from '../heard'
import { servers } from './servers'

export * from '../../src/lib/transport'

const usual = (c: Call) => {
  if (c.op === 'list_mcp') return servers()
  if (c.op === 'look_mcp') return { needs: 'token', can_sign_in: false, name: 'depths', back: 'https://corra.test/mcp/signed-in' }
  if (c.op === 'add_mcp') return { ...servers()[0], id: 's9', name: c.name }
  if (c.op === 'change_mcp') return { ...servers()[0], name: c.name ?? 'tideboard' }
  if (c.op === 'sign_in_mcp') return { url: 'https://tideboard.test/authorize' }
  return null
}

export const call = (c: Call) => hear(c, usual)
