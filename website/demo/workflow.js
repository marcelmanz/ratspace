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
    if (!visible || document.hidden || paused || reduced.matches) {
      demo.querySelector('.signals').getAnimations({ subtree: true }).forEach(animation => animation.cancel())
      return
    }
    transfer()
    timer = setTimeout(() => {
      show((step + 1) % steps.length)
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
    toggle.hidden = reduced.matches
    show(reduced.matches ? steps.length - 1 : 0)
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
