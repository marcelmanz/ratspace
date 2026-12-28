// All actions affect only the example data in this page.
import { pane } from './component-pane.js'

const examples = document.querySelectorAll('.component-demo')
const picker = document.querySelector('#component-picker')
const jump = document.createElement('select')
jump.setAttribute('aria-label', 'Jump to a component')
jump.add(new Option('Jump to a component', ''))
for (const example of examples) {
  const title = document.getElementById(example.dataset.example)
  jump.add(new Option(title.textContent, title.id))
  example.setAttribute('role', 'group')
  example.setAttribute('aria-label', title.textContent + ' example')
}
jump.onchange = () => {
  if (!jump.value) return
  const heading = document.getElementById(jump.value)
  location.hash = heading.id
  heading.querySelector('a').focus({ preventScroll: true })
  jump.value = ''
}
picker.prepend(jump)

function navigate(items, state) {
  const at = items.indexOf(state)
  return [
    ['ArrowUp', 'Previous', items.at(at - 1)],
    ['ArrowDown', 'Next', items[(at + 1) % items.length]]
  ]
}

function clickable(line, action) {
  line.className = 'selectable'
  line.onclick = action
}

pane('costs', 'pane', state => state === 'pane'
  ? [['Tab', 'Show workspace', 'workspace']]
  : [['Tab', 'Show connected pane', 'pane']])

pane('processes-and-ports', 'tasks', state => state === 'tasks'
  ? [['p', 'Show ports', 'ports']]
  : [['p', 'Show processes', 'tasks']])

const branches = ['main', 'fix', 'review']
pane('worktrees', 'fix', state => navigate(branches, state), (lines, state, draw) => {
  branches.forEach((branch, i) => {
    for (const row of [1, 2]) clickable(lines[i * 2 + row], () => draw(branch))
  })
})

const snapshots = ['checks', 'docs', 'review']
pane('snapshots', 'checks', state => {
  if (!snapshots.includes(state)) return [['Escape', 'Cancel', state.split('-')[1]]]
  return [...navigate(snapshots, state), ['d', 'Duplicate', 'copy-' + state], ['Delete', 'Remove', 'delete-' + state]]
}, (lines, state, draw) => {
  if (snapshots.includes(state)) snapshots.forEach((name, i) => clickable(lines[i], () => draw(name)))
})

const sessions = ['list', 'next', 'saved']
const names = new Map()
const fields = { rename: 'lunar-lab', 'rename-next': 'stardust', new: 'cheese-orbit' }
let sessionName
pane('sessions', 'list', state => {
  if (!sessions.includes(state)) {
    const back = state === 'rename-next' ? 'next' : 'list'
    return [
      ['Enter', state === 'new' ? 'Create' : 'Save', () => {
        const name = sessionName.value.trim()
        if (name || state === 'new') names.set(fields[state], name || 'star-tail')
        return back
      }],
      ['Escape', 'Cancel', back]
    ]
  }
  const actions = [...navigate(sessions, state), ['n', 'New session', 'new']]
  if (state !== 'saved') actions.push(['F2', 'Rename', state === 'next' ? 'rename-next' : 'rename'])
  return actions
}, (lines, state, draw) => {
  if (!sessions.includes(state)) {
    const field = lines.flatMap(line => [...line.children]).find(run => run.textContent.includes('▌'))
    const input = document.createElement('input')
    input.setAttribute('aria-label', 'Session name')
    input.maxLength = 11
    input.placeholder = 'Name or Enter for random'
    input.value = state === 'new' ? '' : names.get(fields[state]) || fields[state]
    sessionName = input
    field.className = 'session-name'
    field.replaceChildren(input)
    if (field.closest('.component-demo').contains(document.activeElement)) {
      input.focus({ preventScroll: true })
      input.select()
    }
    return
  }
  const first = lines.findIndex(line => line.textContent.includes('lunar-lab'))
  for (const line of lines.slice(first - 1, first + 2)) {
    for (const run of line.children) {
      const original = run.textContent.trim()
      if (!names.has(original)) continue
      run.textContent = run.textContent.replace(original, names.get(original))
      run.className = 'session-name'
    }
  }
  sessions.forEach((session, i) => clickable(lines[first + i], () => draw(session)))
  clickable(lines[first + sessions.length], () => draw('new'))
})

