(() => {
  const section = document.querySelector('#architecture')
  const stage = section.querySelector('.arch-stage')
  const svg = section.querySelector('.stack')
  const list = section.querySelector('.layer-list')
  const prev = section.querySelector('.arch-prev')
  const next = section.querySelector('.arch-next')
  const title = section.querySelector('h2')
  const copy = section.querySelector('.layer-copy')
  const compact = matchMedia('(max-width: 900px)')
  const motion = matchMedia('(min-height: 600px) and (prefers-reduced-motion: no-preference)')

  const intro = { title: title.textContent, text: copy.innerHTML }
  // Front to back. Each pin is a point on the actual artwork in desktop
  // coordinates. Depth is the vertical offset when the desktop comes apart.
  const stories = {
    overlay: {
      title: 'Two views.',
      text: 'Switch to Space to arrange your tiled panes on an endless canvas. The pointer and tab bar float above them.',
      pin: [894, 18], depth: -148, delay: 1,
      guides: [[1, 36], [899, 36]], target: 'display'
    },
    browser: {
      title: 'A window in a pane.',
      text: 'A graphical app like Firefox opens in the pane where you launched it. The shell keeps running underneath.',
      pin: [858, 176], depth: -125, delay: .5,
      guides: [[506, 270], [858, 270]], target: 'shells'
    },
    shells: {
      title: 'Shells and cells.',
      text: 'Each shell has a pseudoterminal (PTY). <a href="https://docs.rs/fux-vt/latest/fux_vt/">fux-vt</a> turns the output into rows of styled characters.',
      pin: [857, 192], depth: 4,
      guides: [[43, 269], [463, 269], [507, 269], [857, 269]], target: 'layout'
    },
    widgets: {
      title: 'Linked tools.',
      text: '<a href="https://ratatui.rs/">Ratatui</a> components can share data. Select a file in Explorer and Preview shows its contents.',
      pin: [857, 408], depth: 24,
      guides: [[43, 483], [377, 483], [440, 483], [857, 483]], target: 'layout'
    },
    layout: {
      title: 'One workspace.',
      text: "The multiplexer keeps track of each pane's position, size and tab. A graphical app can take over a pane without changing the layout.",
      pin: [858, 450], depth: 132,
      guides: [[42, 44], [858, 44], [42, 484], [858, 484]], target: 'display'
    },
    display: {
      title: 'The compositor.',
      text: 'Ratspace is a Wayland compositor built with <a href="https://github.com/Smithay/smithay">Smithay</a>. It can drive your display and handle input without another desktop running.',
      pin: [900, 506], depth: 182
    }
  }
  const outro = {
    title: 'Back together.',
    text: 'Open a terminal, launch a browser and link your first component.'
  }

  function element(tag, attributes) {
    const node = document.createElementNS(svg.namespaceURI, tag)
    for (const [key, value] of Object.entries(attributes)) node.setAttribute(key, value)
    return node
  }

  const stack = svg.firstElementChild
  const layers = [...list.children].map((button, index) => {
    const plane = svg.querySelector('#' + button.getAttribute('aria-controls'))
    const story = stories[plane.id]
    const guide = story.target && element('path', { class: 'guides' })
    if (guide) svg.querySelector('#' + story.target).after(guide)
    const leader = element('g', { class: 'leaders' })
    const line = element('line', { x2: 950, y2: (index + .5) * 840 / list.children.length - 150, 'stroke-width': 1.5 })
    const dot = element('circle', { r: 5 })
    leader.append(line, dot)
    stack.append(leader)
    button.onclick = () => go(index)
    return { ...story, plane, button, leader, line, dot, guide, offset: plane.y.baseVal.value }
  })

  const last = layers.length - 1
  const start = .17
  const span = 1 - 2 * start
  const clamp = n => Math.min(1, Math.max(0, n))
  function smooth(n) {
    const t = clamp(n)
    return t * t * (3 - 2 * t)
  }

  let active
  function describe(index) {
    if (active === index) return
    active = index
    const story = layers[index] ?? (index < 0 ? intro : outro)
    section.toggleAttribute('data-layer', !!layers[index])
    title.textContent = story.title
    copy.innerHTML = story.text
    if (index < 0 && motion.matches) copy.append(' Scroll to pull it apart.')
    section.querySelector('.layer-count').textContent = layers[index] ? `0${index + 1} / 0${layers.length}` : ''
    layers.forEach(({ plane, button, leader }, i) => {
      button.setAttribute('aria-pressed', index === i)
      plane.classList.toggle('selected', index === i)
      leader.classList.toggle('selected', index === i)
    })
    prev.hidden = index < 0
    next.textContent = index < 0 ? 'Explore layers ↓' : index > last ? 'Replay ↑' : '↓'
    next.setAttribute('aria-label', layers[index] ? 'Next layer' : next.textContent)
    section.querySelector('.more').hidden = index <= last
  }

  let held
  function draw(progress) {
    const edge = Math.min(progress, 1 - progress)
    const spread = smooth((edge - .02) / .14)
    // Pause on each layer. Only the pieces above it lift out of its way.
    const position = clamp((progress - start) / span) * last
    const base = Math.floor(position)
    const cursor = base + smooth((position - base - .24) / .52)
    const reading = smooth((edge - .105) / .065)
    // Scroll events during a reading pause leave the entire scene unchanged.
    if (reading === 1 && cursor === held) return
    held = reading === 1 ? cursor : undefined
    describe(reading < .25 ? (progress < .5 ? -1 : last + 1) : Math.round(cursor))

    const labels = smooth((spread - .87) / .13)
    list.style.opacity = labels
    list.style.visibility = labels ? 'visible' : 'hidden'

    // All six pieces share one projection. At zero depth their original
    // coordinates line up exactly, including the shell behind Firefox.
    const flat = compact.matches ? 1.07 : 1.32
    const a = flat + (.91 - flat) * spread
    const b = -.14 * spread
    const c = .24 * spread
    const d = flat + (.56 - flat) * spread
    const cx = compact.matches ? 450 : 600 - 150 * spread
    const x = cx - a * 450 - c * 270
    const y = 270 - b * 450 - d * 270
    // On the way back, settle the panes before Firefox and the tab bar.
    const stagger = progress > .5 ? spread * (1 - spread) : 0
    const tops = {}
    for (let i = last; i >= 0; i--) {
      const { plane, pin, leader, line, dot, offset } = layers[i]
      const { depth, delay = 0, guides, target, guide } = layers[i]
      const lifted = clamp(cursor - i)
      const top = y + depth * (spread + delay * stagger) - 42 * lifted * reading
      tops[plane.id] = top
      const focus = clamp(1 - Math.abs(cursor - i))
      plane.setAttribute('transform', `matrix(${a} ${b} ${c} ${d} ${x} ${top})`)
      plane.style.opacity = 1 - reading * (1 - focus) * (.31 + .21 * lifted)

      // Account for the pane inset when projecting pins and guide endpoints.
      const left = x + c * offset
      const origin = top + d * offset
      if (guide) {
        guide.style.opacity = focus * reading
        if (focus && reading) {
          const gap = tops[target] - top
          guide.setAttribute('d', guides.map(([u, v]) =>
            `M${a * u + c * v + left} ${b * u + d * v + origin}v${gap}`
          ).join(''))
        }
      }
      const px = a * pin[0] + c * pin[1] + left
      const py = b * pin[0] + d * pin[1] + origin
      leader.style.opacity = labels
      line.setAttribute('x1', px)
      line.setAttribute('y1', py)
      dot.setAttribute('cx', px)
      dot.setAttribute('cy', py)
    }
  }

  // The middle two thirds of the scroll select a layer. The ends open
  // and reassemble the stack. Buttons use exactly the same stops.
  function go(index) {
    const progress = index < 0 ? 0 : index > last ? 1 : start + index / last * span
    if (!motion.matches) {
      draw(progress)
      return
    }
    const rect = section.getBoundingClientRect()
    scrollTo({ top: scrollY + rect.top + progress * (rect.height - stage.offsetHeight) })
  }
  prev.onclick = () => go(active - 1)
  next.onclick = () => go(active > last ? -1 : active + 1)

  let frame, previous
  function update() {
    frame = 0
    const rect = section.getBoundingClientRect()
    const progress = clamp(-rect.top / (rect.height - stage.offsetHeight))
    if (progress !== previous) draw(progress)
    previous = progress
  }
  function queue() {
    if (!frame) frame = requestAnimationFrame(update)
  }
  function configure() {
    section.toggleAttribute('data-scroll', motion.matches)
    cancelAnimationFrame(frame)
    frame = 0
    previous = active = held = undefined
    if (motion.matches) {
      addEventListener('scroll', queue, { passive: true })
      update()
    } else {
      removeEventListener('scroll', queue)
      draw(0)
    }
  }
  section.setAttribute('data-ready', '')
  compact.addEventListener('change', configure)
  motion.addEventListener('change', configure)
  addEventListener('resize', () => { if (motion.matches) queue() })
  configure()
})()
