import { batch } from 'solid-js'
import type { AgentKind } from '../proto/AgentKind'
import type { AgentSettings } from '../proto/AgentSettings'
import type { ChatgptSignIn } from '../proto/ChatgptSignIn'
import type { GithubSignIn } from '../proto/GithubSignIn'
import type { SettingChange } from '../proto/SettingChange'
import { hubConnected, setState, state } from './state'
import { keep, recall } from './kept'
import { call } from './transport'

const keepSignIn = (of: 'github' | 'chatgpt', now: GithubSignIn | ChatgptSignIn) => {
  if (now.state !== 'waiting') keep(of, {}, now)
}

async function recallGithub() {
  const last = await recall<GithubSignIn>('github', {})
  if (last && !state.github) setState('github', last.value)
}

async function recallChatgpt() {
  const last = await recall<ChatgptSignIn>('chatgpt', {})
  if (last && !state.chatgpt) setState('chatgpt', last.value)
}

export async function github(op: 'github_auth' | 'github_sign_in' | 'github_cancel_sign_in' | 'github_sign_out') {
  if (op === 'github_auth' && !state.github) void recallGithub()
  const next = await call({ op })
  setState('github', next)
  keepSignIn('github', next)
}

let chatgptSeq = 0
let chatgptInvalidatedThrough = 0

export function noteChatgptPush() {
  chatgptInvalidatedThrough = chatgptSeq
}

export async function chatgpt(op: 'chatgpt_auth' | 'chatgpt_sign_in' | 'chatgpt_cancel_sign_in' | 'chatgpt_sign_out') {
  const seq = ++chatgptSeq
  if (op === 'chatgpt_auth' && !state.chatgpt) void recallChatgpt()
  const next = await call({ op })
  if (seq === chatgptSeq && seq > chatgptInvalidatedThrough) {
    setState('chatgpt', next)
    keepSignIn('chatgpt', next)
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
