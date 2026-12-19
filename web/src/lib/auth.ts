import { createSignal } from 'solid-js'
import { desktop } from './bridge.ts'
import { cacheScope, clearCache } from './cache.ts'
import { prefs } from './prefs.ts'

let activeHubOrigin = ''

const [authVersionSignal, setAuthVersion] = createSignal(0)
export const authVersion = () => authVersionSignal()

export function setHubOrigin(origin: string) {
  activeHubOrigin = origin.replace(/\/+$/, '')
}

export function hubOrigin(): string {
  return activeHubOrigin
}

const token = () => prefs.token(activeHubOrigin)

export function deviceToken(): string | undefined {
  return token().get()
}

export function clearDeviceToken() {
  token().clear()
  setAuthVersion((n) => n + 1)
}

function saveDeviceToken(value: string) {
  token().set(value)
  setAuthVersion((n) => n + 1)
}

async function post<T>(path: string, body: unknown): Promise<T> {
  const r = await fetch(path, {
    method: 'POST',
    headers: { 'content-type': 'application/json', ...(deviceToken() ? { authorization: `Bearer ${deviceToken()}` } : {}) },
    credentials: 'include',
    body: JSON.stringify(body),
  })
  const j = await r.json().catch(() => ({}))
  if (!r.ok) throw new Error(j.error ?? `The hub answered ${r.status}`)
  return j as T
}

export async function authState(): Promise<{ local?: boolean; signed_in: boolean }> {
  const t = deviceToken()
  const r = await fetch('/auth/state', {
    credentials: 'include',
    headers: t ? { authorization: `Bearer ${t}` } : {},
  })
  if (!r.ok) throw new Error(`The hub answered ${r.status}`)
  const answered = (await r.json()) as { local?: boolean; signed_in: boolean }
  setAuthVersion((n) => n + 1)
  return answered
}

export async function signInWithKey(key: string) {
  if (desktop()) {
    const { token } = await post<{ token?: string }>('/auth/key', { key, device: 'Corra Desktop' })
    if (token) saveDeviceToken(token)
    return
  }
  await post('/auth/key', { key })
}

export async function pairDevice(code: string) {
  const { token } = await post<{ token: string }>('/auth/pair/finish', { code })
  saveDeviceToken(token)
}

export async function newPairingCode(): Promise<string> {
  const { code } = await post<{ code: string }>('/auth/pair/start', {})
  return code
}

export async function signOut() {
  clearDeviceToken()
  void clearCache(cacheScope(activeHubOrigin))
  await post('/auth/logout', {}).catch((e) => console.warn("couldn't sign out on the hub", e))
}
