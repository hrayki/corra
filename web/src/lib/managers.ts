import type { ManagerPlace } from '../proto/ManagerPlace'
import type { Project } from '../proto/Project'
import type { Thread } from '../proto/Thread'
import type { CallOf } from './reply'
import { state } from './state'
import { call } from './transport'

type Making = Omit<CallOf<'create_manager'>, 'op'>
type Change = Omit<CallOf<'update_project'>, 'op' | 'project'>

export const managerHome = (t: Thread): Project | undefined => {
  const p = state.projects[t.project]
  return p?.trusted ? p : undefined
}

export const isManager = (t: Thread) => !!managerHome(t)

export const managerHomes = () => Object.values(state.projects).filter((p) => p.trusted)

export const createManager = (making: Making) => call({ op: 'create_manager', ...making })

export const makeManager = (thread: string, place: ManagerPlace) => call({ op: 'make_manager', thread, place })

export const endManager = (thread: string, project: string) => call({ op: 'end_manager', thread, project })

export const changeManagerHome = (home: string, change: Change) => call({ op: 'update_project', project: home, ...change })
