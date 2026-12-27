import { lazy } from 'solid-js'
import { lazyPart } from '../lib/version'

export const ThreadCard = lazy(lazyPart(() => import('./ThreadCard').then((m) => ({ default: m.ThreadCard }))))
