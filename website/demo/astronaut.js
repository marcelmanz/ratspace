(() => {
  const rat = document.querySelector('.astronaut')
  const hero = document.querySelector('.hero')
  const desktop = hero.querySelector('.desktop')
  const architecture = document.querySelector('#architecture')
  const workflow = document.querySelector('.workflow')
  const handoff = document.querySelector('.handoff')
  const sponsor = document.querySelector('#sponsor')
  const reduced = matchMedia('(prefers-reduced-motion: reduce)')

  rat.addEventListener('click', () => {
    const heart = rat.querySelector('svg')
    if (reduced.matches) {
      heart.animate({ opacity: [1, 1, 0] }, 800)
      return
    }
    rat.querySelector('.snack').animate([
      { transform: 'translate(46px, 12px) rotate(30deg) scale(.5)', opacity: 0 },
      { transform: 'translate(26px, -18px) rotate(-12deg)', opacity: 1, offset: .4 },
      { transform: 'none', opacity: 1, offset: .8 },
      { transform: 'scale(0)', opacity: 0 }
    ], 420)
    rat.firstElementChild.animate([
      { transform: 'none' },
      { transform: 'translateY(5px) rotate(8deg)' },
      { transform: 'translateY(-16px) rotate(-10deg)' },
      { transform: 'none' }
    ], { delay: 240, duration: 540, easing: 'ease-in-out' })
    heart.animate([
      { transform: 'scale(0)', opacity: 0 },
      { transform: 'translateY(-12px) scale(1.2)', opacity: 1, offset: .25 },
      { transform: 'translateY(-32px)', opacity: 1, offset: .7 },
      { transform: 'translateY(-48px) scale(.8)', opacity: 0 }
    ], { delay: 440, duration: 800, easing: 'ease-out' })
  })

  // The rat has one resting place per section, independent of demo playback.
  function destination() {
    const box = desktop.getBoundingClientRect()
    const margin = hero.getBoundingClientRect().left
    const height = innerHeight
    // Leave room for the astronaut to tilt and drift without clipping.
    const size = Math.min(108, margin * .72)
    const narrow = size < 34
    const x = margin - Math.min(90, margin / 2)
    if (box.bottom > Math.min(height * .32, box.height)) {
      if (narrow) return [box.left + 21, box.top - 20, -6, 34]
      return [x, box.top + box.height * .2, -6, size]
    }

    const arch = architecture.getBoundingClientRect()
    if (arch.bottom > height * .6) {
      const frame = architecture.querySelector('.arch-frame').getBoundingClientRect()
      if (narrow) {
        const clearance = Math.max(26, frame.top - 20)
        return [frame.left + frame.width * .12, frame.top - 36, -8, Math.min(44, clearance)]
      }
      return [x, frame.top + frame.height * .3, -8, size]
    }
    const heart = sponsor.getBoundingClientRect()
    if (heart.top < height * .65) {
      return [heart.left + heart.width * .18, heart.top + 61, -12, Math.max(42, size)]
    }
    const remote = handoff.getBoundingClientRect()
    const panes = remote.top < height * .6 ? remote : workflow.getBoundingClientRect()
    if (narrow) return [panes.right - 20, panes.top - 16, 12, 36]
    return [x, panes.top + panes.height * .35, 8, size]
  }

  // Keep the spring's velocity across sections. CSS handles the idle drift.
  let position, target, frame, last
  const velocity = [0, 0, 0, 0]
  function fly(now) {
    const dt = Math.max(0, Math.min((now - last) / 1000, .032))
    last = now
    let moving = false
    for (let i = 0; i < position.length; i++) {
      const distance = target[i] - position[i]
      velocity[i] += (36 * distance - 12 * velocity[i]) * dt
      position[i] += velocity[i] * dt
      if (Math.abs(distance) > .05 || Math.abs(velocity[i]) > .1) moving = true
    }
    const [x, y, angle, size] = position
    rat.style.translate = `${x}px ${y}px`
    rat.style.rotate = angle + 'deg'
    rat.style.scale = size / 112
    rat.hidden = false
    frame = moving ? requestAnimationFrame(fly) : 0
  }
  function follow() {
    target = destination()
    const inset = target[3] / 2 + 8
    target[1] = Math.max(inset, Math.min(innerHeight - inset, target[1]))
    if (!position || reduced.matches) {
      position = [...target]
      velocity.fill(0)
    }
    if (!frame) {
      last = performance.now()
      frame = requestAnimationFrame(fly)
    }
  }
  addEventListener('scroll', follow, { passive: true })
  addEventListener('resize', follow)
  reduced.addEventListener('change', follow)
  follow()
  document.fonts.ready.then(follow)
})()
