import type { AppCall } from '../proto/AppCall'
import type { Machine } from '../proto/Machine'
import type { Project } from '../proto/Project'
import type { Thread } from '../proto/Thread'

export function computerProject(projects: Iterable<Project>, machine: string | null | undefined): Project | undefined {
  if (!machine) return undefined
  let found: Project | undefined
  for (const p of projects) {
    if (p.default_machine !== machine) continue
    if (!found || p.created_at < found.created_at || (p.created_at === found.created_at && p.id < found.id)) found = p
  }
  return found
}

export type SourceSnapshot = {
  projects: Project[]
  machines: Machine[]
  threads: Thread[]
}

export type MergedSnapshot = {
  projects: Project[]
  machines: Machine[]
  threads: Thread[]
  localMachineId: string | null
  localProjectId: string | null
  localThreadIds: Set<string>
}

export function withLocal(hub: Thread, local: Thread): Thread {
  return {
    ...hub,
    status: local.status,
    last_seq: Math.max(hub.last_seq, local.last_seq),
    updated_at: Math.max(hub.updated_at, local.updated_at),
    session_id: local.session_id ?? hub.session_id,
  }
}

export function mergeSources(hub: SourceSnapshot | null, local: SourceSnapshot | null): MergedSnapshot {
  const localMachine = local?.machines[0] ?? null
  const localProject = local?.projects[0] ?? null
  const localMachineId = localMachine?.id ?? null
  const localProjectId = localProject?.id ?? null
  const localThreadIds = new Set((local?.threads ?? []).map((t) => t.id))

  const machinesById = new Map<string, Machine>()
  for (const m of hub?.machines ?? []) machinesById.set(m.id, m)
  if (localMachine) {
    const existing = machinesById.get(localMachine.id)
    machinesById.set(localMachine.id, {
      ...(existing ?? localMachine),
      status: 'connected',
      info: localMachine.info ?? existing?.info,
      last_seen: localMachine.last_seen ?? existing?.last_seen,
    })
  }

  const projectsById = new Map<string, Project>()
  for (const p of hub?.projects ?? []) projectsById.set(p.id, p)
  const hubProjectForLocal = computerProject(projectsById.values(), localMachineId)
  if (localProject && !hubProjectForLocal) {
    projectsById.set(localProject.id, localProject)
  }

  const threadsById = new Map<string, Thread>()
  for (const t of hub?.threads ?? []) threadsById.set(t.id, t)
  const targetLocalProjectId = hubProjectForLocal?.id ?? localProjectId
  for (const lt of local?.threads ?? []) {
    const existing = threadsById.get(lt.id)
    if (existing) {
      threadsById.set(lt.id, withLocal(existing, lt))
    } else {
      threadsById.set(lt.id, {
        ...lt,
        project: targetLocalProjectId ?? lt.project,
        machine: localMachineId ?? lt.machine,
      })
    }
  }

  return {
    projects: [...projectsById.values()],
    machines: [...machinesById.values()],
    threads: [...threadsById.values()],
    localMachineId,
    localProjectId,
    localThreadIds,
  }
}

export type ComputerLink =
  { kind: 'none' } | { kind: 'unknown' } | { kind: 'paired' } | { kind: 'unpaired' } | { kind: 'elsewhere'; hub: string }

function hostOf(url: string): string {
  try {
    return new URL(url).host
  } catch {
    return url
  }
}

export function computerLink(
  hub: SourceSnapshot | null,
  local: SourceSnapshot | null,
  runnerHubUrl: string,
  hubOrigin: string,
): ComputerLink {
  const id = local?.machines[0]?.id
  if (!id) return { kind: 'none' }
  if (!hub) return { kind: 'unknown' }
  if (hub.machines.some((m) => m.id === id && m.status !== 'destroyed')) return { kind: 'paired' }
  const runnerHub = runnerHubUrl.trim() ? hostOf(runnerHubUrl.trim()) : ''
  if (runnerHub && runnerHub !== hostOf(hubOrigin)) return { kind: 'elsewhere', hub: runnerHub }
  return { kind: 'unpaired' }
}

export type RouteContext = {
  hubConnected: boolean
  localConnected: boolean
  localMachineId: string | null
  localProjectId: string | null
  isLocalThread: (id: string) => boolean
  isLocalProject: (id: string) => boolean
}

const LOCAL_THREAD_OPS = new Set<AppCall['op']>([
  'subscribe',
  'earlier',
  'find',
  'event_detail',
  'unsubscribe',
  'send',
  'delete_thread',
  'interrupt',
  'stop_agent',
  'respond',
  'update_thread',
  'list_dir',
  'read_file',
  'changes',
  'git',
  'term_open',
  'term_attach',
  'term_input',
  'term_resize',
  'term_close',
])

const LOCAL_FALLBACK_OPS = new Set<AppCall['op']>(['get_settings', 'list_providers', 'list_tools', 'presence'])

export function pickTransport(call: AppCall, ctx: RouteContext): 'local' | 'hub' {
  if (!ctx.localConnected) return 'hub'

  if (LOCAL_THREAD_OPS.has(call.op) && 'thread' in call && typeof call.thread === 'string') {
    return ctx.isLocalThread(call.thread) ? 'local' : 'hub'
  }
  if (call.op === 'create_thread') {
    if (
      (ctx.localMachineId && call.machine === ctx.localMachineId) ||
      (ctx.localProjectId && call.project === ctx.localProjectId) ||
      (!!call.project && ctx.isLocalProject(call.project))
    ) {
      return 'local'
    }
    return 'hub'
  }
  if ((call.op === 'list_folders' || call.op === 'claude_sessions') && ctx.localMachineId && call.machine === ctx.localMachineId) {
    return 'local'
  }
  if (!ctx.hubConnected && LOCAL_FALLBACK_OPS.has(call.op)) {
    return 'local'
  }
  return 'hub'
}
