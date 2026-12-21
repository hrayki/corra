import type { HarnessInfo } from '../proto/HarnessInfo'
import type { AgentSettings } from '../proto/AgentSettings'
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
  const efforts = model?.efforts ?? (model && model.id === p.model ? p.efforts : undefined) ?? []
  const effort = p.settings.effort
  const all = p.modes?.length ? p.modes.map((m) => ({ ...m, id: normalizeModeId(m.id)! })) : h.modes
  const gated = new Set(h.auto_mode_per_model ? h.modes.filter((m) => m.auto_mode).map((m) => m.id) : [])
  const modes = all.filter((m) => !gated.has(m.id) || model?.supports_auto_mode === true)
  const stored = normalizeModeId(p.settings.permission_mode) ?? normalizeModeId(p.mode) ?? h.default_mode
  const mode = all.find((m) => m.id === stored) ?? h.modes.find((m) => m.id === stored) ?? { id: stored, name: stored }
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
