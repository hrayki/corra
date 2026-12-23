import { createEffect, createSignal, onCleanup } from 'solid-js'
import { href, parse, type Route } from './route'

const [route, setRoute] = createSignal<Route>(parse(location.hash))
window.addEventListener('hashchange', () => setRoute(parse(location.hash)))
export { route }

export function go(r: Route) {
  location.hash = href(r)
}

export function replaceRoute(r: Route) {
  location.replace(href(r))
}

const isOver = () => history.state === 'over'
const layers = new Set<(ours: boolean) => void>()
let leaving = false

window.addEventListener('popstate', () => {
  const ours = leaving
  leaving = false
  for (const moved of layers) moved(ours)
})

export function backCloses(open: () => unknown, close: () => void) {
  const shown = () => !!open()
  const enter = () => history.pushState('over', '')
  createEffect(() => {
    if (shown()) {
      if (!leaving && !isOver()) enter()
    } else if (!leaving && isOver()) {
      leaving = true
      history.back()
    }
  })
  const moved = (ours: boolean) => {
    if (!shown()) return
    if (ours) enter()
    else if (!isOver()) close()
  }
  layers.add(moved)
  onCleanup(() => layers.delete(moved))
}
