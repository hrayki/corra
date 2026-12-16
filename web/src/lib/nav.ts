import { createSignal } from 'solid-js'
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
