import type { Page } from 'playwright'
import type { StateMessage } from '../src/lib/model.ts'
import type { CallOf, Op } from '../src/lib/reply.ts'
import type { AppReplies } from '../src/proto/AppReplies.ts'

export async function sent<O extends Op>(page: Page, op: O): Promise<CallOf<O>> {
  const call = await page.waitForFunction((op) => {
    const at = window.heard.findIndex((c) => c.op === op)
    return at < 0 ? null : window.heard.splice(at, 1)[0]
  }, op)
  return (await call.jsonValue()) as unknown as CallOf<O>
}

export const unsent = (page: Page, op: Op) => page.evaluate((op) => !window.heard.some((c) => c.op === op), op)

export const says = (page: Page, m: StateMessage) => page.evaluate((m) => window.hubSays(JSON.parse(m)), JSON.stringify(m))

export const answers = <O extends Op>(page: Page, op: O, reply: AppReplies[O]) =>
  page.evaluate(([op, reply]) => void (window.replies[op] = JSON.parse(reply)), [op, JSON.stringify(reply)])

export async function refusing(page: Page, op: Op, run: (why: string) => Promise<unknown>) {
  const why = `no ${op} today`
  await page.evaluate(([op, why]) => void (window.refused[op] = why), [op, why])
  await run(why)
  await page.evaluate((op) => {
    delete window.refused[op]
    window.heard = window.heard.filter((c) => c.op !== op)
  }, op)
}
