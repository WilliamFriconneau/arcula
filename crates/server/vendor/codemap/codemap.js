// SPDX-License-Identifier: AGPL-3.0-only
// The page of the code map: search, functions, callers, source and map.
// Code is only ever written as text nodes, never as markup.
import {sourceTree, visibleTree, levelForZoom, autoNodes, autoLinks, displayLinks, tileBranches} from "./hierarchy.js"

const app = document.getElementById("cm-app")
const T = JSON.parse(app.dataset.labels)
const root = app.closest(".cm")
const fill = (label, values) => label.replace(/\{(\w+)\}/g, (_, key) => values[key])
const counted = (n, one, many) => fill(n === 1 ? T[one] : T[many], {count:n})
const narrow = matchMedia("(max-width: 899px)")

function el(tag, attributes = {}, ...children) {
  const node = document.createElement(tag)
  for (const [key, value] of Object.entries(attributes)) {
    if (key === "onclick") node.addEventListener("click", value)
    else if (value !== false && value != null) node.setAttribute(key, value === true ? "" : value)
  }
  node.append(...children.flat().filter(c => c != null && c !== false))
  return node
}
const SVG = "http://www.w3.org/2000/svg"
function svg(tag, attributes = {}, ...children) {
  const node = document.createElementNS(SVG, tag)
  for (const [key, value] of Object.entries(attributes)) node.setAttribute(key, value)
  node.append(...children)
  return node
}

const fold = text => text.normalize("NFD").replace(/\p{M}/gu, "").toLowerCase()
const bare = symbol => symbol.replace(/ \(line \d+\)$/, "")
const basename = file => file.slice(file.lastIndexOf("/") + 1)

let data, tree, functions, state = {file:"", symbol:"", map:false}, query = "", opened = new Set()
let mapView

function parseHash() {
  const params = new URLSearchParams(location.hash.slice(1))
  const file = params.get("f") || ""
  state = {file: Object.hasOwn(data.files, file) ? file : "", symbol: params.get("s") || "", map: params.has("map")}
  if (!state.file || !data.blocks[state.file].some(b => b[0] === state.symbol)) state.symbol = ""
}
function address(file, symbol, map) {
  const params = new URLSearchParams()
  if (file) params.set("f", file)
  if (symbol) params.set("s", symbol)
  if (map) params.set("map", "1")
  const text = params.toString()
  return text ? "#" + text : location.pathname + location.search
}
function go(file, symbol, map = false) {
  history.pushState({inside:true}, "", address(file, symbol, map))
  parseHash()
  render()
}

function block(file, symbol) { return data.blocks[file].find(b => b[0] === symbol) }

// The first line of the caller that names what it calls.
function callLine(file, from, to) {
  const lines = data.lines(file)
  const found = from && block(file, from)
  const name = bare(to).split(".").pop().replace(/[^\p{L}\p{N}_$]/gu, "").replace(/\$/g, "\\$&")
  if (!name) return 0
  const word = new RegExp("(^|[^\\p{L}\\p{N}_$])" + name + "($|[^\\p{L}\\p{N}_$])", "u")
  const first = found ? found[1] : 1, last = found ? found[2] : lines.length
  for (let n = first; n <= last; n++) {
    if (word.test(lines[n - 1] || "") && !(found && n === found[1])) return n
  }
  return 0
}

function relations(file, symbol) {
  const callers = [], callees = []
  for (const [origin, from, dest, to, relation, confidence] of data.edges) {
    if (relation !== "calls" && relation !== "uses") continue
    const inferred = confidence === "INFERRED"
    if (dest === file && to === symbol) callers.push({file:origin, symbol:from, relation, inferred, line:callLine(origin, from, to)})
    if (origin === file && from === symbol && to) callees.push({file:dest, symbol:to, relation, inferred, line:callLine(origin, from, to)})
  }
  const order = (a, b) => a.inferred - b.inferred || a.file.localeCompare(b.file) || a.line - b.line
  return {callers: callers.sort(order), callees: callees.sort(order)}
}

/* Lists ------------------------------------------------------------------ */

function item(title, detail, current, onclick, inferred) {
  return el("li", {}, el("button", {type:"button", class:"cm-item", "aria-current": current && "true", onclick},
    el("span", {class:"cm-name"}, title), el("span", {class:"cm-detail"}, detail),
    inferred && el("span", {class:"cm-badge"}, T.inferred)))
}

