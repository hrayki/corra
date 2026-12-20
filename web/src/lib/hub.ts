import { batch } from 'solid-js'
import type { AgentKind } from '../proto/AgentKind'
import type { AgentSettings } from '../proto/AgentSettings'
import type { SettingChange } from '../proto/SettingChange'
import { hubConnected, setState, state } from './state'
import { call } from './transport'

export async function github(op: 'github_auth' | 'github_sign_in' | 'github_cancel_sign_in' | 'github_sign_out') {
  setState('github', await call({ op }))
}

let chatgptSeq = 0
let chatgptInvalidatedThrough = 0

export function noteChatgptPush() {
  chatgptInvalidatedThrough = chatgptSeq
}

export async function chatgpt(op: 'chatgpt_auth' | 'chatgpt_sign_in' | 'chatgpt_cancel_sign_in' | 'chatgpt_sign_out') {
  const seq = ++chatgptSeq
  const next = await call({ op })
  if (seq === chatgptSeq && seq > chatgptInvalidatedThrough) setState('chatgpt', next)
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
  if (!hubConnected() || !Object.keys(settings).length) return
  void call({ op: 'set_pick', agent, settings }).catch((e) => console.warn(`couldn't remember the ${agent} pick`, e))
}

export async function refreshCatalogState() {
  if (!hubConnected()) return
  setState('providers', await call({ op: 'list_providers' }).catch(() => state.providers))
}
