"use strict"

// File paths and qualified symbol names are stable across edits that move lines.
export function sourceTree(data) {
  const nodes = new Map()
  const roots = []
  function register(id, name, kind, parent, file = "", symbol = "") {
    if (nodes.has(id)) return nodes.get(id)
    const item = {id, name, kind, parent, file, symbol, children: [], count: 0,
                  layer: parent ? parent.layer : name}
    nodes.set(id, item)
    if (parent) parent.children.push(item)
    else roots.push(item)
    return item
  }

  for (const file of Object.keys(data.files).sort()) {
    const [layer, base] = data.groups[file]
    const path = (base ? file.slice(base.length + 1) : file).split("/")
    const basename = path.pop()
    let parent = register("group:" + base, layer, "owner", null)
    let prefix = "folder:" + base
    for (const part of path) {
      prefix += "/" + part
      parent = register(prefix, part, "folder", parent)
    }
    const module = register(file, basename, "file", parent, file)
    for (let ancestor = module; ancestor; ancestor = ancestor.parent) ancestor.count++
    for (const [symbol] of data.blocks[file]) {
      const segments = symbol.split(".")
      const name = segments.pop()
      const container = segments.length ? nodes.get(file + "#" + segments.join(".")) || module : module
      register(file + "#" + symbol, name, "symbol", container, file, symbol)
    }
  }
  return {nodes, roots}
}

export function levelForZoom(zoom) {
  if (zoom < .64) return 1
  if (zoom < .9) return 2
  if (zoom < 1.65) return 3
  if (zoom < 2.65) return 4
  return 5
}

// Scale in steps to avoid rearranging branches on every wheel tick.
export function autoNodes(width,height,zoom) {
  const capacity=25*Math.max(1,Math.round(width*height/500000))
  return capacity*2**Math.floor(Math.log2(Math.max(1,zoom*zoom)))
}

export function autoLinks(files) {
  return files>250 ? 50 : 100
}

// Spend the available space on whole branches, breadth first. A manual
// expansion takes priority even if its children exceed the target.
function expandedBranches(roots,level,overrides,target) {
  const expanded = new Set()
  const queue = []
  let count = roots.length
  function enqueue(item) {
    if (overrides.get(item.id)===true && item.children.length) {
      expanded.add(item.id)
      count += item.children.length-1
      item.children.forEach(enqueue)
    } else if (!overrides.has(item.id) && item.children.length) queue.push(item)
  }
  roots.forEach(enqueue)
  for (const item of queue) {
    const depth = item.kind==="owner" ? 2 : item.kind==="folder" ? 3 : item.kind==="file" ? 4 : 5
    const extra = item.children.length-1
    if (level<depth || count+extra>target) continue
    expanded.add(item.id)
    count += extra
    item.children.forEach(enqueue)
  }
  return expanded
}

export function displayLinks(pairs,limit,focus) {
  if (limit==="focus") return pairs.filter(edge=>edge.source===focus || edge.target===focus)
  if (limit===0) return []
  if (pairs.length<=limit) return pairs
  return [...pairs].sort((a,b)=>b.total-a.total).slice(0,limit)
}

export function visibleTree(tree, level, overrides, edges, target) {
  const visible = new Map()
  const leaves = []
  const expanded = expandedBranches(tree.roots,level,overrides,target)
  function visit(item) {
    const open = expanded.has(item.id)
    const view = {item, open, children: [], weight: 1}
    visible.set(item.id, view)
    if (open) {
      view.children = item.children.map(visit)
      view.weight = view.children.reduce((sum, child) => sum + child.weight, 0) + .48
    } else {
      if (!item.file) view.weight = 1 + Math.log2(item.count)/2
      leaves.push(view)
    }
    return view
  }
  const roots = tree.roots.map(visit)
  function endpoint(file, symbol) {
    let item = tree.nodes.get(symbol ? file + "#" + symbol : file)
    while (item && !visible.has(item.id)) item = item.parent
    return item && visible.get(item.id)
  }
  const pairs = new Map()
  for (const [file, symbol, other, block, , confidence] of edges) {
    const source = endpoint(file, symbol)
    const target = endpoint(other, block)
    if (!source || !target || source === target) continue
    const key = JSON.stringify([source.item.id, target.item.id].sort())
    if (!pairs.has(key)) pairs.set(key, {source, target, total: 0, confirmed: false})
    const link = pairs.get(key)
    link.total++
    if (confidence !== "INFERRED") link.confirmed = true
  }
  return {roots, visible, leaves, pairs, endpoint}
}

// Split the longest side in proportion to descendant counts. The initial view
// fits any package count without reserving a slot for a particular domain.
export function tileBranches(items, left, top, width, height, place) {
  if (!items.length) return
  if (items.length === 1) {
    place(items[0], left, top, width, height)
    return
  }
  const total = items.reduce((sum, item) => sum + item.weight, 0)
  let index = 1
  let weight = items[0].weight
  while (index < items.length - 1 && weight + items[index].weight / 2 < total / 2) {
    weight += items[index].weight
    index++
  }
  const share = weight / total
  const first = items.slice(0, index), rest = items.slice(index)
  if (width > height * 1.24) {
    tileBranches(first, left, top, width * share, height, place)
    tileBranches(rest, left + width * share, top, width * (1 - share), height, place)
  } else {
    tileBranches(first, left, top, width, height * share, place)
    tileBranches(rest, left, top + height * share, width, height * (1 - share), place)
  }
}
