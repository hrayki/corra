import { createResource, createRoot, createSignal, untrack } from 'solid-js'
import { call } from './transport'
import { hubConnected, state } from './state'
import type { EnvSecret } from '../proto/EnvSecret'
import type { Project } from '../proto/Project'

const [wanted, setWanted] = createSignal(false)
const [envSecretsRaw, res] = createRoot(() =>
  createResource(
    () => wanted() && hubConnected(),
    (up) => (up ? call({ op: 'list_env' }) : Promise.resolve([] as EnvSecret[])),
  ),
)

export function envSecrets(): EnvSecret[] | undefined {
  untrack(() => {
    if (!wanted()) setWanted(true)
  })
  return envSecretsRaw()
}

export const savedEnv = (key: string) => envSecrets()?.find((e) => e.key === key)

export const varOf = (key: string) => savedEnv(key)?.var ?? key

export const usedBy = (key: string): Project[] =>
  Object.values(state.projects)
    .filter((p) => p.env.includes(key))
    .sort((a, b) => a.name.localeCompare(b.name))

export function freeLabel(base: string) {
  const taken = new Set((envSecrets() ?? []).map((e) => e.label.toLowerCase()))
  if (!taken.has(base.toLowerCase())) return base
  let n = 2
  while (taken.has(`${base} ${n}`.toLowerCase())) n++
  return `${base} ${n}`
}

export async function saveEnv(fields: { key?: string; label: string; var: string; value?: string }) {
  const saved = await call({ op: 'set_env', ...fields })
  await res.refetch()
  return saved
}

export async function deleteEnv(key: string) {
  await call({ op: 'delete_env', key })
  await res.refetch()
}

export function attach(env: string[], key: string) {
  const v = varOf(key)
  return [...env.filter((k) => varOf(k) !== v), key]
}
