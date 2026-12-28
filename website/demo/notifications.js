// Local samples only. No browser notification permission or running desktop required.
const sky = await fetch(new URL('sky.json', import.meta.url)).then(response => response.json())
const demo = document.getElementById('banner-demo')
demo.innerHTML = `
  <div class="sample-desktop">
    <svg viewBox="0 0 900 540" preserveAspectRatio="xMidYMid slice" aria-hidden="true">
      <use href="../architecture/desktop.svg#skyline"/>
    </svg>
    <div class="sample-pane">
      <div class="sample-title">⠿ bash • ~/orbit</div>
      <div class="example-shell"></div>
    </div>
    <div class="banner-stack"></div>
  </div>
  <div class="sample-kinds" role="group" aria-label="Send an example notification"></div>
  <div class="sample-actions">
    <label>Corner <select>
      <option value="top-right">Top right</option><option value="top-left">Top left</option>
      <option value="bottom-right">Bottom right</option><option value="bottom-left">Bottom left</option>
    </select></label>
    <label><input type="checkbox" class="space-mode" checked> Space</label>
    <label><input type="checkbox" class="show-banners" checked> Banners</label>
  </div>
  <div class="banner-history" role="status"></div>`
const stack = demo.querySelector('.banner-stack')
const enabled = demo.querySelector('.show-banners')
const space = demo.querySelector('.space-mode')
const corner = demo.querySelector('select')
const samples = {
  message: { label: 'Message', command: 'git fetch', output: '3 new commits', messages: [
    '3 new commits on main.', 'A new branch was pushed.', 'Tag v0.5.0 is available.'
  ] },
  success: { label: 'Success', command: 'cargo test', output: '28 passed, 0 failed', messages: [
    'All 28 tests passed.', 'Report saved to target/test.html', 'Coverage increased to 92%.'
  ] },
  warning: { label: 'Warning', command: 'cargo check', output: 'warning: unused imports', messages: [
    'Unused import in main.rs.', 'Unused variable in lib.rs.', 'Run cargo fix to clean up.'
  ] },
  alert: { label: 'Urgent', command: 'cargo run', output: 'error: address in use', messages: [
    'Port 8080 is already in use.', 'Server failed to start.', 'Check the process on 8080.'
  ] }
}
let kind = 'success'
let index = 0

// Each character gets one cell, even when a fallback font draws wider dots.
function sprite(name) {
  const pulse = document.createElement('span')
  pulse.className = 'braille'
  pulse.ariaHidden = 'true'
  const frames = sky[name].frames
  const cells = Array.from(frames[0].join(''), () => document.createElement('span'))
  pulse.append(...cells)
  function draw(progress) {
    const frame = frames[Math.round(progress * (frames.length - 1))].join('')
    if (pulse.textContent !== frame) {
      cells.forEach((cell, index) => { cell.textContent = frame[index] })
    }
  }
  draw(0)
  return { pulse, draw }
}

for (const [name, sample] of Object.entries(samples)) {
  const button = document.createElement('button')
  button.type = 'button'
  button.dataset.kind = name
  button.style.setProperty('--accent', 'rgb(' + sky[name].color.join(' ') + ')')
  button.append(sprite(name).pulse, sample.label)
  button.onclick = () => send(name)
  demo.querySelector('.sample-kinds').append(button)
}
const history = new Map()
const visible = new Map()
let next = 0

function render() {
  const last = [...history.values()].at(-1)
  demo.querySelector('.banner-history').textContent = last
    ? 'Inbox (' + history.size + ') · ' + last : 'Inbox empty'
  stack.replaceChildren()
  if (!visible.size) return
  const group = document.createElement('div')
  const { pulse, draw } = sprite(kind)
  group.style.setProperty('--accent', 'rgb(' + sky[kind].color.join(' ') + ')')
  group.append(pulse)
  for (const id of [...visible.keys()].reverse()) {
    const button = document.createElement('button')
    button.type = 'button'
    if (group.childElementCount === 1) {
      button.innerHTML = '<strong>Terminal</strong>  <b>' + samples[kind].command + '</b><br>'
    }
    button.append(history.get(id))
    button.onclick = button.oncontextmenu = event => {
      event.preventDefault()
      if (event.type === 'contextmenu') history.delete(id)
      else demo.querySelector('.sample-pane').animate(
        [{ borderColor: '#ecc48d' }, { borderColor: '#74879a' }], 700)
      visible.delete(id)
      render()
    }
    group.append(button)
  }
  stack.append(group)
  const start = [...visible.values()].at(-1)
  const reduced = matchMedia('(prefers-reduced-motion: reduce)').matches
  function animate(now) {
    if (!group.isConnected) return
    const age = Math.max(0, now - start)
    const t = reduced ? 1 : Math.max(0, Math.min(1, age / 180, (5000 - age) / 200))
    const progress = t * t * (3 - 2 * t)
    group.style.opacity = progress
    // Match the desktop animation, repeat once, then play it backwards.
    const sweep = reduced ? 1 : age < 540 ? age / 540
      : age >= 4400 ? Math.max(0, (5000 - age) / 600)
      : Math.max(0, Math.min(1, (age - 2230) / 540))
    draw(sweep)
    if (reduced || age >= 5000) return
    const wake = age >= 540 && age < 2230 ? 2230 : age >= 2770 && age < 4400 ? 4400 : 0
    if (wake) setTimeout(() => requestAnimationFrame(animate), wake - age)
    else requestAnimationFrame(animate)
  }
  animate(performance.now())
}

function send(name = kind) {
  if (name !== kind) {
    visible.clear()
    index = 0
    kind = name
  }
  const sample = samples[kind]
  for (const button of demo.querySelectorAll('[data-kind]')) {
    button.setAttribute('aria-pressed', button.dataset.kind === kind)
  }
  demo.querySelector('.example-shell').innerHTML =
    '<span>❯</span> ' + sample.command + '<br>' + sample.output + '<br><span>❯</span> ▏'
  const id = next++
  history.set(id, sample.messages[index++ % sample.messages.length])
  if (history.size > 250) history.delete(history.keys().next().value)
  if (enabled.checked) {
    visible.set(id, performance.now())
    if (visible.size > 3) visible.delete(visible.keys().next().value)
    setTimeout(() => { if (visible.delete(id)) render() }, 5000)
  }
  render()
}

function position() {
  stack.dataset.corner = space.checked ? 'pane' : corner.value
  demo.classList.toggle('in-space', space.checked)
}
space.onchange = () => {
  position()
  if (enabled.checked && !visible.size) send()
}
corner.onchange = () => {
  space.checked = false
  space.onchange()
}
enabled.onchange = () => {
  if (enabled.checked) send()
  else { visible.clear(); render() }
}
position()
const observer = new IntersectionObserver(([entry]) => {
  if (!entry.isIntersecting) return
  observer.disconnect()
  if (!next) {
    send()
    setTimeout(() => { if (next === 1 && visible.size) send() }, 900)
  }
})
observer.observe(demo)
