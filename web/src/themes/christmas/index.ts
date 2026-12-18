import type { ThemeInfo } from '..'

export default {
  name: 'Christmas',
  modes: ['light', 'dark'],
  swatches: {
    light: {
      bg: '#f5f8f7',
      panel: '#e9f0ed',
      raised: '#ffffff',
      line: '#d2deda',
      ink: '#0f241d',
      mute: '#3c4f45',
      faint: '#7a8c83',
      accent: '#bf1b2c',
    },
    dark: {
      bg: '#0a1220',
      panel: '#0e1828',
      raised: '#132032',
      line: '#293b54',
      ink: '#f5f0e6',
      mute: '#bcc8d8',
      faint: '#8494aa',
      accent: '#ff7d6e',
    },
  },
} satisfies ThemeInfo
