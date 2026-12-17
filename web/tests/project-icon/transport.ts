export * from '../../src/lib/transport'

import { setState, state } from '../../src/lib/state'
import type { AppCall } from '../../src/proto/AppCall'
import type { Project } from '../../src/proto/Project'

window.iconCalls = []
window.icons = []

export function call(c: AppCall): Promise<unknown> {
  window.iconCalls.push(c)
  switch (c.op) {
    case 'list_env':
      return Promise.resolve([])
    case 'project_setup_log':
      return Promise.resolve({ env_injected: [], tools: [] })
    case 'set_project_icon': {
      const p = state.projects[c.project]
      if (!p) return Promise.reject(new Error('no such project'))
      const icon = String(window.icons.length + 1).repeat(64)
      window.icons.push(icon)
      setState('projects', p.id, 'icon', icon)
      const updated: Project = { ...p, icon }
      return Promise.resolve(updated)
    }
    case 'remove_project_icon': {
      const p = state.projects[c.project]
      if (!p) return Promise.reject(new Error('no such project'))
      setState('projects', p.id, 'icon', undefined)
      const updated: Project = { ...p, icon: undefined }
      return Promise.resolve(updated)
    }
    default:
      return Promise.resolve({})
  }
}
