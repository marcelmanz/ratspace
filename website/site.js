const $ = selector => document.querySelector(selector)

// Render at the desktop's twinkle cadence. Keep the sky still when the tab is hidden.
const sky = $('#stars')
const ctx = sky.getContext('2d')
const reduced = matchMedia('(prefers-reduced-motion: reduce)')
let stars = []
let timer

function paint() {
  const phase = performance.now() / 1200
  ctx.clearRect(0, 0, sky.width, sky.height)
  for (const { x, y, size, offset, speed } of stars) {
    ctx.globalAlpha = .44 + .34 * Math.sin(offset + phase * speed)
    ctx.fillStyle = size === 3 ? '#ffcd82' : '#9ebadc'
    ctx.fillRect(x, y, size, size)
    if (size === 3) {
      ctx.fillRect(x + 1, y - 3, 1, 9)
      ctx.fillRect(x - 3, y + 1, 9, 1)
    }
  }
}

function resize() {
  sky.width = innerWidth
  sky.height = innerHeight
  stars = Array.from({ length: Math.min(700, sky.width * sky.height / 3900) }, () => ({
    x: Math.floor(Math.random() * sky.width),
    y: Math.floor(Math.random() * sky.height),
    size: Math.random() > .955 ? 3 : Math.random() > .8 ? 2 : 1,
    offset: Math.random() * Math.PI * 2,
    speed: .5 + Math.random()
  }))
  paint()
}

function twinkle() {
  clearInterval(timer)
  if (!document.hidden && !reduced.matches) timer = setInterval(paint, 150)
}

resize()
twinkle()
addEventListener('resize', resize)
reduced.addEventListener('change', twinkle)
document.addEventListener('visibilitychange', twinkle)
