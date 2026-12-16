import type { AppCall } from '../proto/AppCall'
import type { AppReplies } from '../proto/AppReplies'

export type Op = AppCall['op']
export type CallOf<O extends Op> = Extract<AppCall, { op: O }>
export type Reply<C extends AppCall> = AppReplies[C['op']]
