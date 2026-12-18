import { render } from 'solid-js/web'
import { RequestCard } from '../../src/ui/Requests'
import { ContextMenuHost, Menu, openContextMenu } from '../../src/ui/menus'

function Fixture() {
  return (
    <main>
      <a href="#/t/1">Thread 1</a>
      <div data-pane="sidebar" style={{ height: '160px', 'overflow-y': 'auto' }}>
        <Menu label="Thread actions" items={[{ label: 'Rename', onSelect: () => {} }]}>
          Actions
        </Menu>
        <p onContextMenu={(e) => openContextMenu(e, [{ label: 'Copy', onSelect: () => {} }])}>A reply in the thread</p>
        <div style={{ height: '400px' }} />
      </div>
      <div data-pane="timeline" style={{ height: '160px', 'overflow-y': 'auto' }}>
        <div style={{ height: '600px' }}>Timeline</div>
      </div>
      <RequestCard thread="t1" r={{ id: 'r1', request: { type: 'tool_approval', tool: 'Bash', input: { command: 'rm -rf build' } } }} />
      <ContextMenuHost />
    </main>
  )
}

render(() => <Fixture />, document.getElementById('root')!)
