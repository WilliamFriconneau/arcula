import {parse} from "./toml/index.js"

const languages = {
  py:"python", js:"javascript", jsx:"javascript", mjs:"javascript",
  ts:"typescript", mts:"typescript", cts:"typescript", tsx:"tsx",
  go:"go", java:"java", cs:"c-sharp", rs:"rust", swift:"swift"
}
const ignored = new Set(["node_modules","vendor","__pycache__","venv","env","dist",
  "build","coverage","target","out","bin","obj","site-packages","bower_components"])
export function language(file) {
  const extension = /\.([^.\/]+)$/.exec(file)?.[1]
  return Object.hasOwn(languages,extension) ? languages[extension] : null
}

function relative(path) {
  if (typeof path !== "string" || /^[/\\]|:/.test(path)) throw Error("Expected a project-relative path")
  const parts = path.split(/[/\\]/).filter(p=>p && p!==".")
  if (!parts.length || parts.includes("..")) throw Error("Invalid project path: "+path)
  return parts.join("/")
}
export function configuration(text) {
  const settings = parse(text)
  const {exclude=[],layers={}} = settings
  if (Object.keys(settings).some(k=>!["exclude","layers"].includes(k)) ||
      !Array.isArray(exclude) || Object.prototype.toString.call(layers)!=="[object Object]") {
    throw Error("Expected [layers] and optional exclude list in archview.toml")
  }
  const excluded = new Set(exclude.map(relative)), labels = new Map()
  for (const [label,path] of Object.entries(layers)) {
    const prefix = relative(path)
    if (!label.trim() || labels.has(prefix)) throw Error("Each layer needs a distinct folder and nonempty label")
    labels.set(prefix,label)
  }
  return {
    includes(path) {
      const parts = path.split("/")
      return language(path) && !/\.min\.m?js$/.test(path) &&
        !parts.some((p,i)=>p.startsWith(".") || ignored.has(p) || excluded.has(parts.slice(0,i+1).join("/")))
    },
    group(path) {
      const dirs = path.split("/").slice(0,-1)
      while (dirs.length) {
        const base = dirs.join("/")
        if (labels.has(base)) return [labels.get(base),base]
        if (dirs.length===1) return [base,base]
        dirs.pop()
      }
      return ["Root files",""]
    }
  }
}
