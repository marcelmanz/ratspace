(() => {
  const desktop = document.querySelector('.desktop')
  const client = desktop.querySelector('.client')
  const shell = desktop.querySelector('.shell')
  const explorer = desktop.querySelector('.explorer')
  const reader = desktop.querySelector('.reader')
  const panes = desktop.querySelectorAll('.pane')
  const view = document.querySelector('.cue button')
  const keycap = document.querySelector('.cue kbd')
  const hint = document.querySelector('.cue span')
  const reduced = matchMedia('(prefers-reduced-motion: reduce)')
  const playback = document.querySelector('.playback')
  const chapters = [...document.querySelectorAll('.chapters button')]
  const drawLinks = trackConnections(desktop, [
    ['.project-link', shell, explorer],
    ['.file-link', explorer, reader]
  ])

  // Each chapter can start directly, without playing the previous steps.
  const steps = [
    [
      ['launch', 'firefox', 'Type the command', client],
      ['browser', 'Enter', 'Open Firefox', client],
      ['terminal', 'Super+Enter', 'Show the shell', client],
      ['restore', 'Super+Enter', 'Return to Firefox', client]
    ],
    [
      ['split', 'Super+N', 'Split the pane', shell],
      ['previous', 'Super+H', 'Focus the left pane', client],
      ['next', 'Super+L', 'Focus the right pane', shell]
    ],
    [
      ['explore', 'Super+E', 'Open Explorer', explorer],
      ['select', '↓', 'Select README.md', explorer],
      ['preview', 'p', 'Preview README.md', reader, 2200]
    ],
    [
      ['space', 'Super+Space', 'Enter Space', reader, 1900],
      ['grab', 'Drag', 'Grab the title bar', reader, 850],
      ['drag', 'Drag', 'Move the pane', reader, 1900],
      ['tile', 'Super+Space', 'Tile the panes', reader]
    ]
  ]
  let chapter = 0
  let step = 0
  let singleChapter = false
  let playing = !reduced.matches
  let visible = false
  let timer, started, remaining

  function focusPane(focus) {
    panes.forEach(pane => pane.classList.toggle('current', pane === focus))
  }

  function setTiled(tiled) {
    desktop.classList.toggle('tiled', tiled)
    desktop.querySelector('.view-name').textContent = tiled ? 'Multiplexer' : 'Space'
    drawLinks()
  }

  // After retiling, let the reader try moving the same four panes.
  enablePaneDragging(desktop, drawLinks, focusPane)
  function practice(tiled) {
    setTiled(tiled)
    desktop.inert = tiled
    view.textContent = tiled ? 'Try Space' : 'Tile panes'
    hint.textContent = tiled ? 'Move panes yourself' : 'Drag or use arrow keys'
  }
  view.addEventListener('click', () => practice(!desktop.classList.contains('tiled')))

  function show() {
    const [action, key, caption, focus, duration = 1650] = steps[chapter][step]
    if (!view.hidden) {
      view.hidden = true
      keycap.hidden = false
      desktop.inert = true
      delete desktop.dataset.stage
      panes.forEach(pane => {
        pane.removeAttribute('style')
        pane.classList.remove('front')
      })
    }
    desktop.dataset.action = action
    setTiled(chapter !== 3 || action === 'tile')
    client.classList.toggle('show-app', action !== 'launch' && action !== 'terminal')
    shell.setAttribute('aria-hidden', chapter < 1)
    explorer.setAttribute('aria-hidden', chapter < 2)
    reader.setAttribute('aria-hidden', chapter < 3 && action !== 'preview')
    explorer.querySelectorAll('.body div').forEach((row, i) => {
      row.classList.toggle('selected', i === (action === 'explore' ? 2 : 3))
    })
    focusPane(focus)
    keycap.textContent = key
    hint.textContent = caption
    chapters.forEach((button, i) => button.setAttribute('aria-pressed', chapter === i))
    remaining = duration
    schedule()
  }

  function advance() {
    timer = null
    if (step + 1 < steps[chapter].length) {
      step++
    } else if (singleChapter || chapter + 1 === steps.length) {
      if (chapter + 1 === steps.length) {
        desktop.dataset.stage = 'play'
        view.hidden = false
        keycap.hidden = true
        practice(true)
      }
      playing = false
      remaining = 0
      schedule()
      return
    } else {
      chapter++
      step = 0
    }
    show()
  }

  function schedule() {
    clearTimeout(timer)
    const running = playing && visible && !document.hidden
    document.querySelector('.demo').toggleAttribute('data-paused', !running)
    const action = playing ? 'Pause' : remaining ? 'Play' : 'Replay'
    playback.dataset.icon = action.toLowerCase()
    playback.title = action + ' walkthrough'
    playback.setAttribute('aria-label', playback.title)
    if (running) {
      started = performance.now()
      timer = setTimeout(advance, remaining)
    } else if (timer) {
      remaining = Math.max(1, remaining - (performance.now() - started))
      timer = null
    }
  }

  chapters.forEach((button, i) => button.addEventListener('click', () => {
    chapter = i
    step = 0
    singleChapter = true
    playing = true
    show()
  }))
  playback.addEventListener('click', () => {
    playing = !playing
    if (remaining) return schedule()
    chapter = step = 0
    singleChapter = false
    show()
  })
  reduced.addEventListener('change', () => {
    if (reduced.matches) {
      playing = false
      schedule()
    }
  })
  document.addEventListener('visibilitychange', schedule)
  new IntersectionObserver(([entry]) => {
    // A landscape phone may show only part of the desktop at a time.
    const short = entry.rootBounds && entry.rootBounds.height < entry.boundingClientRect.height
    const inView = entry.intersectionRatio >= (short ? .3 : .6)
    if (visible === inView) return
    visible = inView
    schedule()
  }, { threshold: [.3, .6] }).observe(desktop)
  show()
})()