const clips = ['test', 'url', 'code', 'build']
pane('clipboard', 'test', state => {
  if (state === 'copied') return [['', 'Try again', 'test']]
  if (state === 'deleted') return [['', 'Clear search', 'test']]
  const actions = [['Enter', 'Copy', 'copied']]
  if (state === 'search') return [...actions, ['Delete', 'Remove', 'deleted'], ['', 'Clear search', 'test']]
  return [...navigate(clips, state), ...actions, ['', 'Search build cargo', 'search']]
}, (lines, state, draw) => {
  if (state === 'copied') lines.at(-1).firstChild.textContent = ' Copied'
  if (clips.includes(state)) clips.forEach((clip, i) => clickable(lines[i + 1], () => draw(clip)))
}, { copied: 'test' })

let decision
pane('notifications', 'list', state => {
  if (state === 'list') return [['Enter', 'Review request', 'review'], ['ArrowDown', 'Discord message', 'selected'], ['s', 'Settings', 'settings']]
  if (state === 'settings' || state === 'muted') return [
    ['ArrowRight', state === 'settings' ? 'Hide banners' : 'Show banners', state === 'settings' ? 'muted' : 'settings'],
    ['Enter', 'Save', 'list'], ['Escape', 'Cancel', 'list']
  ]
  if (state === 'selected') return [['Enter', 'Read message', 'desktop'], ['ArrowUp', 'Approval request', 'list']]
  if (state === 'review') {
    const decide = result => () => { decision = result; return 'accepted' }
    return [['y', 'Approve', decide('Approved')], ['n', 'Deny', decide('Denied')], ['Escape', 'Back', 'list']]
  }
  if (state === 'desktop' || state === 'second') {
    const first = state === 'desktop'
    return [
      [first ? 'ArrowRight' : 'ArrowLeft', first ? 'Next action' : 'Previous action', first ? 'second' : 'desktop'],
      ['Enter', first ? 'Open' : 'Mark as read', 'dismissed'],
      ['d', 'Dismiss', 'dismissed'], ['Escape', 'Back', 'selected']
    ]
  }
  return [['', state === 'accepted' ? decision + ' · Try again' : 'Try again', 'list']]
}, (lines, state, draw) => {
  if (state !== 'list' && state !== 'selected') return
  for (const i of [1, 2]) clickable(lines[i], () => draw('review'))
  for (const i of [5, 6]) clickable(lines[i], () => draw('desktop'))
})

pane('diff', 'patch', state => {
  if (state === 'tree' || state === 'second') return [
    ...navigate(['tree', 'second'], state), ['d', 'Show patch', state === 'tree' ? 'patch' : 'next']
  ]
  return [['c', 'Files', state === 'patch' ? 'tree' : 'second'],
    state === 'patch' ? [']', 'Next file', 'next'] : ['[', 'Previous file', 'patch']]
}, (lines, state, draw) => {
  if (state === 'tree' || state === 'second') {
    clickable(lines[1], () => draw('patch'))
    clickable(lines[2], () => draw('next'))
  }
})

