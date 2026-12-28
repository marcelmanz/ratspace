// The wordmark is the splash itself. Animate it from the center to its
// natural header position, keeping layout stable throughout the entrance.
async function introduceDesktop() {
  document.body.classList.remove('opening')
  if (location.hash || scrollY || reduced.matches) return

  const brand = document.querySelector('.brand')
  const box = brand.getBoundingClientRect()
  const width = document.documentElement.clientWidth
  const x = (width - box.width) / 2 - box.left
  const y = (innerHeight - box.height) / 2 - box.top
  const scale = Math.min(width * .86, 690) / box.width
  const center = `translate(${x}px, ${y}px) scale(${scale})`
  const animations = [brand.animate([
    { transform: center, opacity: 0 },
    { transform: center, opacity: 1, offset: .19 },
    { transform: center, opacity: 1, offset: .57, easing: 'cubic-bezier(.55,0,.2,1)' },
    { transform: 'none', opacity: 1 }
  ], 1450)]

  function reveal(node, delay, duration = 320) {
    const animation = node.animate([{ opacity: 0 }, { opacity: 1 }], { delay, duration, fill: 'backwards' })
    animations.push(animation)
    return animation.finished
  }
  reveal(document.querySelector('nav'), 1120)
  reveal(document.querySelector('.intro .eyebrow'), 1250)

  // Reserve the entire headline so its lines never shift while typing.
  const title = document.querySelector('h1')
  const runs = title.querySelectorAll('span, em')
  const cursor = document.createElement('span')
  cursor.className = 'typing-cursor'
  title.classList.add('typing')
  let time = 1380
  for (const run of runs) {
    const letters = Array.from(run.textContent, char => {
      const letter = document.createElement('span')
      letter.textContent = char
      return letter
    })
    run.replaceChildren(...letters)
    for (const letter of letters) {
      reveal(letter, time, 1).then(() => letter.after(cursor))
      time += 26
    }
    if (run.nextSibling?.nodeName === 'BR') time += 85
  }
  reveal(document.querySelector('.lede'), time - 130)
  reveal(document.querySelector('.links'), time)
  reveal(document.querySelector('.comparison-link'), time)
  reveal(document.querySelector('.powered'), time + 80)
  const astronaut = document.querySelector('.astronaut')
  astronaut.inert = true
  reveal(astronaut, time + 80).then(() => { astronaut.inert = false })
  for (const node of document.querySelectorAll('#first-look, #architecture, #components, #sponsor, footer')) reveal(node, time)

  const events = new AbortController()
  const skip = () => animations.forEach(animation => animation.finish())
  for (const event of ['pointerdown', 'keydown', 'scroll', 'resize']) {
    addEventListener(event, skip, { signal: events.signal, once: true })
  }
  reduced.addEventListener('change', skip, { signal: events.signal })
  try {
    await Promise.all(animations.map(animation => animation.finished))
  } finally {
    events.abort()
    for (const run of runs) run.textContent = run.textContent
    title.classList.remove('typing')
  }
}
