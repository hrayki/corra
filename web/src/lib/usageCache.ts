import type { UsageFilter } from '../proto/UsageFilter'
import type { UsageRange } from '../proto/UsageRange'
import type { UsageReport } from '../proto/UsageReport'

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
  return reports.get(usageReportKey(range, filter, thread, zone))
}

export function storeUsageReport(
  range: UsageRange,
  filter: UsageFilter,
  thread: string | undefined,
  zone: string,
  report: UsageReport,
): void {
  reports.set(usageReportKey(range, filter, thread, zone), report)
}