const files = ['files', 'next', 'readme']
const views = ['src', 'cargo', 'preview']
pane('explorer', 'readme', state => {
  if (views.includes(state)) return [['Escape', 'Back to files', files[views.indexOf(state)]]]
  const recent = state === 'recent'
  const selected = files.includes(state) ? state : 'readme'
  return [
    ...navigate(files, selected),
    ['Enter', 'Open', views[files.indexOf(selected)]],
    ['s', recent ? 'Sort by name' : 'Newest first', recent ? 'readme' : 'recent']
  ]
}, (lines, state, draw) => {
  if (views.includes(state)) {
    clickable(lines[state === 'src' ? 1 : 0], () => draw(files[views.indexOf(state)]))
    return
  }
  for (const line of lines.slice(1, 4)) {
    const view = line.textContent.includes('src') ? 'src' : line.textContent.includes('Cargo') ? 'cargo' : 'preview'
    clickable(line, () => draw(view))
  }
})

let crop = [25, 25, 50, 50]
pane('window-capture', 'capture', state => {
  if (state === 'region') return [['Enter', 'Preview crop', 'cropped'], ['Escape', 'Cancel', 'capture']]
  if (state === 'cropped') return [['Enter', 'Capture full window', 'capture']]
  return [
    ['r', 'Crop', () => { crop = [25, 25, 50, 50]; return 'region' }],
    ['a', state === 'capture' ? 'Auto-capture' : 'Stop auto-capture', state === 'capture' ? 'auto' : 'capture']
  ]
}, (lines, state) => {
  const grid = lines[0].parentNode
  const image = grid.querySelector('img')
  grid.closest('.component-demo').onkeydown = null
  if (state === 'cropped') {
    const [x, y, w, h] = crop
    const canvas = document.createElement('canvas')
    canvas.width = Math.round(1280 * w / 100)
    canvas.height = Math.round(640 * h / 100)
    canvas.style.cssText = image.style.cssText
    image.decode().then(() => {
      canvas.getContext('2d').drawImage(image, 12.8 * x, 6.4 * y, canvas.width, canvas.height, 0, 0, canvas.width, canvas.height)
      image.replaceWith(canvas)
    })
    lines.at(-2).firstChild.textContent = ` ${canvas.width} × ${canvas.height}  ../region.png`
    variables.screenshot = '../region.png'
    return
  }
  variables.screenshot = '../orbit.png'
  if (state !== 'region') return
  // The PNG is 2:1. Clip the pixels, excluding the letterbox margins.
  image.style.width = 'min(100%, 24lh)'
  image.style.height = 'auto'
  image.style.left = '50%'
  image.style.top = '7lh'
  image.style.transform = 'translate(-50%, -50%)'
  const overlay = image.cloneNode()
  overlay.alt = ''
  grid.append(overlay)
  image.style.opacity = '.25'
  const move = () => {
    const [x, y, w, h] = crop
    overlay.style.clipPath = `inset(${y}% ${100-x-w}% ${100-y-h}% ${x}%)`
  }
  move()
  overlay.onpointerdown = event => {
    grid.parentNode.focus({ preventScroll: true })
    overlay.setPointerCapture(event.pointerId)
    event.preventDefault()
  }
  overlay.onpointermove = event => {
    if (!overlay.hasPointerCapture(event.pointerId)) return
    const scale = 100 / overlay.clientWidth
    crop[0] = Math.max(0, Math.min(100 - crop[2], crop[0] + event.movementX * scale))
    crop[1] = Math.max(0, Math.min(100 - crop[3], crop[1] + event.movementY * scale * 2))
    move()
  }
  overlay.style.touchAction = 'none'
  overlay.style.cursor = 'move'
  grid.closest('.component-demo').onkeydown = event => {
    if (!overlay.isConnected || !event.key.startsWith('Arrow')) return
    event.preventDefault()
    event.stopPropagation()
    const axis = ['ArrowUp', 'ArrowDown'].includes(event.key) ? 1 : 0
    const i = event.shiftKey ? axis + 2 : axis
    const delta = ['ArrowDown', 'ArrowRight'].includes(event.key) ? 5 : -5
    crop[i] = Math.max(event.shiftKey ? 5 : 0, Math.min(100 - crop[(i + 2) % 4], crop[i] + delta))
    move()
  }
}, { cropped: 'capture' })