function searchResults(list) {
  const needle = fold(query.trim())
  const files = Object.keys(data.files).filter(f => fold(f).includes(needle))
  const found = functions.filter(f => f.key.includes(needle))
    .sort((a, b) => b.key.startsWith(needle) - a.key.startsWith(needle) || a.key.localeCompare(b.key))
  if (!found.length && !files.length) return list.replaceChildren(el("p", {class:"cm-muted"}, T.noResult))
  const shownFiles = files.slice(0, 20)
  list.replaceChildren(
    el("p", {class:"cm-muted"}, counted(found.length, "fn", "fns") + " · " + counted(files.length, "file", "files")),
    el("ul", {},
      found.slice(0, 60).map(f => item(bare(f.symbol), f.file + " · l. " + f.line,
        f.file === state.file && f.symbol === state.symbol, () => go(f.file, f.symbol))),
      shownFiles.map(file => item(basename(file), file, file === state.file && !state.symbol, () => go(file, "")))),
    ...(found.length > 60 || files.length > 20 ? [el("p", {class:"cm-muted"}, T.more)] : []))
}

function fileTree(list) {
  function branch(node) {
    if (node.kind === "file") {
      const n = data.blocks[node.file].length
      return item(node.name, counted(n, "fn", "fns"), node.file === state.file, () => go(node.file, ""))
    }
    const open = opened.has(node.id) || (state.file && state.file.startsWith(node.id.replace(/^(group|folder):\/?/, "") + "/"))
    const holder = el("ul", {})
    const fillBranch = () => { if (!holder.childElementCount) holder.append(...node.children.map(branch)) }
    const details = el("details", {open: !!open}, el("summary", {},
      el("span", {class:"cm-name"}, node.name === "Root files" ? T.root : node.name),
      el("span", {class:"cm-detail"}, counted(node.count, "file", "files"))), holder)
    if (open) fillBranch()
    details.addEventListener("toggle", () => {
      if (details.open) { opened.add(node.id); fillBranch() } else opened.delete(node.id)
    })
    return el("li", {}, details)
  }
  list.replaceChildren(el("ul", {class:"cm-tree"}, tree.roots.map(branch)))
}

function renderList(list) {
  if (query.trim()) searchResults(list)
  else fileTree(list)
}

/* Source ------------------------------------------------------------------ */

const KEYWORDS = new Set(("as async await break case catch class const continue def default defer do elif else enum export " +
  "extends extension false final finally fn for from func function go guard if impl implements import in init interface is let " +
  "loop match mod move mut new nil none null override package private protected protocol pub public raise ref return self " +
  "static struct super switch this throw throws trait true try type use var void where while with yield " +
  "False None True and not or pass lambda").split(" "))

