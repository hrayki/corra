import type { UsageFilter } from '../proto/UsageFilter'
import type { UsageRange } from '../proto/UsageRange'
import type { UsageReport } from '../proto/UsageReport'

const MAX_REPORTS = 16
const reports = new Map<string, UsageReport>()

export function usageReportKey(range: UsageRange, filter: UsageFilter, thread: string | undefined, zone: string): string {
  return JSON.stringify([range, filter.agent ?? '', filter.model ?? '', filter.project ?? '', thread ?? '', zone])
}

export function cachedUsageReport(
  range: UsageRange,
  filter: UsageFilter,
  thread: string | undefined,
  zone: string,
): UsageReport | undefined {
  const key = usageReportKey(range, filter, thread, zone)
  const hit = reports.get(key)
  if (hit) {
    reports.delete(key)
    reports.set(key, hit)
  }
  return hit
}

export function storeUsageReport(
  range: UsageRange,
  filter: UsageFilter,
  thread: string | undefined,
  zone: string,
  report: UsageReport,
): void {
  const key = usageReportKey(range, filter, thread, zone)
  reports.delete(key)
  reports.set(key, report)
  if (reports.size > MAX_REPORTS) {
    const oldest = reports.keys().next().value
    if (oldest !== undefined) reports.delete(oldest)
  }
}
