import { Show, createSignal } from 'solid-js'
import { render } from 'solid-js/web'
import { InputBox, useInput } from '../../src/ui/Composer'
import '../../src/lib/typeto'

function Fixture() {
  const input = useInput()
  const [dialog, setDialog] = createSignal(false)
  return (
    <main>
      <input aria-label="Find a thread" />
      <button onClick={() => setDialog(!dialog())}>Rename</button>
      <p>A reply in the thread</p>
      <div contenteditable tabindex="0" role="textbox" aria-label="Terminal input" />
      <Show when={dialog()}>
        <div role="dialog" aria-label="Rename thread">
          <input aria-label="Title" />
        </div>
      </Show>
      <InputBox input={input} placeholder="Ask anything" onSubmit={() => {}} left={null} right={() => null} place={() => ({})} />
    </main>
  )
}

render(() => <Fixture />, document.getElementById('root')!)
