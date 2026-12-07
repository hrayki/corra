import { refreshCatalogState, state } from './store'
import type { KindInfo } from '../proto/KindInfo'

export const providers = () => state.providers

export function refreshCatalog() {
  void refreshCatalogState()
}

export const providerOf = (name: string | undefined) => providers().find((p) => p.name === name)

export const providerLabel = (name: string | undefined) => providerOf(name)?.label ?? name ?? ''

export const paired = (provider: string) => providerOf(provider)?.creates_machines === false

export const makers = () => providers().filter((p) => p.creates_machines && p.connected)

export function kindOf(provider: string | undefined, kind: string | undefined): KindInfo | undefined {
  const kinds = providerOf(provider)?.kinds ?? []
  return kinds.find((k) => k.name === kind) ?? kinds[0]
}

export function sizesFor(kind: KindInfo | undefined) {
  return (kind?.sizes ?? []).map((s) => `${s.cpu}x${s.memory_gb}`)
}

export function sizeLabel(size: string) {
  const [c, m] = size.split('x')
  return m ? `${c} cores, ${m} GB` : size
}

export function parseSize(size: string) {
  const [c, m] = size.split('x').map((x) => parseInt(x, 10))
  return { cpu: c > 0 ? c : 4, memory_gb: m > 0 ? m : 8 }
}

export const cpuLabel = (n: number) => (n === 1 ? '1 CPU' : `${n} CPUs`)
