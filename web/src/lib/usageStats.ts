import { modelLabel } from './choices.ts'
import type { UsageRange } from '../proto/UsageRange.ts'
import type { UsageTotals } from '../proto/UsageTotals.ts'

export const RANGES: { value: UsageRange; label: string }[] = [
  { value: 'day', label: '24 hours' },
  { value: '7d', label: '7 days' },
  { value: '30d', label: '30 days' },
  { value: 'all', label: 'All time' },
]

export function money(usd: number): string {
  if (usd <= 0) return '$0'
  if (usd < 0.01) return '<$0.01'
  if (usd < 100) return `$${usd.toFixed(2)}`
  return `$${Math.round(usd).toLocaleString('en-US')}`
}

export function modelName(id: string): string {
  if (id === 'unknown') return 'Unknown model'
  const gemini = /^gemini-(.+)$/.exec(id)
  if (gemini) return `Gemini ${gemini[1].replace(/-/g, ' ').replace(/\b[a-z]/g, (c) => c.toUpperCase())}`
  return modelLabel(id) ?? id
}

export const allTokens = (t: UsageTotals) => t.input_tokens + t.output_tokens + t.cache_read_tokens + t.cache_write_tokens

export const cacheHit = (t: UsageTotals) => `${Math.round(t.cache_hit * 100)}%`

export function costNote(t: UsageTotals): string {
  const estimated =
    t.estimated_usd <= 0
      ? 'Reported by the harnesses.'
      : t.estimated_usd >= t.cost_usd - 1e-9
        ? 'Estimated from list prices.'
        : `Includes ${money(t.estimated_usd)} estimated from list prices.`
  return t.unpriced_tokens > 0 ? `${estimated} ${tokensWord(t.unpriced_tokens)} from models with no known price aren't counted.` : estimated
}

const tokensWord = (n: number) => `${n.toLocaleString('en-US')} tokens`
