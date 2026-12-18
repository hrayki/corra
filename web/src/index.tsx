/* @refresh reload */ // oxlint-disable-line landmines/no-comments
import { render } from 'solid-js/web'
import './index.css'
import App from './App.tsx'
import { themeReady } from './lib/theme'

const root = document.getElementById('root')

void themeReady.then(() => render(() => <App />, root!))
