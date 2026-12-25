(() => {
  const demo = document.querySelector('.demo')
  const desktop = demo.querySelector('.desktop')
  const client = desktop.querySelector('.client')
  const server = desktop.querySelector('.server')
  const explorer = desktop.querySelector('.explorer')
  const reader = desktop.querySelector('.reader')
  const agent = desktop.querySelector('.agent')
  const meter = desktop.querySelector('.costs')
  const tabs = [...desktop.querySelectorAll('.deck-bar [aria-controls]')]
  const workspaces = tabs.map(tab => document.getElementById(tab.getAttribute('aria-controls')))
  const allPanes = desktop.querySelector('.all-panes')
  const files = [...explorer.querySelectorAll('button')]
  const view = demo.querySelector('.view-switch')
  const action = demo.querySelector('.demo-action')
  const hint = demo.querySelector('.demo-hint')
  const reduced = matchMedia('(prefers-reduced-motion: reduce)')

  const steps = [
    ['tty', 2250, 'Launch Ratspace'],
    ['terminal', 2000, "You're in a terminal multiplexer"],
    ['split', 1800, 'Split your terminal into panes'],
    ['browser', 2050, 'Run graphical applications'],
    ['space', 1800, 'Zoom out into endless space'],
    ['explore', 1200, 'Build your own workflows via <em>components</em>'],
    ['preview', 1250],
    ['arrange', 1500, 'Arrange your workspace'],
    ['agent', 1900, 'Work with an agent'],
    ['costs', 1550, 'Track session costs'],
    ['tested', 1450, 'Follow test results'],
    ['return', 1650, 'See your changes live'],
    ['overview', 1800, 'Never lose sight of your work'],
    ['play', 0, 'Drag panes or pick a tab. Try it now!']
  ]
  const end = steps.length - 1
  const startsAt = name => steps.findIndex(([stage]) => stage === name)
  let step = -1
  let visible = false
  let timer
  let deadline
  let remaining = 0
  let activeTab = 0
  let overview = false

  function costs(price, input, output) {
    return `<strong>Codex</strong><div class="cost" style="--value:${100 * output / (input + output)}%">≈ $${price}</div>Input   ${input} tokens\nOutput  ${output} tokens`
  }

  function showBrowser(show) {
    client.classList.toggle('show-app', show)
    const button = client.querySelector('button')
    button.title = show ? 'Reveal terminal' : 'Show Firefox'
    button.setAttribute('aria-label', button.title)
  }

  function selectFile(index) {
    files.forEach((file, i) => file.setAttribute('aria-pressed', i === index))
    reader.querySelector('.strip span').textContent = 'Preview · ' + files[index].textContent
    reader.querySelectorAll('.body > div').forEach((page, i) => { page.hidden = index !== i })
    if (!reduced.matches) {
      desktop.querySelector('.file-link').animate([
        { stroke: '#ffca76', strokeWidth: 3 }, { stroke: '#94aec9', strokeWidth: 1.4 }
      ], 450)
    }
  }

  function showTabs() {
    const tiled = desktop.classList.contains('tiled')
    const showAll = overview && !tiled
    desktop.classList.toggle('overview', showAll)
    allPanes.hidden = tiled || step < startsAt('overview')
    allPanes.setAttribute('aria-pressed', showAll)
    tabs.forEach((tab, i) => {
      tab.setAttribute('aria-pressed', !showAll && i === activeTab)
      workspaces[i].inert = !showAll && i !== activeTab
    })
    drawLinks()
  }

  function toggleOverview() {
    overview = !overview
    showTabs()
  }

  function toggleView() {
    const tiled = desktop.classList.toggle('tiled')
    desktop.querySelector('.view-name').textContent = tiled ? 'Multiplexer' : 'Space'
    view.textContent = tiled ? 'Enter Space' : 'Tile panes'
    hint.textContent = tiled ? 'Pick a tab to switch workspaces.' : steps[end][2]
    showTabs()
  }

  function advance(index) {
    const [stage, duration, label] = steps[index]
    const ready = index === end
    step = index
    desktop.dataset.stage = stage
    desktop.inert = !ready
    desktop.querySelector('.view-name').textContent = index < startsAt('space') ? 'Multiplexer' : 'Space'
    explorer.setAttribute('aria-hidden', index < startsAt('explore'))
    reader.setAttribute('aria-hidden', index < startsAt('preview'))
    client.classList.toggle('can-toggle', ready)
    showBrowser(index >= startsAt('browser'))
    tabs[1].hidden = index < startsAt('agent')
    activeTab = !tabs[1].hidden && index < startsAt('return') ? 1 : 0
    overview = index >= startsAt('overview')
    meter.setAttribute('aria-hidden', index < startsAt('costs'))
    if (stage === 'costs' || stage === 'tested' || ready) {
      meter.querySelector('.body').innerHTML = stage === 'costs'
        ? costs('0.02', 2400, 360) : costs('0.08', 6200, 1800)
    }
    client.classList.toggle('updated', index >= startsAt('return'))
    view.hidden = !ready
    action.textContent = ready ? 'Replay ↻' : 'Try it ↗'
    // Keep the caption while the second component opens.
    if (label) hint.innerHTML = label
    showTabs()
    remaining = duration
    schedule()
  }

  // The tour runs once, only while the desktop is on screen.
  function schedule() {
    clearTimeout(timer)
    const paused = document.hidden || !visible
    demo.toggleAttribute('data-paused', paused)
    if (!paused && step >= 0 && step < end) {
      deadline = performance.now() + remaining
      timer = setTimeout(() => advance(step + 1), remaining)
    }
  }
  function visibility() {
    if (deadline) remaining = Math.max(0, deadline - performance.now())
    deadline = undefined
    schedule()
  }

  const drawLinks = trackConnections(desktop, [
    ['.server-link', server, explorer],
    ['.file-link', explorer, reader],
    ['.cost-link', agent, meter]
  ])

  const raise = enablePaneDragging(desktop, drawLinks, pane => {
    activeTab = workspaces.indexOf(pane.closest('.workspace'))
  })
  desktop.onkeydown = event => {
    if (!event.metaKey) return
    if (event.key === 'f' && !allPanes.hidden) {
      event.preventDefault()
      if (!event.repeat) toggleOverview()
      return
    }
    if (['1', '2'].includes(event.key)) {
      event.preventDefault()
      tabs[Number(event.key) - 1].click()
      return
    }
    if (event.key === ' ' || (event.key === 'Enter' && client.contains(event.target))) {
      event.preventDefault()
      if (event.repeat) return
      if (event.key === ' ') toggleView()
      else showBrowser(!client.classList.contains('show-app'))
      return
    }
  }
  files.forEach((file, i) => { file.onclick = () => selectFile(i) })
  tabs.forEach((tab, i) => {
    tab.onclick = () => {
      activeTab = i
      overview = false
      showTabs()
      tab.focus({ preventScroll: true })
    }
  })
  agent.querySelector('button').onclick = () => {
    showBrowser(true)
    raise(client)
    tabs[0].click()
  }
  client.querySelector('button').onclick = () => showBrowser(!client.classList.contains('show-app'))
  allPanes.onclick = toggleOverview
  view.onclick = toggleView
  action.onclick = () => {
    if (step < end) return advance(end)
    if (desktop.classList.contains('tiled')) toggleView()
    for (const pane of desktop.querySelectorAll('.pane')) {
      pane.removeAttribute('style')
      pane.classList.remove('front')
    }
    selectFile(2)
    advance(0)
  }

  new IntersectionObserver(([entry]) => {
    visible = entry.isIntersecting
    visibility()
  }).observe(demo)
  document.addEventListener('visibilitychange', visibility)
  reduced.addEventListener('change', () => { if (reduced.matches && step < end) advance(end) })
  function start() {
    if (step === -1) advance(reduced.matches ? end : 0)
  }
  introduceDesktop().then(start, start)
})()
