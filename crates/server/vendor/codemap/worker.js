// SPDX-License-Identifier: AGPL-3.0-only
// Reads the copy of the sources from this server and analyses it off the main thread.
import {analyze} from "./analysis.js"
import {configuration} from "./sources.js"

self.onmessage = async ({data}) => {
  try {
    const response = await fetch(data.url, {credentials:"same-origin", headers:{accept:"application/json"}})
    if (!response.ok || !(response.headers.get("content-type") || "").includes("json")) {
      self.postMessage({stale:true})
      return
    }
    const copy = await response.json()
    let rules
    // A broken archview.toml must not hide the code: fall back to the defaults.
    try { rules = configuration(copy.config || "") } catch { rules = configuration("") }
    const files = {}, groups = {}
    for (const path of Object.keys(copy.files).sort()) {
      if (!rules.includes(path)) continue
      files[path] = copy.files[path]
      groups[path] = rules.group(path)
    }
    const found = await analyze(files, (done, total) => self.postMessage({progress:[done, total]}))
    self.postMessage({snapshot:{files, groups, ...found}})
  } catch (error) {
    self.postMessage({error:String(error && error.message || error)})
  }
}
