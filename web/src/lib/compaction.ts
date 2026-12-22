import type { HarnessInfo } from '../proto/HarnessInfo'
import type { HubSettings } from '../proto/HubSettings'

type Chosen = Pick<HubSettings, 'auto_compact_window' | 'compact_idle' | 'compact_over'>

const count = (n: number) => n.toLocaleString('en-US')

function whenLong({ compaction: can }: HarnessInfo, window: Chosen['auto_compact_window']): string {
  const full = 'when its context is nearly full'
  if (window === 'auto') return full
  if (window === 'off') return can.auto_off ? 'never when long' : `${full}, as it can't turn that off`
  if (!can.auto_window) return `${full}, as it takes no custom size`
  const most = can.auto_window_max ?? window.tokens
  return window.tokens > most ? `at ${count(most)} tokens, its highest` : `at ${count(window.tokens)} tokens`
}

export function compactsWhen(harness: HarnessInfo, chosen: Chosen): string {
  const { command, cache_minutes } = harness.compaction
  const long = whenLong(harness, chosen.auto_compact_window)
  return chosen.compact_idle && command && cache_minutes ? `${long}, and when idle over ${count(chosen.compact_over)} tokens` : long
}
