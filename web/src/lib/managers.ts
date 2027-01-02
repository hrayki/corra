import type { ManagerPlace } from '../proto/ManagerPlace'
import type { Project } from '../proto/Project'
import type { Thread } from '../proto/Thread'
import { listed } from './format'
import type { CallOf } from './reply'
import { state } from './state'
import { call } from './transport'

export type NewManager = Omit<CallOf<'create_manager'>, 'op'>
type Change = Omit<CallOf<'update_project'>, 'op' | 'project' | 'rules'>

export const projectList = () => Object.values(state.projects).filter((p) => !p.trusted)

export const managerHome = (t: Thread | undefined): Project | undefined => {
  const p = t && state.projects[t.project]
  return p?.trusted ? p : undefined
}

export const isManager = (t: Thread | undefined) => !!managerHome(t)

export const managerHomes = () => Object.values(state.projects).filter((p) => p.trusted)

export const managers = () =>
  Object.values(state.threads)
    .filter((t) => !t.hidden_at && isManager(t))
    .sort((a, b) => a.created_at - b.created_at)

export const managersIn = (home: string, but?: string) => managers().filter((t) => t.project === home && t.id !== but)

export const homeName = (home: string) => listed(managersIn(home).map((t) => t.title)) || 'Manager'

export const createManager = (making: NewManager) => call({ op: 'create_manager', ...making })

export const makeManager = (thread: string, place: ManagerPlace, rules?: string) => call({ op: 'make_manager', thread, place, rules })

export const endManager = (thread: string, project: string) => call({ op: 'end_manager', thread, project })

export const changeManagerRules = (thread: string, rules: string) => call({ op: 'set_manager_rules', thread, rules })

export const changeManagerHome = (home: string, change: Change) => call({ op: 'update_project', project: home, ...change })
