(() => {
  const section = document.querySelector('#components')
  const demo = section.querySelector('.workflow')
  const toggle = section.querySelector('figcaption button')
  const files = [...demo.querySelectorAll('.artifacts button')]
  const previews = demo.querySelectorAll('.inspect .body > div')
  const log = demo.querySelectorAll('.log')
  const reduced = matchMedia('(prefers-reduced-motion: reduce)')
  const steps = [
    { task: 'Test failed', progress: 25, cost: '0.02', tokens: '2,400', output: 12 },
    { task: 'Running tests', progress: 75, cost: '0.06', tokens: '5,600', output: 18 },
    { task: 'Tests passed', progress: 100, cost: '0.08', tokens: '8,000', output: 23 }
  ]
  let step = 0
  let visible = false
  let paused = false
  let timer
  let opening = []

  // The picker turns into the new pane. Follow the drag from its source edge.
  function launch(name) {
    demo.dataset.launch = name
    demo.inert = true
    const first = name === 'artifacts'
    const pane = demo.querySelector(first ? '.artifacts' : '.inspect')
    const choice = first ? { left: '26%', top: '79%' } : { left: '76%', top: '86%' }
    const source = first ? { left: '26%', top: '53%' } : { left: '48%', top: '76.5%' }
    const target = first ? { left: '26%', top: '63%' } : { left: '57%', top: '76.5%' }
    const duration = 2400
    const dragStart = .7
    const dragEnd = .9
    const pointer = demo.querySelector('.flow-pointer').animate([
      { ...choice, opacity: 0, transform: 'translate(50%, 50%)' },
      { ...choice, opacity: 1, transform: 'none', offset: .22 },
      { ...choice, transform: 'scale(.75)', offset: .36 },
      { ...choice, transform: 'none', offset: .42, easing: 'ease-in-out' },
      { ...source, offset: .66 },
      { ...source, offset: dragStart },
      { ...target, opacity: 1, offset: dragEnd },
      { ...target, opacity: 0 }
    ], duration)
    opening = [
      pointer,
      demo.querySelector('.picker').animate([
        { opacity: 0, transform: 'scale(.9)' },
        { opacity: 1, transform: 'none', offset: .24 },
        { opacity: 1, offset: .9 },
        { opacity: 0 }
      ], { duration: 1000, fill: 'forwards' }),
      pane.animate({ opacity: [0, 1] }, { delay: 900, duration: 180, fill: 'backwards' }),
      demo.querySelector(`#${name}-wire`).animate({
        transform: [first ? 'scaleY(0)' : 'scaleX(0)', 'none'],
        stroke: ['var(--gold)', 'var(--gold)']
      }, { delay: duration * dragStart, duration: duration * (dragEnd - dragStart), fill: 'backwards' }),
      pane.querySelector('.body').animate({ opacity: [0, 1] }, {
        delay: duration * dragEnd, duration: 200, fill: 'backwards'
      })
    ]
    pointer.onfinish = () => {
      finishLaunch()
      if (first) launch('preview')
      schedule()
    }
  }

  function finishLaunch() {
    for (const animation of opening) {
      animation.onfinish = null
      animation.cancel()
    }
    opening = []
    delete demo.dataset.launch
    demo.inert = false
  }

  function pulse(name, delay = 0) {
    if (!visible || reduced.matches) return
    const wire = demo.querySelector(`.signals use[href="#${name}-wire"]`)
    wire.getAnimations().forEach(animation => animation.cancel())
    wire.animate([
      { strokeDashoffset: 0, opacity: 0 },
      { opacity: 1, offset: .1 },
      { opacity: 1, offset: .9 },
      { strokeDashoffset: -1, opacity: 0 }
    ], { duration: 580, delay })
  }

  function preview(index) {
    files.forEach((file, i) => file.setAttribute('aria-pressed', i === index))
    previews.forEach((page, i) => { page.hidden = i !== index })
  }

  function transfer() {
    pulse('activity')
    pulse('costs', 360)
    pulse('artifacts', 720)
    pulse('preview', 1300)
  }

  function show(index) {
    step = index
    const { task, progress, cost, tokens, output } = steps[index]
    log.forEach((line, i) => { line.hidden = i > step })
    demo.querySelector('.activity strong').textContent = task
    demo.querySelector('.activity .body span').textContent = progress + '%'
    demo.querySelector('.progress').style.setProperty('--value', progress + '%')
    const meter = demo.querySelector('.cost')
    meter.textContent = '≈ $' + cost
    meter.style.setProperty('--value', output + '%')
    demo.querySelector('.spend .body span').textContent = tokens + ' tokens'
    // Artifacts lists the latest file first.
    const latest = files.length - 1 - index
    files.forEach((file, i) => { file.hidden = i < latest })
    preview(latest)
  }

  function schedule() {
    clearTimeout(timer)
    const playing = visible && !document.hidden && !paused && !reduced.matches
    if (opening.length) {
      for (const animation of opening) {
        if (animation.playState === 'finished') continue
        if (playing) animation.play()
        else animation.pause()
      }
      return
    }
    if (!playing) {
      demo.querySelector('.signals').getAnimations({ subtree: true }).forEach(animation => animation.cancel())
      return
    }
    transfer()
    timer = setTimeout(() => {
      show((step + 1) % steps.length)
      if (step === 0) launch('artifacts')
      schedule()
    }, step === steps.length - 1 ? 4200 : 3000)
  }

  function pause(value) {
    paused = value
    toggle.textContent = paused ? 'Resume demo' : 'Pause demo'
    schedule()
  }

  toggle.onclick = () => pause(!paused)
  files.forEach((file, i) => {
    file.onclick = () => {
      pause(true)
      preview(i)
      pulse('preview')
    }
  })
  function reset() {
    finishLaunch()
    toggle.hidden = reduced.matches
    show(reduced.matches ? steps.length - 1 : 0)
    if (!reduced.matches) launch('artifacts')
    pause(false)
  }
  reset()
  reduced.addEventListener('change', reset)
  document.addEventListener('visibilitychange', schedule)
  new IntersectionObserver(([entry]) => {
    visible = entry.intersectionRatio >= .35
    schedule()
  }, { threshold: .35 }).observe(demo)
})()
