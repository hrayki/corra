import { batch } from 'solid-js'
import type { AgentKind } from '../proto/AgentKind'
import type { AgentSettings } from '../proto/AgentSettings'
import type { GithubSignIn } from '../proto/GithubSignIn'
import type { PlanSignIn } from '../proto/PlanSignIn'
import type { SettingChange } from '../proto/SettingChange'
import { hubConnected, setState, state } from './state'
import { keep, recall } from './kept'
import { call } from './transport'

export const PLANS: Partial<Record<AgentKind, string>> = { codex: 'ChatGPT', grok: 'Grok' }

const keepSignIn = (of: 'github' | 'plan', key: Record<string, string>, now: GithubSignIn | PlanSignIn) => {
  if (now.state !== 'waiting') keep(of, key, now)
}

async function recallGithub() {
  const last = await recall<GithubSignIn>('github', {})
  if (last && !state.github) setState('github', last.value)
}

async function recallPlan(agent: AgentKind) {
  const last = await recall<PlanSignIn>('plan', { agent })
  if (last && !state.plans[agent]) setState('plans', agent, last.value)
}

export async function github(op: 'github_auth' | 'github_sign_in' | 'github_cancel_sign_in' | 'github_sign_out') {
  if (op === 'github_auth' && !state.github) void recallGithub()
  const next = await call({ op })
  setState('github', next)
  keepSignIn('github', {}, next)
}

let planSeq = 0
const asked: Partial<Record<AgentKind, number>> = {}

export function notePlanPush(agent: AgentKind) {
  delete asked[agent]
}

export async function plan(op: 'plan_auth' | 'plan_sign_in' | 'plan_cancel_sign_in' | 'plan_sign_out', agent: AgentKind) {
  const seq = ++planSeq
  asked[agent] = seq
  if (op === 'plan_auth' && !state.plans[agent]) void recallPlan(agent)
  const next = await call({ op, agent })
  if (asked[agent] === seq) {
    setState('plans', agent, next)
    keepSignIn('plan', { agent }, next)
  }
  return next
}

export async function refreshUsage(agent?: AgentKind) {
  const list = await call({ op: 'refresh_usage', ...(agent ? { agent } : {}) })
  batch(() => {
    for (const u of list) setState('usage', u.agent, u)
  })
  return list
}

export async function updateSettings(change: SettingChange) {
  const next = await call({ op: 'set_settings', settings: change })
  setState('settings', next)
  return next
}

export function rememberPick(agent: AgentKind, settings: AgentSettings) {
  const { permission_mode: _, ...kept } = settings
  if (!hubConnected() || !Object.keys(kept).length) return
  void call({ op: 'set_pick', agent, settings: kept }).catch((e) => console.warn(`couldn't remember the ${agent} pick`, e))
}

export async function refreshCatalogState() {
  if (!hubConnected()) return
  setState('providers', await call({ op: 'list_providers' }).catch(() => state.providers))
}
