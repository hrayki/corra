import type { ThemeInfo } from '..'

export default {
  name: 'Glasshouse',
  modes: ['light', 'dark'],
  swatches: {
    light: {
      bg: '#eef3ef',
      panel: '#e2eae4',
      raised: '#fbfdfb',
      line: '#c6d4ca',
      ink: '#10231a',
      mute: '#3a4f44',
      faint: '#74887c',
      accent: '#a3246f',
    },
    dark: {
      bg: '#0a1411',
      panel: '#0e1b16',
      raised: '#13231c',
      line: '#2a4034',
      ink: '#e9f2eb',
      mute: '#b6c8bb',
      faint: '#84998c',
      accent: '#ff8ccb',
    },
  },
} satisfies ThemeInfo
