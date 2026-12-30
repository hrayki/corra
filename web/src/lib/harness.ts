import type { AgentKind } from '../proto/AgentKind'
import type { HarnessInfo } from '../proto/HarnessInfo'
import type { Machine } from '../proto/Machine'

export function blankHarness(kind: AgentKind): HarnessInfo {
  return {
    kind,
    name: kind,
    vendor: '',
    model_provider: '',
    protocol: 'acp',
    works_without_login: false,
    supports_fork: false,
    supports_fork_at_turn: false,
    supports_rewind: false,
    supports_subagents: false,
    supports_background_work: false,
    supports_stop_task: false,
    supports_usage: false,
    supports_effort: false,
    tells_model_switch: false,
    supports_permission_modes: false,
    sessions_change_account: false,
    supports_images: false,
    installs_itself: false,
    auto_mode_per_model: false,
    versions_bring_models: false,
    titles_itself: false,
    models: [],
    modes: [],
    default_mode: '',
    custom_modes: false,
    efforts: [],
    shared: { skills: 'session', memory: 'session', attribution: 'session', telemetry: 'session' },
    compaction: { auto_off: false, auto_window: false, in_timeline: false },
    images: {
      limits: { formats: [], long_edge: 0, tokens: 0, pixels_per_token: 0, image_bytes: 0, per_request: 0, request_bytes: 0, window: 0 },
      models: [],
    },
  }
}

export function withSession(h: HarnessInfo, session?: HarnessInfo): HarnessInfo {
  if (!session || session.kind !== h.kind || session.protocol !== 'acp') return h
  return {
    ...h,
    supports_fork: session.supports_fork,
    supports_fork_at_turn: h.supports_fork_at_turn && session.supports_fork_at_turn,
    supports_rewind: h.supports_rewind && session.supports_rewind,
    supports_stop_task: h.supports_stop_task && session.supports_stop_task,
    supports_images: session.supports_images,
  }
}

export function pickHarness(kind: AgentKind, known: HarnessInfo[], opts: { session?: HarnessInfo; machine?: Machine } = {}): HarnessInfo {
  const onMachine = opts.machine?.info?.agents?.find((a) => a.kind === kind)?.harness
  return withSession(known.find((h) => h.kind === kind) ?? onMachine ?? blankHarness(kind), opts.session)
}

export function byHarnessOrder(harnesses: HarnessInfo[]) {
  const rank = new Map(harnesses.map((h, i) => [h.kind, i]))
  return (a: AgentKind, b: AgentKind) => (rank.get(a) ?? harnesses.length) - (rank.get(b) ?? harnesses.length)
}

export type Offer = { harness: HarnessInfo; installed: boolean; ready: boolean; note?: string }

export function offers(known: HarnessInfo[], machine?: Machine): Offer[] {
  const listed = machine?.info?.agents
  return known.map((h) => {
    if (!listed) return { harness: h, installed: true, ready: true }
    const here = listed.find((a) => a.kind === h.kind)
    if (here || h.installs_itself) return { harness: h, installed: !!here && (!!here.version || !h.installs_itself), ready: true }
    return { harness: h, installed: false, ready: false, note: 'Not installed on this machine' }
  })
}

export function defaultAgent(
  chosen: AgentKind | undefined,
  lastAgent: string | undefined,
  harnesses: HarnessInfo[],
  machine?: Machine,
  logins: AgentKind[] = [],
): AgentKind {
  if (chosen) return chosen
  const all = offers(harnesses, machine)
  const ready = all.filter((o) => o.ready)
  const pick =
    ready.find((o) => o.harness.kind === lastAgent) ??
    ready.find((o) => logins.includes(o.harness.kind)) ??
    (machine ? ready.find((o) => o.installed) : undefined) ??
    ready.find((o) => o.harness.works_without_login) ??
    ready[0] ??
    all[0]
  return pick?.harness.kind ?? 'claude'
}

export function canFork(h: HarnessInfo, lastTurn: boolean, anchored: boolean): boolean {
  return h.supports_fork && (lastTurn || (h.supports_fork_at_turn && anchored))
}
