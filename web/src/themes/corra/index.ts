import type { Theme } from '..'

export const CORRA: Theme = {
  id: 'corra',
  name: 'Corra',
  modes: ['light', 'dark'],
  swatches: {
    light: {
      bg: '#fcfcfb',
      panel: '#f5f4f1',
      raised: '#ffffff',
      line: '#e7e5e0',
      ink: '#1c1b19',
      mute: '#6d6a64',
      faint: '#8d8a84',
      accent: '#d9480f',
    },
    dark: {
      bg: '#121211',
      panel: '#171716',
      raised: '#1d1d1b',
      line: '#2a2927',
      ink: '#eceae5',
      mute: '#9b978f',
      faint: '#6c6963',
      accent: '#ff8a4c',
    },
  },
}
