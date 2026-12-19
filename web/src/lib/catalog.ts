import { refreshCatalogState } from './hub'
import { state } from './state'
import type { KindInfo } from '../proto/KindInfo'
import type { SizeLimits } from '../proto/SizeLimits'

export const providers = () => state.providers

export function refreshCatalog() {
  void refreshCatalogState()
}

export const providerOf = (name: string | undefined) => providers().find((p) => p.name === name)

export const providerLabel = (name: string | undefined) => providerOf(name)?.label ?? name ?? ''

export const paired = (provider: string) => providerOf(provider)?.creates_machines === false

export const makers = () => providers().filter((p) => p.creates_machines && p.connected)

export function kindOf(provider: string | undefined, kind: string | null | undefined): KindInfo | undefined {
  const kinds = providerOf(provider)?.kinds ?? []
  return kinds.find((k) => k.name === kind) ?? kinds[0]
}

const exactSize = (size: string) => {
  const [c, m, extra] = size.split('x')
  if (extra !== undefined || c === undefined || m === undefined) return undefined
  const cpuText = c.trim()
  const memoryText = m
    .trim()
    .replace(/(?:gb)+$/, '')
    .replace(/(?:GB)+$/, '')
  if (!/^\d+$/.test(cpuText) || !/^\d+$/.test(memoryText)) return undefined
  const cpu = Number(cpuText)
  const memory_gb = Number(memoryText)
  if (!cpu || !memory_gb) return undefined
  return { cpu, memory_gb }
}

export function parseSize(size: string) {
  return exactSize(size) ?? { cpu: 4, memory_gb: 8 }
}

export function fitSize(limits: SizeLimits, want: string) {
  const wanted = parseSize(want)
  const shapes = (limits.sizes ?? [])
    .flatMap((size) => {
      const shape = exactSize(size)
      return shape ? [{ size, shape }] : []
    })
    .sort((a, b) => a.shape.cpu - b.shape.cpu || a.shape.memory_gb - b.shape.memory_gb)
  if (shapes.length) {
    const found = shapes.find((s) => s.shape.cpu >= wanted.cpu && s.shape.memory_gb >= wanted.memory_gb)
    return (found ?? shapes[shapes.length - 1]).size
  }
  const pick = (xs: number[], value: number) => xs.find((x) => x >= value) ?? xs[xs.length - 1] ?? value
  return `${pick(limits.cpus, wanted.cpu)}x${pick(limits.memory_gb, wanted.memory_gb)}`
}

export function diskLimits(limits: SizeLimits, size: string) {
  const disk = limits.disk
  if (!disk) return undefined
  const fitted = fitSize(limits, size)
  const special = disk.sizes?.find((s) => s.size === fitted)
  return {
    min_gb: special?.min_gb ?? disk.min_gb,
    max_gb: special?.max_gb ?? disk.max_gb,
    default_gb: special?.default_gb ?? disk.default_gb,
  }
}

export function fitDisk(limits: SizeLimits | undefined, size: string, disk: number | null | undefined) {
  if (!limits) return undefined
  const range = diskLimits(limits, size)
  if (!range) return undefined
  const value = disk ?? range.default_gb
  return Math.min(range.max_gb, Math.max(range.min_gb, value))
}

export const cpuLabel = (n: number) => (n === 1 ? '1 CPU' : `${n} CPUs`)
