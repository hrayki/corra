import type { Dictated } from '../proto/Dictated'
import { talk, type Page, type Place } from './talk'

const recorder = () => import('./dictation')

export const readyToDictate = () => void recorder().catch((e) => console.warn("couldn't load dictation", e))

export function startDictation(page: Page, place: Place, wanted: () => boolean) {
  const context = typeof AudioContext === 'undefined' ? undefined : new AudioContext()
  context?.resume().catch((e) => console.warn("couldn't wake the sound", e))
  recorder().then(
    (r) => (wanted() ? r.start(page, place, context) : void context?.close()),
    () => {
      void context?.close()
      page.fail("Dictation didn't load. Check the connection and try again.")
    },
  )
}

export const finishDictation = () => (talk() ? recorder().then((r) => r.finish()) : Promise.resolve(true))

export const cancelDictation = () => void recorder().then((r) => r.cancel())

export const receiveDictated = (d: Dictated) => {
  if (talk()) void recorder().then((r) => r.receive(d))
}
