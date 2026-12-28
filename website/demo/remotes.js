// The diagrams illustrate live views. The SSH grids come from ratspace-tui.
const reduce = matchMedia('(prefers-reduced-motion: reduce)')
const sky = '<svg class="r-sky" viewBox="0 0 900 540" preserveAspectRatio="xMidYMid slice" aria-hidden="true"><use href="../architecture/desktop.svg#skyline"/></svg>'
const panes = {
  server: ['npm run dev', '<b>vite</b> ready <i>:3000</i>'],
  logs: ['server logs', '<b>200</b> GET /api'],
  editor: ['nvim', '<i>fn</i> main() { <em>▌</em> }'],
  tests: ['cargo test', '<b>12 passed</b>']
}
function windowPane(id, classes = '') {
  const [title, body] = panes[id]
  return '<div class="r-pane ' + classes + '"><div>⠿ ' + title + '</div><div>' + body + '</div></div>'
}

function device(name, body, tabs) {
  return '<div class="r-device"><div class="r-host"><span>●</span> ' + name +
    '</div><div class="r-monitor">' + sky + body + '<div class="r-tabs">' + tabs + '</div></div></div>'
}

const scopes = {
  pane: 'Server logs open beside your editor in the current tab.',
  tab: 'Tab 1 keeps its layout and follows new panes on the server.',
  workspace: 'Both remote tabs join your local tabs. The programs stay on the server.'
}

function journey(scope) {
  const single = scope === 'pane'
  const all = scope === 'workspace'
  const source = windowPane('server', single ? '' : 'r-outline') + windowPane('logs', 'r-outline')
  const destination = single ? windowPane('editor') + windowPane('logs', 'r-arrive r-outline') :
    '<div class="r-leave">' + windowPane('editor') + '</div><div class="r-arrive">' + source + '</div>'
  const cargo = (single ? '' : windowPane('server')) + windowPane('logs') + (all ? windowPane('tests') : '')
  const tabs = single ? '<em>[1]</em>' : '1 <em class="r-arrive">[2]' + (all ? ' 3' : '') + '</em>'
  return device('server:work', source, '<em>[1]</em> ' + (all ? '<em>2</em>' : '2')) +
    '<div class="r-wire"><span></span></div>' + device('laptop', destination, tabs) +
    '<div class="r-ship">' + cargo + '</div>'
}

// A test run belongs to the server, even when the laptop disconnects.
function attachment(el) {
  const steps = [
    ['Attach', 'Your laptop opens the editor and terminal running on the server.'],
    ['Run tests', 'Start the tests from your laptop. They run on the server.'],
    ['Detach', 'Press Super + D to leave. Watch the tests continue on the server.'],
    ['Return', 'Attach again to see the results in the same terminal.']
  ]
  const desktop = output => windowPane('editor') +
    '<div class="r-pane r-outline"><div>⠿ terminal</div><div>' + output + '</div></div>'
  walkthrough(el, steps, index => {
    const detached = index === 2
    const counter = '<span class="r-count"><span>12<br>14<br>16<br>18<br>20<br>22</span></span>'
    const output = [
      '$ <em>▌</em>',
      '$ cargo test<br><i>Testing…</i>  4 / 24',
      '$ cargo test<br><i>Testing…</i> ' + counter + ' / 24',
      '$ cargo test<br><b>✓ 24 passed</b>'
    ][index]
    const server = device('Server · work', desktop(output), '<em>[1]</em>  2')
    const laptop = detached
      ? '<div class="r-away"><strong>Detached</strong>Tests still running</div>'
      : index === 0
        ? '<div class="r-login"><b>$</b> ratspace attach server:work</div><div class="r-connected">' + desktop(output) + '</div>'
        : desktop(output)
    const wire = detached ? '<div class="r-unplugged">×</div>' :
      '<div class="r-wire' + (index === 1 ? ' r-duplex' : '') + '"><span></span></div>'
    return server + wire + device('Your laptop', laptop, detached ? '' : '<em>[1]</em>  2')
  })
}

function pairing(el) {
  const steps = [
    ['Invite', 'Run ratspace pair on the server to get a one-use invitation.'],
    ['Join', 'Copy the full join command to your laptop. The code here is shortened.'],
    ['Paired', 'You can now select the server in Remotes on your laptop.']
  ]
  const join = 'ratspace join <em>rs1-7KM…</em>'
  const ticket = '<div class="r-ticket"><span>█▀▀█ ▀▄ █▀▀█<br>█▄▄█ ▄▀ █▄▄█<br>▄▀ ▄█▀▀▄ ▀▄▀<br>█▀▀█ ▄█▄▀▀▄█<br>█▄▄█ ▀▄▀▄██▄</span><i>One use<br>5 minutes</i></div>'
  walkthrough(el, steps, index => {
    const server = '<b>$</b> <span' + (index === 0 ? ' class="r-pair-type"' : '') + '>ratspace pair</span>' +
      '<div class="r-invite">' + ticket + join + '</div>'
    const laptop = index === 0 ? '<b>$</b> <em>▌</em>' :
      '<b>$</b> ' + (index === 1 ? '<span class="r-join">' + join + '</span>' : join) +
      (index === 2 ? '<div class="r-success">✓ Paired with server</div>' : '')
    const wire = index === 0 ? '<div class="r-wire" style="visibility:hidden"></div>' :
      '<div class="r-wire' + (index === 2 ? ' r-paired' : '') + '"><span></span></div>'
    return device('Server', server, '') +
      wire + device('Your laptop', laptop, '')
  })
}

