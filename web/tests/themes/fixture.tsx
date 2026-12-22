import '../../src/index.css'
import { render } from 'solid-js/web'
import { Card } from '../../src/ui/kit'
import { ThemePicker } from '../../src/ui/settings/ThemePicker'

render(
  () => (
    <div class="p-6">
      <Card>
        <ThemePicker />
      </Card>
    </div>
  ),
  document.getElementById('root')!,
)
