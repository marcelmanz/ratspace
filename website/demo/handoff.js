(() => {
  const section = document.querySelector('#remotes')
  const demo = section.querySelector('.handoff')
  const find = selector => demo.querySelector(selector)
  const caption = section.querySelector('figcaption span')
  const toggle = section.querySelector('figcaption button')
  const reduced = matchMedia('(prefers-reduced-motion: reduce)')
  // The laptop follows just the remote terminal. The desktop keeps its local panes.
  find('.laptop .screen').append(find('.tests').cloneNode(true))
  const results = demo.querySelectorAll('.result')
  const scenes = [
    [0, 'desk', 'Run a remote pane alongside your local apps.'],
    [2600, 'away', 'Detach without stopping your work.'],
    [4800, 'login', 'Reconnect from another device.'],
    [7800, 'attached', 'Pick up where you left off.'],
    [10000, 'shared', 'Use the same pane on both computers.'],
    [14000, 'mobile', 'Mobile access is coming soon.']
  ]
  const command = 'ratspace attach server:work'
  const finish = scenes.at(-1)[0]
  const testsDone = finish - 800
  let elapsed = 0
  let visible = false
  let paused = false
  let timer

  function draw() {
    const [start, scene, text] = scenes.findLast(([at]) => elapsed >= at)
    if (demo.dataset.scene !== scene) {
      demo.dataset.scene = scene
      caption.textContent = text
      demo.classList.toggle('together', scene === 'shared' || scene === 'mobile')
    }
    if (scene === 'login') {
      find('.login span').textContent = command.slice(0, Math.max(0, (elapsed - start - 300) / 65))
    }
    // Both views follow one server clock, even while the viewer is detached.
    const count = 2 + Math.floor(46 * Math.min(elapsed / testsDone, 1))
    const progress = count + '/48 tests'
    if (find('.count').textContent === progress) return
    demo.style.setProperty('--progress', count / 48)
    find('.count').textContent = progress
    for (const result of results) {
      result.textContent = count === 48 ? '✓ 48 passed' : progress
    }
  }

  function schedule() {
    clearInterval(timer)
    const done = elapsed === finish
    const play = visible && !document.hidden && !paused && !done
    demo.classList.toggle('playing', play)
    toggle.textContent = done ? 'Replay demo' : paused ? 'Resume demo' : 'Pause demo'
    if (!play) return
    const started = performance.now() - elapsed
    timer = setInterval(() => {
      elapsed = Math.min(finish, performance.now() - started)
      draw()
      if (elapsed === finish) schedule()
    }, 100)
  }

  function reset() {
    elapsed = reduced.matches ? finish : 0
    paused = false
    toggle.hidden = reduced.matches
    draw()
    schedule()
  }

  toggle.onclick = () => {
    if (elapsed === finish) return reset()
    paused = !paused
    schedule()
  }
  reset()
  reduced.addEventListener('change', reset)
  document.addEventListener('visibilitychange', schedule)
  new IntersectionObserver(([entry]) => {
    visible = entry.intersectionRatio >= .35
    schedule()
  }, { threshold: .35 }).observe(demo)
})()