function walkthrough(el, steps, render) {
  const heading = document.createElement('strong')
  el.querySelector('.r-bar').prepend(heading)
  const scene = el.querySelector('.r-scene')
  const caption = el.querySelector('.r-caption')
  const replay = el.querySelector('.r-replay')
  function show(index) {
    scene.innerHTML = render(index)
    heading.textContent = (index + 1) + ' / ' + steps.length + ' · ' + steps[index][0]
    caption.textContent = steps[index][1]
    if (index < steps.length - 1) {
      const timer = document.createElement('div')
      timer.className = 'r-progress'
      timer.onanimationend = () => {
        if (timer.isConnected) show(index + 1)
      }
      scene.append(timer)
    }
  }
  replay.onclick = () => {
    el.classList.add('r-replaying')
    show(0)
  }
  show(reduce.matches ? steps.length - 1 : 0)
}

function port() {
  return '<div class="r-service"><strong>⠿ server</strong><span>$ npm run dev</span><b>localhost:3000</b></div>' +
    '<div class="r-wire r-duplex"><span></span></div>' +
    '<div class="r-service"><strong>◉ laptop</strong><span>127.0.0.1:8080</span><b>200 OK</b></div>'
}

function tuiGrid(rows, mode, width) {
  const grid = document.createElement('div')
  grid.className = 'r-grid r-' + mode + ' r-cols-' + width
  for (const row of rows) {
    const line = document.createElement('div')
    for (const [x, color, text] of row) {
      // Keep symbols on their own columns. A wider fallback glyph (e.g. ⠿)
      // must not push the rest of the header past the pane's right edge.
      for (const part of text.matchAll(/[ -~]+|─+|./gu)) {
        const run = document.createElement('span')
        run.style.left = (x + part.index) + 'ch'
        run.style.color = color
        run.textContent = part[0]
        line.append(run)
      }
    }
    grid.append(line)
  }
  return grid
}

async function terminal(scene) {
  const frames = await fetch(new URL('remote-tui.json', import.meta.url)).then(r => r.json())
  const commands = ['ssh server', 'ratspace open work --headless', 'ratspace attach work']
  scene.innerHTML = '<div class="r-shell">' + commands.map((cmd, i) =>
    '<div><b>' + (i ? 'server' : 'laptop') + ' $</b> <span style="--n:' + cmd.length + '">' + cmd + '</span></div>'
  ).join('') + '</div>'
  for (const [width, modes] of Object.entries(frames)) {
    for (const [mode, rows] of Object.entries(modes)) scene.append(tuiGrid(rows, mode, width))
  }
}

const visible = new Set()
function playState(el) {
  el.classList.toggle('r-playing', visible.has(el) && !document.hidden)
}
const observer = new IntersectionObserver(entries => {
  for (const { target, isIntersecting } of entries) {
    if (isIntersecting) visible.add(target)
    else visible.delete(target)
    playState(target)
  }
})
document.addEventListener('visibilitychange', () => visible.forEach(playState))

async function demo(el) {
  const type = el.dataset.remoteDemo
  const picker = type === 'import'
  el.innerHTML = '<div class="r-bar">' + (picker
    ? '<div role="group" aria-label="Import size">' + Object.keys(scopes).map(scope =>
      '<button type="button" data-scope="' + scope + '">' + scope + '</button>'
    ).join('') + '</div>' : '') +
    '<button type="button" class="r-replay">↻ Replay</button></div>' +
    '<div class="r-scene" aria-hidden="true"></div>' +
    '<div class="r-caption" aria-live="polite"></div>'
  const scene = el.querySelector('.r-scene')
  const caption = el.querySelector('.r-caption')
  const replay = el.querySelector('.r-replay')
  function restart() {
    el.classList.add('r-replaying')
    for (const animation of scene.getAnimations({ subtree: true })) {
      animation.currentTime = 0
      animation.play()
    }
  }
  replay.onclick = restart
  if (picker) {
    const buttons = el.querySelectorAll('[data-scope]')
    const choose = scope => {
      for (const button of buttons) button.setAttribute('aria-pressed', button.dataset.scope === scope)
      scene.innerHTML = journey(scope)
      caption.textContent = scopes[scope]
    }
    for (const button of buttons) button.onclick = () => choose(button.dataset.scope)
    choose('pane')
  } else if (type === 'ssh') {
    await terminal(scene)
    caption.textContent = 'SSH into the server, attach to work and switch to Space.'
  } else if (type === 'pair') {
    pairing(el)
  } else if (type === 'attach') {
    attachment(el)
  } else {
    scene.innerHTML = port()
    caption.remove()
  }
  if (reduce.matches) el.classList.add('r-still')
  observer.observe(el)
}
document.querySelectorAll('[data-remote-demo]').forEach(el => {
  demo(el).catch(() => { el.hidden = true })
})
