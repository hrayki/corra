import '../../src/index.css'
import { createSignal } from 'solid-js'
import { render } from 'solid-js/web'
import { setPaletteOpen } from '../../src/lib/dialogs'
import { CommandPalette } from '../../src/ui/CommandPalette'
import { ProviderIcon } from '../../src/ui/icons'
import { ContextMenuHost, Menu, contextMenu } from '../../src/ui/menus'

declare global {
  interface Window {
    palette7e: { open(): void }
  }
}

window.palette7e = {
  open() {
    setPaletteOpen(true)
  },
}

function Fixture() {
  const [picked, setPicked] = createSignal('')
  return (
    <main>
      <div data-provider="agent37">
        <ProviderIcon provider="agent37" size={20} />
      </div>
      <div data-provider="agent37-mono">
        <ProviderIcon provider="agent37" size={20} mono />
      </div>
      <div data-provider="modal">
        <ProviderIcon provider="modal" size={20} />
      </div>
      <div data-provider="unknown">
        <ProviderIcon provider="no-such-provider" size={20} />
      </div>
      <Menu
        label="Test menu"
        items={[
          { label: 'Alpha', onSelect: () => setPicked('alpha') },
          'sep',
          { label: 'Beta', disabled: true, onSelect: () => setPicked('beta') },
          { label: 'Gamma', onSelect: () => setPicked('gamma') },
        ]}
      >
        Menu
      </Menu>
      <button
        type="button"
        aria-label="Context target"
        onClick={
          contextMenu(() => [
            { label: 'Ctx alpha', onSelect: () => setPicked('ctx-alpha') },
            { label: 'Ctx gamma', onSelect: () => setPicked('ctx-gamma') },
          ]).onContextMenu
        }
      >
        Context
      </button>
      <output aria-label="Picked">{picked()}</output>
      <ContextMenuHost />
      <CommandPalette />
    </main>
  )
}

render(() => <Fixture />, document.getElementById('root')!)
