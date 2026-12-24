import '../../src/index.css'
import { render } from 'solid-js/web'
import { ShownCard } from '../../src/ui/ShownCard'

render(
  () => (
    <div>
      <textarea aria-label="Message" />
      <ShownCard
        item={{ type: 'shown', title: 'A page', file: { media_type: 'text/html', sha256: 'a'.repeat(64), size: 1, name: 'a.html' } }}
      />
    </div>
  ),
  document.getElementById('root')!,
)
