import { hear, type Call } from '../heard'
import { state } from '../../src/lib/state'

export * from '../../src/lib/transport'

const SERVER = { id: 's1', name: 'tideboard', url: 'https://tideboard.test/mcp', sign_in: 'none', state: { kind: 'fine' } }
const servers = [{ ...SERVER, projects: ['p-site'], threads: [], tools: [] }]

const usual = (c: Call) => {
  if (c.op === 'list_mcp') return servers
  if (c.op === 'create_manager') return { ...state.threads['c2'], id: 'c5' }
  if (c.op === 'make_manager') return { ...state.threads[c.thread as string], project: 'h-new' }
  if (c.op === 'unpushed_work') return []
  if (c.op === 'threads_alike') return null
  if (c.op === 'list_env') return [{ key: 'env:notes', label: 'Notes', var: 'NOTES_TOKEN' }]
  if (c.op === 'project_setup_log') return { setups: [] }
  return null
}

export const call = (c: Call) => hear(c, usual)
