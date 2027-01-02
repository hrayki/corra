import { hear, type Call } from '../heard'
import { state } from '../../src/lib/state'

export * from '../../src/lib/transport'

const usual = (c: Call) => {
  if (c.op === 'create_manager') return { ...state.threads['c2'], id: 'c5' }
  if (c.op === 'make_manager') return { ...state.threads[c.thread as string], project: 'h-new' }
  if (c.op === 'unpushed_work') return []
  if (c.op === 'threads_alike') return null
  if (c.op === 'list_env') return [{ key: 'env:notes', label: 'Notes', var: 'NOTES_TOKEN' }]
  if (c.op === 'project_setup_log') return { setups: [] }
  return null
}

export const call = (c: Call) => hear(c, usual)