function highlighted(line, python) {
  const out = []
  const pattern = python
    ? /(#.*$)|("(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*')|([\p{L}_][\p{L}\p{N}_]*)|(\d[\d_.]*)/gu
    : /(\/\/.*$|^\s*\/?\*.*$)|("(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])'|`(?:\\.|[^`\\])*`)|([\p{L}_][\p{L}\p{N}_]*)|(\d[\d_.]*)/gu
  let last = 0
  for (const match of line.matchAll(pattern)) {
    const [text, comment, string, word, number] = match
    const kind = comment ? "c" : string ? "s" : number ? "n" : word && KEYWORDS.has(word) ? "k" : ""
    if (!kind) continue
    if (match.index > last) out.push(line.slice(last, match.index))
    out.push(el("span", {class:"cm-" + kind}, text))
    last = match.index + text.length
  }
  out.push(line.slice(last))
  return out
}

function source(file, symbol, focus) {
  const lines = data.lines(file)
  const found = symbol && block(file, symbol)
  const python = file.endsWith(".py")
  const code = el("ol", {class:"cm-code", tabindex:"0"}, lines.map((line, i) => {
    const n = i + 1
    const marked = found && n >= found[1] && n <= found[2]
    return el("li", {class: found && n === found[1] ? "cm-def" : marked ? "cm-in" : null, "data-n": n},
      el("code", {}, highlighted(line, python)))
  }))
  code.style.setProperty("--digits", String(lines.length).length)
  const panel = el("section", {class:"cm-source", "aria-label": T.code}, el("h3", {}, file), code)
  const line = focus || (found && found[1])
  if (line) requestAnimationFrame(() => {
    const target = code.children[line - 1]
    if (target) code.scrollTop = target.offsetTop - code.offsetTop - code.clientHeight / 4
  })
  return panel
}

/* Function or file card --------------------------------------------------- */

function relationList(title, rows, empty) {
  return [el("h3", {}, title + " · " + rows.length),
    rows.length ? el("ul", {class:"cm-links"}, rows.map(r => item(
      r.symbol ? bare(r.symbol) : basename(r.file) + " (" + T.topLevel + ")",
      r.file + (r.line ? " · " + (r.relation === "uses" ? T.use : T.call) + ", l. " + r.line : ""),
      false, () => go(r.file, r.symbol), r.inferred)))
    : el("p", {class:"cm-muted"}, empty)]
}

function fileLinks(file, outward) {
  const found = new Map()
  for (const [origin, , dest, , , confidence] of data.edges) {
    const [here, there] = outward ? [origin, dest] : [dest, origin]
    if (here !== file || there === file) continue
    found.set(there, (found.get(there) ?? true) && confidence === "INFERRED")
  }
  return [...found].sort().map(([other, inferred]) => item(basename(other), other, false, () => go(other, ""), inferred))
}

function card() {
  const {file, symbol} = state
  const out = el("section", {class:"cm-card"})
  let uses = false
  if (symbol) {
    const [, start, end, doc] = block(file, symbol)
    const {callers, callees} = relations(file, symbol)
    uses = [...callers, ...callees].some(r => r.inferred)
    out.append(el("h2", {}, bare(symbol)),
      el("p", {class:"cm-muted"}, file + " · " + fill(T.lines, {from:start, to:end})),
      ...(doc ? [el("p", {class:"cm-doc"}, doc)] : []),
      ...relationList(T.callers, callers, T.nobody),
      ...relationList(T.callees, callees, T.nothing))
  } else {
    const used = fileLinks(file, false), using = fileLinks(file, true)
    uses = data.edges.some(([a, , b, , , c]) => c === "INFERRED" && a !== b && (a === file || b === file))
    out.append(el("h2", {}, basename(file)), el("p", {class:"cm-muted"}, file))
    if (data.errors[file]) out.append(el("p", {class:"cm-muted"}, counted(1, "syntaxOne", "syntax")))
    const list = data.blocks[file]
    out.append(el("h3", {}, T.contains + " · " + list.length), list.length
      ? el("ul", {class:"cm-links"}, list.map(([name, start]) => item(bare(name), "l. " + start, false, () => go(file, name))))
      : el("p", {class:"cm-muted"}, T.nothing))
    for (const [title, rows] of [[T.usedBy, used], [T.uses, using]]) {
      if (rows.length) out.append(el("h3", {}, title + " · " + rows.length), el("ul", {class:"cm-links"}, rows))
    }
  }
  if (uses) out.append(el("p", {class:"cm-note"}, T.inferredNote))
  return out
}

/* Map --------------------------------------------------------------------- */

// Split a name in lines that fit a width, at separators first.
const scaleOfText = () => parseFloat(getComputedStyle(document.documentElement).fontSize) / 16

function wrap(text, width, max) {
  const room = Math.max(1, Math.floor(width / (6.8 * scaleOfText())))
  if (text.length <= room + 3) return [text]
  // Never cut a word: a name is split between its parts, and may spill a little.
  const lines = [""]
  // Never a line break before the dot of an extension: a name then ".swift" alone reads badly.
  for (const part of text.split(/(?<=[_\-+ /])|(?<=[a-z])(?=[A-Z])/)) {
    if (lines.at(-1).length + part.length > room && lines.at(-1)) lines.push("")
    lines[lines.length - 1] += part
  }
  return lines.length <= max && lines.every(l => l.length <= room + 3) ? lines : null
}

// A whole name in a narrow place: a long part is cut with a hyphen, at least three
// letters on each side. Better a broken name than a shortened one.
function broken(name, width, max) {
  const room = Math.floor(width / (6.8 * scaleOfText()))
  if (room < 6) return null
  const lines = [""]
  for (let part of name.split(/(?<=[_\-+ /])|(?<=[a-z])(?=[A-Z])|(?=\.)/)) {
    while (part) {
      const free = room - lines.at(-1).length
      if (part.length <= free) { lines[lines.length - 1] += part; break }
      if (lines.at(-1) && (part.length <= room || free < 4)) { lines.push(""); continue }
      const take = Math.min(free - 1, part.length - 3)
      if (take < 3) return null
      lines[lines.length - 1] += part.slice(0, take) + "-"
      lines.push("")
      part = part.slice(take)
    }
  }
  return lines.length <= max ? lines : null
}

// The ways to write a name in a width: whole, on up to `max` lines, then shortened,
// keeping at least `least` characters: fewer no longer say which name it is.
const LEAST = 8
function* spellings(name, width, max, least = LEAST) {
  const whole = wrap(name, width, max)
  if (whole) yield whole
  for (let n = name.length - 1; n >= least; n--) yield [name.slice(0, n) + "…"]
}

// The frame a name takes, centred on x, starting at the top y.
function frameOf(x, y, lines) {
  const k = scaleOfText()
  const width = Math.max(...lines.map(l => l.length)) * 6.8 * k + 10
  return {x:x - width / 2, y, width, height:(lines.length * 14 + 2) * k}
}

function label(x, y, lines, cls) {
  const k = scaleOfText(), box = frameOf(x, y, lines)
  const group = svg("g", {class:"cm-label " + cls})
  group.append(svg("rect", {...box, rx:7}))
  lines.forEach((line, i) => {
    const node = svg("text", {x, y:y + (12 + i * 14) * k, "text-anchor":"middle"})
    node.textContent = line
    group.append(node)
  })
  return group
}

function createMap(holder, mini, partial) {
  const surface = svg("svg", {class:"cm-svg", role:"group", "aria-label":T.map})
  const area = el("div", {class:"cm-draw"})
  area.append(surface)
  holder.append(area)
  let zoom = 1, panX = 0, panY = 0, frame = 0
  const overrides = new Map()
  const reveal = file => {
    for (let node = tree.nodes.get(file)?.parent; node; node = node.parent) overrides.set(node.id, true)
  }
  if (state.file) reveal(state.file)
  let aim = !mini && state.file ? 2 : 0
  let follow = aim > 0
  // A share of the usual number of elements, lowered while some cannot be named.
  let room = 1
  // A collapsed folder keeps a readable share of the map beside an opened one.
  const widen = (view, least) => {
    view.weight = Math.max(view.weight, least)
    view.children.forEach(child => widen(child, least))
  }

  function draw() {
    frame = 0
    const width = area.clientWidth, height = area.clientHeight
    if (!width || !height) return
    surface.setAttribute("viewBox", `0 0 ${width} ${height}`)
    const level = mini ? 3 : levelForZoom(zoom * .8)
    const target = Math.ceil((mini ? 14 : autoNodes(width, height, zoom)) * room)
    const shown = visibleTree(tree, level, overrides, data.edges, target)
    const all = shown.roots.reduce((sum, view) => sum + view.weight, 0)
    shown.roots.forEach(view => widen(view, all / 40))
    const boxes = [], places = new Map(), titles = []
    function place(view, x, y, w, h) {
      if (view.open && view.children.length) {
        const title = !view.item.file || view.item.kind === "file" ? 22 : 0
        boxes.push({view, x:x + 3, y:y + 3, w:w - 6, h:h - 6})
        if (w > 50 && h > 34) titles.push({view, x:x + w / 2, y:y + 14, w:w - 12})
        tileBranches(view.children, x + 6, y + title, w - 12, h - title - 6, place)
      } else places.set(view.item.id, {view, x:x + w / 2, y:y + h / 2, w, h})
    }
    const pad = 4
    tileBranches(shown.roots, pad * zoom + panX, pad * zoom + panY, (width - 2 * pad) * zoom, (height - 2 * pad) * zoom, place)

    const selected = state.file && shown.endpoint(state.file, state.symbol)?.item.id
    // Opening the map on a selection: come close enough to read the names around it.
    // Two passes: come closer, then centre, since a closer view opens more of the tree.
    const found = aim && places.get(selected)
    if (!found) aim = 0
    else if (aim === 2) {
      aim = 1
      const factor = Math.min(3, Math.max(96 / found.w, 64 / found.h))
      if (factor > 1) {
        zoom = factor
        return draw()
      }
    } else aim = 1
    if (follow && zoom > 1 && places.has(selected)) {
      const {x, y} = places.get(selected)
      if (Math.abs(width / 2 - x) > 1 || Math.abs(height / 2 - y) > 1) {
        panX += width / 2 - x
        panY += height / 2 - y
        aim = 0
        return draw()
      }
    }
    aim = 0
    const layers = {boxes:svg("g"), links:svg("g", {class:"cm-wires"}), nodes:svg("g"), labels:svg("g")}
    const openable = (node, view) => {
      node.setAttribute("tabindex", "0")
      node.setAttribute("role", "button")
      const act = () => {
        const it = view.item
        if (it.kind === "symbol") go(it.file, it.symbol, true)
        else if (it.kind === "file" && !view.open) go(it.file, "", true)
        else { follow = false; room = 1; overrides.set(it.id, !view.open); schedule() }
      }
      node.addEventListener("click", () => { if (!moved) act() })
      node.addEventListener("keydown", event => {
        if (event.key === "Enter" || event.key === " ") { event.preventDefault(); act() }
      })
    }
    for (const {view, x, y, w, h} of boxes) {
      if (w < 2 || h < 2) continue
      layers.boxes.append(svg("rect", {class:"cm-box cm-" + view.item.kind, x, y, width:w, height:h, rx:10}))
    }
    const near = new Set([selected])
    const links = displayLinks([...shown.pairs.values()], mini ? "focus" : autoLinks(Object.keys(data.files).length), shown.visible.get(selected))
    const extra = selected ? displayLinks([...shown.pairs.values()], "focus", shown.visible.get(selected)) : []
    const wires = [...new Set([...links, ...extra])]
      .filter(link => places.has(link.source.item.id) && places.has(link.target.item.id))
    for (const link of wires) {
      const from = link.source.item.id, to = link.target.item.id
      if (from === selected || to === selected) { near.add(from); near.add(to) }
    }
    // Where the other ends of a node's links are: its name goes on the free side.
    const pull = new Map()
    for (const link of wires) {
      const a = places.get(link.source.item.id), b = places.get(link.target.item.id)
      pull.set(link.source.item.id, (pull.get(link.source.item.id) || 0) + Math.sign(b.y - a.y))
      pull.set(link.target.item.id, (pull.get(link.target.item.id) || 0) + Math.sign(a.y - b.y))
    }
    const k = scaleOfText()
    const taken = []
    const hit = (a, b) => a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.y + b.height && b.y < a.y + a.height
    const overlaps = box => taken.some(o => hit(box, o))
    // A name stays inside its frame and inside the drawing, and covers no other name
    // nor its own dot.
    const nameBox = (item, lines, top, centre = item.x + item.w / 2, dot) => {
      const f = frameOf(0, 0, lines)
      const lo = Math.max(item.y, 0) + 1, hi = Math.min(item.y + item.h, height) - f.height - 1
      const left = Math.max(item.x, 0), right = Math.min(item.x + item.w, width)
      if (f.width > item.w + 2 || lo > hi || right - left < f.width) return null
      const x = Math.min(Math.max(centre, left + f.width / 2), right - f.width / 2)
      const box = {x:x - f.width / 2, y:Math.min(Math.max(top, lo), hi), width:f.width, height:f.height}
      return overlaps(box) || dot && hit(box, dot) ? null : box
    }
    // The first way of writing a name that finds a free place.
    const fit = (spelled, item, tries, centre, dotAt) => {
      for (const lines of spelled) {
        for (const [dotY, top] of tries(lines, item)) {
          const dot = dotAt?.(dotY)
          if (dot === null) continue
          const at = nameBox(item, lines, top, centre, dot)
          if (at) return {at, lines, dotY, dot}
        }
      }
      return null
    }
    // Folder names: on the strip the layout keeps at the top of their frame.
    for (const {view, x, y, w} of titles) {
      const name = view.item.name === "Root files" ? T.root : view.item.name
      const strip = {x:x - w / 2, y:y - 11, w, h:22}
      const found = fit(spellings(name, w, 1), strip, () => [[0, strip.y + 4]])
      if (!found) continue
      const {at, lines} = found
      taken.push(at)
      const node = label(at.x + at.width / 2, at.y, lines, "cm-title")
      if (!mini) openable(node, view)
      layers.labels.append(node)
    }
    // The chosen file first, then its neighbours, then the largest.
    const rank = p => (p.view.item.id === selected ? 2 : near.has(p.view.item.id) ? 1 : 0)
    const drawn = new Map()
    let unnamed = 0, omitted = 0
    for (const {view, x, y, w, h} of [...places.values()].sort((a, b) => rank(b) - rank(a) || b.w * b.h - a.w * a.h)) {
      const it = view.item
      if (mini && !near.has(it.id)) continue
      const item = {x:x - w / 2, y:y - h / 2, w, h}
      const radius = Math.max(3, Math.min(it.kind === "symbol" ? 6 : 14, w / 5, h / 6))
      const name = it.name === "Root files" ? T.root : it.name
      let cy = Math.min(Math.max(y - 8, item.y + radius + 1), item.y + h - radius - 1)
      const half = it.file ? radius : radius * 1.5
      // On the small map a dot covers no name and no other dot.
      const dotAt = at => {
        const box = {x:x - half, y:at - radius, width:half * 2, height:radius * 2}
        return mini && overlaps(box) ? null : box
      }
      // Below the dot or above it, else below a dot moved up to make room.
      const tries = (lines, area) => {
        const tall = (lines.length * 14 + 2) * k
        const at = [[cy, cy + radius + 2], [cy, cy - radius - 2 - tall]]
        const raised = Math.min(area.y + area.h, height) - tall - radius - 4
        if (raised < cy && raised - radius >= Math.max(area.y, 0) + 1) at.push([raised, raised + radius + 2])
        return at
      }
      // Whole in its own frame, else whole with the free room of its parent folder, else
      // shortened. A dot outside the drawing lends nothing.
      const seen = x > 0 && x < width && cy > 0 && cy < height
      const home = boxes.find(box => box.view.item === it.parent) || {x:0, y:0, w:width, h:height}
      // Whole on one or two lines, then narrower on up to three, before any shortening.
      const whole = [wrap(name, 110 * k, 2), wrap(name, 64 * k, 3)].filter(Boolean)
      const page = {x:0, y:0, w:width, h:height}
      const own = spelled => fit(spelled, item, tries, undefined, dotAt)
      const lent = (spelled, area = home) => seen && fit(spelled, area, tries, x, dotAt)
      // The small map only draws a dot with its whole name, both clear of the others.
      const found = mini ? lent(whole) || lent(whole, page)
        : own([wrap(name, w - 6, 3)].filter(Boolean))
          || lent(whole)
          || own([broken(name, w - 6, 3)].filter(Boolean))
          || lent([broken(name, Math.min(64 * k, home.w - 10), 3)].filter(Boolean))
          || own(spellings(name, w - 6, 3))
          || lent(spellings(name, 110 * k, 1))
          // Last resort, rather than a dot without a name.
          || (seen && own(spellings(name, w - 6, 3, 2)))
          || lent(spellings(name, 110 * k, 1, 2))
      // The small map of a card says what it leaves out.
      if (mini && !found) { omitted++; if (seen) unnamed++; continue }
      if (found) cy = found.dotY
      if (mini) taken.push(found.dot)
      drawn.set(it.id, {x, y:cy})
      const node = svg("g", {class:"cm-node cm-" + it.kind + (it.id === selected ? " cm-selected" : "") +
        (selected && !near.has(it.id) ? " cm-dim" : "")})
      const hint = svg("title")
      hint.textContent = it.file ? it.file + (it.symbol ? " · " + bare(it.symbol) : "") : name + " · " + counted(it.count, "file", "files")
      node.append(hint, svg("rect", {class:"cm-hit", x:x - w / 2, y:y - h / 2, width:Math.max(0, w), height:Math.max(0, h)}),
        it.file ? svg("circle", {cx:x, cy, r:radius})
                : svg("rect", {class:"cm-folderdot", x:x - radius * 1.5, y:cy - radius, width:radius * 3, height:radius * 2, rx:4}))
      if (!mini) openable(node, view)
      layers.nodes.append(node)
      if (!found) {
        if (seen) unnamed++
        continue
      }
      const {at, lines} = found
      taken.push(at)
      layers.labels.append(label(at.x + at.width / 2, at.y, lines, it.id === selected ? "cm-selected" : ""))
    }
    for (const link of wires) {
      const a = drawn.get(link.source.item.id), b = drawn.get(link.target.item.id)
      if (!a || !b) continue
      const lit = link.source.item.id === selected || link.target.item.id === selected
      const bend = .12
      layers.links.append(svg("path", {
        class:(link.confirmed ? "" : "cm-guess ") + (lit ? "cm-lit" : selected ? "cm-dim" : ""),
        d:`M${a.x} ${a.y} Q${(a.x + b.x) / 2 - (b.y - a.y) * bend} ${(a.y + b.y) / 2 + (b.x - a.x) * bend} ${b.x} ${b.y}`}))
    }
    // Too crowded to name everything: keep more folders closed, and draw again.
    if (unnamed && room > .04) { room *= .7; return draw() }
    if (mini && partial) {
      partial.hidden = !omitted
      partial.textContent = omitted ? counted(omitted, "partialOne", "partialMany") : ""
    }
    // The dashed key only when a dashed link is on the drawing.
    if (!mini) legend.querySelector(".cm-dashed").hidden = !wires.some(link => !link.confirmed)
    // The links of a function that the map only shows as its file: say it.
    if (!mini) {
      const end = selected && state.symbol && shown.endpoint(state.file, state.symbol).item
      scope.hidden = !end || end.kind === "symbol"
      scope.textContent = scope.hidden ? "" : fill(T.wholeFile, {name:basename(state.file)})
    }
    surface.replaceChildren(layers.boxes, layers.links, layers.nodes, layers.labels)
  }
  const schedule = () => { frame ||= requestAnimationFrame(draw) }

  let moved = false
  if (!mini) {
    const scale = (factor, x = area.clientWidth / 2, y = area.clientHeight / 2) => {
      follow = false
      const next = Math.min(12, Math.max(1, zoom * factor))
      panX = x - (x - panX) * next / zoom
      panY = y - (y - panY) * next / zoom
      zoom = next
      room = 1
      if (zoom === 1) panX = panY = 0
      schedule()
    }
    const pointers = new Map()
    let spread = 0
    const local = event => {
      const bounds = surface.getBoundingClientRect()
      return [event.clientX - bounds.left, event.clientY - bounds.top]
    }
    surface.addEventListener("wheel", event => {
      event.preventDefault()
      scale(Math.exp(-event.deltaY * .0015), ...local(event))
    }, {passive:false})
    surface.addEventListener("pointerdown", event => {
      if (!pointers.size) moved = false
      pointers.set(event.pointerId, local(event))
      spread = 0
    })
    surface.addEventListener("pointermove", event => {
      const before = pointers.get(event.pointerId)
      if (!before) return
      const now = local(event)
      if (!moved && Math.hypot(now[0] - before[0], now[1] - before[1]) < 5) return
      if (!moved) surface.setPointerCapture?.(event.pointerId)
      moved = true
      follow = false
      pointers.set(event.pointerId, now)
      if (pointers.size === 1) {
        panX += now[0] - before[0]
        panY += now[1] - before[1]
        schedule()
      } else {
        const [a, b] = [...pointers.values()]
        const distance = Math.hypot(a[0] - b[0], a[1] - b[1])
        if (spread) scale(distance / spread, (a[0] + b[0]) / 2, (a[1] + b[1]) / 2)
        spread = distance
      }
    })
    for (const type of ["pointerup", "pointercancel", "pointerleave"]) {
      surface.addEventListener(type, event => { pointers.delete(event.pointerId); spread = 0 })
    }
    const button = (text, name, onclick) => el("button", {type:"button", class:"secondary small", "aria-label":name, title:name, onclick}, text)
    holder.append(el("div", {class:"cm-zoom"},
      button("+", T.zoomIn, () => scale(1.4)), button("−", T.zoomOut, () => scale(1 / 1.4)),
      button(T.fit, T.fit, () => { zoom = 1; panX = panY = 0; follow = false; overrides.clear(); room = 1; schedule() })))
  }
  const observer = new ResizeObserver(schedule)
  observer.observe(area)
  return {draw:schedule, reveal, stop:() => observer.disconnect()}
}

/* Page -------------------------------------------------------------------- */

let left, list, search, center, right, legend, scope

function render() {
  mapView?.stop()
  mapView = null
  const phone = narrow.matches
  const chosen = !!state.file
  scope.hidden = true
  app.className = "cm-app" + (chosen ? " cm-chosen" : "") + (state.map ? " cm-onmap" : "")
  renderList(list)
  center.replaceChildren()
  right.replaceChildren()
  const showMap = phone ? state.map : state.map || !chosen
  const back = text => el("button", {type:"button", class:"cm-back", onclick:() => {
    if (history.state?.inside) history.back()
    else { history.replaceState(null, "", address("", "", false)); parseHash(); render() }
  }}, "‹ " + text)

  if (showMap) {
    const holder = el("div", {class:"cm-map"})
    if (phone || chosen) center.append(back(chosen ? bare(state.symbol) || basename(state.file) : T.results))
    center.append(holder, legend, scope)
    mapView = createMap(holder, false)
    mapView.draw()
    if (!phone) {
      if (chosen) right.append(card())
      else right.append(el("div", {class:"cm-placeholder"}, el("h2", {}, T.choose), el("p", {}, T.chooseHint)))
    }
  } else if (chosen) {
    if (phone) {
      center.append(back(T.results), card(), source(state.file, state.symbol),
        el("button", {type:"button", class:"secondary", onclick:() => go(state.file, state.symbol, true)}, T.seeMap))
    } else {
      const holder = el("div", {class:"cm-mini"})
      const partial = el("p", {class:"cm-note cm-partial", hidden:""})
      const panel = card()
      panel.append(el("h3", {}, T.onMap), holder, partial,
        el("button", {type:"button", class:"secondary small", onclick:() => go(state.file, state.symbol, true)}, T.seeMap))
      center.append(panel)
      right.append(source(state.file, state.symbol))
      mapView = createMap(holder, true, partial)
      mapView.draw()
    }
  } else if (phone) {
    center.append(el("button", {type:"button", class:"secondary", onclick:() => go("", "", true)}, T.seeMap))
  }
}

function start(snapshot) {
  data = snapshot
  const cache = new Map()
  data.lines = file => {
    if (!cache.has(file)) cache.set(file, data.files[file].split("\n"))
    return cache.get(file)
  }
  tree = sourceTree(data)
  functions = []
  for (const [file, blocks] of Object.entries(data.blocks)) {
    for (const [symbol, line] of blocks) functions.push({file, symbol, line, key:fold(bare(symbol))})
  }
  search = el("input", {type:"search", placeholder:T.search, "aria-label":T.search, autocomplete:"off", spellcheck:"false"})
  list = el("div", {class:"cm-list"})
  search.addEventListener("input", () => { query = search.value; renderList(list) })
  left = el("aside", {class:"cm-left"}, search, list)
  center = el("div", {class:"cm-center"})
  right = el("div", {class:"cm-right"})
  legend = el("p", {class:"cm-legend"}, el("span", {class:"cm-solid"}, T.read), el("span", {class:"cm-dashed"}, T.inferred))
  scope = el("p", {class:"cm-note"})
  const unreadable = Object.keys(data.errors).length
  app.replaceChildren(left, center, right)
  if (unreadable) app.before(el("div", {class:"cm-notice"}, el("span", {}, counted(unreadable, "syntaxOne", "syntax"))))
  parseHash()
  render()
  addEventListener("popstate", () => { parseHash(); render() })
  narrow.addEventListener("change", render)
  root.dataset.ready = "1"
}

const status = app.querySelector(".cm-status")
const worker = new Worker(new URL("./worker.js", import.meta.url), {type:"module"})
const failed = text => { status.textContent = text; status.classList.add("cm-failed"); worker.terminate() }
worker.onerror = () => failed(T.failed)
worker.onmessage = ({data:message}) => {
  if (message.progress) status.textContent = fill(T.reading, {done:message.progress[0], total:message.progress[1]})
  else if (message.stale) failed(T.stale)
  else if (message.error) failed(T.failed + " " + message.error)
  else { worker.terminate(); start(message.snapshot) }
}
worker.postMessage({url:new URL(app.dataset.source, location.href).href})
