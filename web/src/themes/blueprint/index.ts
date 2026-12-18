import type { ThemeInfo } from '..'

export default {
  name: 'Blueprint',
  modes: ['light', 'dark'],
  swatches: {
    light: {
      bg: '#f2f5fa',
      panel: '#e6ecf5',
      raised: '#fbfcfe',
      line: '#b7c5db',
      ink: '#0d2450',
      mute: '#33466b',
      faint: '#7585a5',
      accent: '#a83c06',
    },
    dark: {
      bg: '#0a2853',
      panel: '#0d2f61',
      raised: '#11366e',
      line: '#36598f',
      ink: '#f1f6ff',
      mute: '#bdd0ef',
      faint: '#8fa9d3',
      accent: '#ff9a4d',
    },
  },
} satisfies ThemeInfo