const initialDraft = 'Fix this failing test. {{errors}}'
let draft = initialDraft
const variables = {
  errors: 'errors:\ntest expired failed: expected false, got true',
  diff: 'diff:\n-    now <= expiry\n+    now < expiry',
  screenshot: '../orbit.png', file: 'src/session.rs', terminal: '$ cargo test'
}
pane('prompt-builder', 'edit', state => {
  if (state === 'help' || state === 'more') return [
    state === 'help' ? ['ArrowDown', 'More', 'more'] : ['ArrowUp', 'Previous', 'help'],
    ['Escape', 'Back', 'edit']
  ]
  if (state === 'review') return [
    ['Enter', 'Paste in Codex', 'paste'], ['Ctrl+P', 'Send', 'sent'], ['Escape', 'Edit', 'edit']
  ]
  return [
    ['Enter', 'Review', 'review'],
    ['', 'Use capture', () => { draft = 'Explain {{screenshot}}'; return 'review' }],
    ['', 'Use diff', () => { draft = 'Review this patch. {{diff}}'; return 'edit' }],
    ['', 'Use errors', () => { draft = initialDraft; return 'edit' }],
    ['F1', 'Help', 'help']
  ]
}, (lines, state) => {
  if (state === 'help' || state === 'more') return
  if (state === 'sent') lines.at(-2).firstChild.textContent = ' Sent to Codex'
  if (state === 'review' && draft === initialDraft) return
  const content = document.createElement('div')
  content.className = 'sample-draft'
  lines[2].replaceChildren(content)
  if (state === 'review') {
    for (const line of lines.slice(3, -2)) line.replaceChildren()
    content.textContent = draft.replace(/{{(\w+)}}/g, (token, key) => Object.hasOwn(variables, key) ? variables[key] : token)
    return
  }
  const input = document.createElement('textarea')
  input.setAttribute('aria-label', 'Prompt template')
  input.maxLength = 200
  input.value = draft
  const highlight = () => {
    draft = input.value
    content.replaceChildren()
    for (const part of draft.split(/({{\w+}})/)) {
      const span = document.createElement('span')
      if (part.startsWith('{{')) span.className = 'sample-variable'
      span.textContent = part
      content.append(span)
    }
    content.append('▏')
  }
  input.oninput = highlight
  highlight()
  lines[2].append(input)
}, { sent: 'paste' })

let preset = 0
const commands = ['cargo test', 'npm test', 'go test ./...']
const runner = pane('runner', 'failed', state => {
  if (state === 'history') return [['h', 'Output', 'passed']]
  const auto = ['auto', 'passed'].includes(state)
  const failed = ['failed', 'auto', 'edit'].includes(state)
  return [
    ['Enter', state === 'edit' ? 'Run' : 'Run again', failed ? (auto ? 'passed' : 'success') : (auto ? 'auto' : 'failed')],
    ['a', auto ? 'Stop auto-run' : 'Auto-run on save', failed ? (auto ? 'failed' : 'auto') : (auto ? 'success' : 'passed')],
    ['Tab', 'Preset', () => { preset = (preset + 1) % commands.length; return 'edit' }],
    ...(state === 'passed' ? [['h', 'History', 'history']] : [])
  ]
}, lines => {
  for (const line of lines) for (const run of line.children) {
    run.textContent = run.textContent.replace('cargo test', commands[preset])
  }
})

