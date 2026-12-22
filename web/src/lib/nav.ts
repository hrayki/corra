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

export function backCloses(open: () => unknown, close: () => void) {
  let leaving = false
  const shown = () => !!open()
  const enter = () => history.pushState('over', '')
  createEffect(() => {
    if (shown()) {
      if (!leaving && !isOver()) enter()
    } else if (isOver()) {
      leaving = true
      history.back()
    }
  })
  const moved = () => {
    if (leaving) {
      leaving = false
      if (shown()) enter()
    } else if (shown() && !isOver()) close()
  }
  window.addEventListener('popstate', moved)
  onCleanup(() => window.removeEventListener('popstate', moved))
}
