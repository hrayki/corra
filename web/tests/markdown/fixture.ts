import { highlightCode, renderMarkdown } from '../../src/lib/markdown'

declare global {
  interface Window {
    renderMarkdown: typeof renderMarkdown
    highlightCode: typeof highlightCode
  }
}

window.renderMarkdown = renderMarkdown
window.highlightCode = highlightCode