let pattern = '**/*.rs'
const paths = ['Cargo.toml', 'README.md', 'src/main.rs', 'src/session.rs', 'src/tests.rs']
function matches(path) {
  const words = pattern.trim().split(/\s+/).filter(Boolean)
  const match = pattern => {
    // Match the sample's tiny set of paths without building a regex from user input.
    const cache = new Map()
    function test(i, j) {
      const key = i + ':' + j
      if (cache.has(key)) return cache.get(key)
      if (i === pattern.length) return j === path.length
      const deep = pattern.startsWith('**/', i)
      const more = j < path.length
      const result = deep ? test(i+3,j) || (more && test(i,j+1))
        : pattern[i] === '*' ? test(i+1,j) || (more && path[j] !== '/' && test(i,j+1))
        : more && (pattern[i] === path[j] || pattern[i] === '?' && path[j] !== '/') && test(i+1,j+1)
      cache.set(key, result)
      return result
    }
    return test(0,0)
  }
  const include = words.filter(word => !word.startsWith('!'))
  return (!include.length || include.some(match)) && !words.some(word => word.startsWith('!') && match(word.slice(1)))
}
let saved = []
pane('watcher', 'edit', state => {
  if (state === 'edit') return [['Enter', 'Watch', () => { saved = []; return 'watch' }]]
  return [
    ['Enter', 'Edit pattern', 'edit'],
    ...paths.filter(matches).slice(0, 3).map(path => ['', 'Save ' + path, () => {
      saved.unshift(path)
      if (runner.state === 'auto') runner.draw('passed')
      else if (runner.state === 'passed') runner.draw('auto')
      return 'watch'
    }])
  ]
}, (lines, state) => {
  const message = lines[1].firstChild
  function list(files) {
    for (const [i, line] of lines.slice(2, -1).entries()) line.textContent = files[i] ? ' ' + files[i] : ''
  }
  if (state === 'watch') {
    lines[0].firstChild.textContent = ' ' + (pattern || 'All files')
    if (saved.length) message.textContent = ' Watching · 1 changed'
    list(saved)
    return
  }
  const glob = document.createElement('input')
  glob.setAttribute('aria-label', 'File pattern')
  glob.maxLength = 32
  glob.value = pattern
  glob.placeholder = 'All files'
  glob.oninput = () => {
    pattern = glob.value
    const files = paths.filter(matches)
    message.textContent = ' ' + files.length + ' matches'
    list(files)
  }
  lines[0].replaceChildren(glob)
  glob.oninput()
})

// The browser can follow a chapter fragment before the grids have their heights.
const target = document.querySelector('main :target')
if (target) {
  requestAnimationFrame(() => requestAnimationFrame(() => {
    if (target.matches(':target')) target.scrollIntoView()
  }))
}

const remoteSteps = {
  online: [['Enter', 'Expand work', 'tabs'], ['n', 'Add a remote', 'add']],
  add: [['Escape', 'Cancel', 'online']],
  tabs: [['Enter', 'Browse Tab 1', 'panes'], ['Escape', 'Collapse session', 'online']],
  panes: [['ArrowDown', 'Select server logs', 'logs'], ['ArrowUp', 'Select Tab 1', 'tabs']],
  logs: [['Enter', 'Import server logs', 'linked'], ['ArrowUp', 'Previous pane', 'panes']],
  linked: [['e', 'Try Orbit in mint', 'edit'], ['', 'Restart example', 'online']],
  edit: [['Enter', 'Save name and color', 'named'], ['Escape', 'Cancel', 'linked']],
  named: [['', 'Restart example', 'online']]
}
pane('remotes', 'online', state => remoteSteps[state], (lines, state, draw) => {
  // The picker centers its tree and adds a wordmark in taller panes.
  const row = label => lines.find(line => line.textContent.includes(label))
  if (state === 'online') {
    clickable(row('work'), () => draw('tabs'))
    clickable(row('Add remote'), () => draw('add'))
  }
  if (['tabs', 'panes', 'logs'].includes(state)) {
    clickable(row('work'), () => draw('online'))
    clickable(row('Tab 1'), () => draw('tabs'))
    clickable(row('npm run dev'), () => draw('panes'))
    clickable(row('server logs'), () => draw(state === 'logs' ? 'linked' : 'logs'))
  }
})
