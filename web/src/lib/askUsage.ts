import type { UsageFilter } from '../proto/UsageFilter'
import type { UsageRange } from '../proto/UsageRange'
import type { UsageReport } from '../proto/UsageReport'
import { keep } from './kept'
import { call } from './transport'

const zone = () => Intl.DateTimeFormat().resolvedOptions().timeZone

export const usageOf = (range: UsageRange, filter: UsageFilter = {}, thread?: string) => ({ range, filter, thread, zone: zone() })

export const askUsage = (asked: ReturnType<typeof usageOf>): Promise<UsageReport> => call({ op: 'usage_stats', ...asked })

export async function learnUsage(thread: string) {
  const asked = usageOf('all', {}, thread)
  keep('usage', asked, await askUsage(asked))
}
