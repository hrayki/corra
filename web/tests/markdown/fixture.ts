import { renderMarkdown } from '../../src/lib/markdown'

declare global {
  interface Window {
    renderMarkdown: typeof renderMarkdown
  }
}

window.renderMarkdown = renderMarkdown
