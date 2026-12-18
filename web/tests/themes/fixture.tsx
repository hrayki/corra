import '../../src/index.css'
import { render } from 'solid-js/web'
import { Card } from '../../src/ui/kit'
import { ThemePicker } from '../../src/ui/settings/ThemePicker'
import { loadThemeStyles } from '../../src/themes'

declare global {
  interface Window {
    themeFixture: {
      load(id: string): Promise<unknown>
    }
  }
}

window.themeFixture = { load: (id) => loadThemeStyles(id) }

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
