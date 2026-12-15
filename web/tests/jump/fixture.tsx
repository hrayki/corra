import { onCleanup } from 'solid-js'
import { render } from 'solid-js/web'
import { hints, jumpKeys } from '../../src/lib/jump'

function Fixture() {
  onCleanup(
    jumpKeys(
      () => ['first', 'second'],
      () => {},
    ),
  )
  return (
    <main>
      <output aria-label="Hints">{hints() ?? 'hidden'}</output>
      <input aria-label="Find a thread" />
    </main>
  )
}

render(() => <Fixture />, document.getElementById('root')!)
