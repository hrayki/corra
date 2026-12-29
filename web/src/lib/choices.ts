import type { AgentChoices } from '../proto/AgentChoices'
import type { AgentKind } from '../proto/AgentKind'
import type { HarnessInfo } from '../proto/HarnessInfo'
import type { Machine } from '../proto/Machine'
import type { AgentSettings } from '../proto/AgentSettings'
import type { Access } from '../proto/Access'
import type { Choice } from '../proto/Choice'

export const EFFORTS: Record<string, string> = {
  none: 'None',
  minimal: 'Minimal',
  low: 'Low',
  medium: 'Medium',
  high: 'High',
  xhigh: 'xHigh',
  max: 'Max',
  ultra: 'Ultra',
  persistent: 'Persistent',
}

export function normalizeModeId(id: string | undefined): string | undefined {
  return id === 'accept-edits' ? 'acceptEdits' : id
}

export function findModel(list: Choice[], id: string | undefined): Choice | undefined {
  if (!id) return undefined
  return (
    list.find((c) => c.id === id) ??
    list.find((c) => c.resolved_model === id && c.id !== 'default') ??
    list.find((c) => c.resolved_model === id)
  )
}

const plain = (id: string | undefined) => (id && /^[a-z]+$/.test(id) ? id[0].toUpperCase() + id.slice(1) : id)

export function modelLabel(id: string | undefined, models: Choice[] = []): string | undefined {
  if (!id) return undefined
  const m = /^claude-([a-z]+)-(\d+)(?:-(\d{1,2}))?(?:-\d{8})?$/.exec(id)
  if (m) return `${plain(m[1])} ${m[2]}${m[3] ? `.${m[3]}` : ''}`
  return findModel(models, id)?.name ?? plain(id)
}

const ACCESS: Access[] = ['read', 'edits', 'workspace', 'reviewed', 'unchecked', 'full']
const accessOf = (m: Choice) => ACCESS.indexOf(m.access ?? 'read')

function closestMode(offered: Choice[], wanted: Choice, usual: string): Choice | undefined {
  const allowed = offered.filter((m) => m.access && accessOf(m) <= accessOf(wanted))
  const most = Math.max(...allowed.map(accessOf))
  const tied = allowed.filter((m) => accessOf(m) === most)
  return tied.find((m) => m.id === usual) ?? tied[0]
}

export function noModeAsCareful(from: HarnessInfo, mode: Choice, to: HarnessInfo): string | undefined {
  if (!to.modes.length || from.kind === to.kind) return undefined
  const known = from.modes.find((m) => m.id === mode.id)
  if (to.modes.some((m) => m.access && accessOf(m) <= accessOf(known ?? mode))) return undefined
  const usual = to.modes.find((m) => m.id === to.default_mode)
  return `Runs in ${usual?.name ?? to.default_mode}: no mode here is as careful as ${mode.name}.`
}

export function closestEffort(wanted: string | undefined, offered: Choice[]): string | undefined {
  if (!wanted || !offered.length || offered.some((e) => e.id === wanted)) return wanted
  const order = Object.keys(EFFORTS)
  const ranked = offered.filter((e) => order.includes(e.id)).sort((a, b) => order.indexOf(a.id) - order.indexOf(b.id))
  const below = ranked.filter((e) => order.indexOf(e.id) <= order.indexOf(wanted)).at(-1)
  return (below ?? ranked[0] ?? offered[0]).id
}

export type Session = { model?: string; models?: Choice[]; modes?: Choice[] }

export function offered(all: AgentChoices[], agent: AgentKind, machine?: Machine, session: Session = {}): Session {
  const installed = machine?.info?.agents.find((a) => a.kind === agent)
  const stuck = installed?.update?.state === 'outdated' ? installed.version : undefined
  const mine = all.filter((c) => c.agent === agent)
  const listed = mine.find((c) => c.version === stuck) ?? mine[0]
  const model = session.model ?? listed?.model
  const modes = session.modes?.length ? session.modes : listed?.modes
  if (!listed) return { model, modes, models: session.models }
  const own = (session.models ?? []).filter((m) => !listed.models.some((l) => l.id === m.id))
  return { model, modes, models: [...listed.models, ...own] }
}

export type PickerInput = {
  harness: HarnessInfo
  settings: AgentSettings
  models: Choice[]
  modes?: Choice[]
  efforts?: Choice[]
  model?: string
  mode?: string
}

export function pickerState(p: PickerInput) {
  const h = p.harness
  const modelId = p.settings.model ?? h.default_model ?? p.model
  const model = findModel(p.models, modelId)
  const efforts = (model?.efforts ?? (model && model.id === p.model ? p.efforts : undefined) ?? []).map((e) => ({
    ...e,
    name: EFFORTS[e.id] ?? e.name,
  }))
  const effort = closestEffort(p.settings.effort, efforts)
  const all = p.modes?.length ? p.modes.map((m) => ({ ...m, id: normalizeModeId(m.id)! })) : h.modes
  const gated = new Set(h.auto_mode_per_model ? h.modes.filter((m) => m.auto_mode).map((m) => m.id) : [])
  const missing = (m: Choice) => m.if_offered === true && (all === h.modes || !all.some((o) => o.id === m.id))
  const modes = all.filter((m) => (!gated.has(m.id) || model?.supports_auto_mode === true) && !missing(m))
  const stored = normalizeModeId(p.settings.permission_mode) ?? normalizeModeId(p.mode) ?? h.default_mode
  const chosen = h.modes.find((m) => m.id === stored)
  const refused = !!chosen && (missing(chosen) || (!!model && gated.has(chosen.id) && model.supports_auto_mode !== true))
  const id = refused
    ? closestMode(
        h.modes.filter((m) => !gated.has(m.id) && !missing(m)),
        chosen,
        h.default_mode,
      )?.id
    : stored
  const mode =
    all.find((m) => m.id === id) ?? h.modes.find((m) => m.id === id) ?? (id ? { id, name: id } : (all[0] ?? { id: '', name: '' }))
  const named =
    model?.id === 'default' ? (p.models.find((c) => c.id !== 'default' && c.resolved_model === model.resolved_model) ?? model) : model
  return {
    model,
    modelName: named?.name ?? plain(p.settings.model ?? (h.default_model ? undefined : p.model)) ?? 'Default',
    efforts,
    effort,
    effortName: !effort
      ? ''
      : (efforts.find((c) => c.id === effort)?.name ??
        (efforts.length || !h.supports_effort ? '' : (EFFORTS[effort] ?? plain(effort) ?? ''))),
    modes,
    mode,
  }
}
