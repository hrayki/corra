export * from '../../src/lib/transport'

import { setState, state } from '../../src/lib/state'
import type { AppCall } from '../../src/proto/AppCall'

window.diskCalls = []

export function call(c: AppCall): Promise<unknown> {
  window.diskCalls.push(c)
  switch (c.op) {
    case 'list_env':
      return Promise.resolve([])
    case 'project_setup_log':
      return Promise.resolve({ env_injected: [], tools: [] })
    case 'update_project': {
      const p = state.projects[c.project]
      if (!p) return Promise.reject(new Error('no such project'))
      const disk_gb = c.disk_gb ?? p.disk_gb
      setState('projects', p.id, 'disk_gb', disk_gb)
      return Promise.resolve({ ...p, disk_gb })
    }
    default:
      return Promise.resolve({})
  }
}
