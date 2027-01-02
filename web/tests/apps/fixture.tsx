import '../../src/index.css'
import { createSignal, Show } from 'solid-js'
import { render } from 'solid-js/web'
import { policyOf } from '../../src/lib/apppage'
import { state } from '../../src/lib/state'
import type { AppPage } from '../../src/proto/AppPage'
import type { PageRules } from '../../src/proto/PageRules'
import { AppCard } from '../../src/ui/AppCard'

declare global {
  interface Window {
    shows: (page: AppPage) => void
    policy: (rules: PageRules, own: string[]) => string
    draft: () => unknown
  }
}

const [page, setPage] = createSignal<AppPage>()
window.shows = setPage
window.policy = policyOf
window.draft = () => JSON.parse(JSON.stringify(state.restore.t1?.parts ?? null))

render(
  () => (
    <div>
      <textarea aria-label="Message" />
      <Show when={page()}>{(p) => <AppCard thread="t1" seq={7} page={p()} />}</Show>
    </div>
  ),
  document.getElementById('root')!,
)
