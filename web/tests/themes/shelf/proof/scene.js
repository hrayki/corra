scene(({ canvas }) => {
  const g = canvas.getContext('2d')
  return {
    frame() {
      g.fillStyle = 'rgb(200 40 90)'
      g.fillRect(0, 0, 8, 8)
    },
  }
})
