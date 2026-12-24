import {Parser,Language} from "./web-tree-sitter.js"
import {language} from "./sources.js"

const declarations = new Set([
  "function_definition","class_definition","function_declaration","class_declaration",
  "method_definition","method_declaration","constructor_declaration","struct_declaration",
  "interface_declaration","type_spec","enum_declaration","type_alias_declaration",
  "function_item","struct_item","enum_item","trait_item","generator_function_declaration",
  "record_declaration","mod_item","function_signature","method_signature",
  "protocol_declaration","protocol_function_declaration"
])
const calls = new Set(["call","call_expression","method_invocation","invocation_expression",
  "new_expression","object_creation_expression"])
const field = (node,name) => node.childForFieldName(name)

function pythonDoc(node) {
  const first = field(node,"body")?.namedChildren.find(n=>n.type!=="comment")
  if (first?.type!=="expression_statement" || first.firstNamedChild?.type!=="string") return ""
  return first.firstNamedChild.text.replace(/^[ru]*(?:"""|'''|"|')|(?:"""|'''|"|')$/gi,"").trim()
}

function imports(node,lang,info) {
  if (lang==="python") {
    const module = field(node,"module_name")?.text
    for (const item of node.childrenForFieldName("name")) {
      const name = field(item,"name")?.text || item.text
      const alias = field(item,"alias")?.text
      info.imports.push({path:module || name, name:module ? name : "", alias:alias || name})
    }
  } else {
    const source = field(node,"source")
    if (!source) return
    const path = source.text.slice(1,-1)
    const exports = node.type==="export_statement"
    info.imports.push({path,exports})
    for (const item of node.descendantsOfType(["import_specifier","export_specifier","namespace_import"])) {
      const name = field(item,"name")?.text || ""
      const alias = field(item,"alias")?.text || item.lastNamedChild.text
      info.imports.push({path,name,alias,exports})
    }
    const first = node.firstNamedChild?.firstNamedChild
    if (first?.type==="identifier") info.imports.push({path,name:"default",alias:first.text})
  }
}

function inspect(root,lang) {
  const info = {lang,blocks:[],names:new Map(),imports:[],references:[]}
  function visit(node,scope,receiver) {
    const type = node.type
    if (type==="import_from_statement" || type==="import_statement" ||
        (type==="export_statement" && field(node,"source"))) {
      imports(node,lang,info)
      return
    }
    const variable = type==="variable_declarator" &&
      ["arrow_function","function_expression","class"].includes(field(node,"value")?.type)
    // A Swift extension opens the scope of the type it extends and adds no block of
    // its own: its members are the members of that type.
    const extension = lang==="swift" && type==="class_declaration" &&
      field(node,"name")?.type==="user_type"
    if (extension) scope = field(node,"name").text
    let definition
    if ((declarations.has(type) || variable) && !extension) {
      definition = field(node,"name")
      if (definition) {
        const start = node.startPosition.row+1
        const parent = scope.replace(/ \(line \d+\)$/,"")
        const name = parent ? parent+"."+definition.text : definition.text
        scope = info.names.has(name) ? name+" (line "+start+")" : name
        info.names.set(name,scope===name ? name : null)
        const python = lang==="python"
        let last = node
        // Python suites can include comments after the final statement.
        if (python) while (last.childCount) {
          const child = last.children.findLast(c=>c.type!=="comment")
          if (!child) break
          last = child
        }
        info.blocks.push([scope,start,last.endPosition.row+1,python ? pythonDoc(node) : ""])
        if (node.parent?.type==="export_statement" && node.parent.children.some(c=>c.type==="default")) {
          info.names.set("default",scope)
        }
        if (lang==="go" && field(node,"receiver")) {
          receiver = field(node,"receiver").descendantsOfType("identifier")[0]?.text
        }
      }
    }
    let target
    if (calls.has(type)) {
      target = field(node,"function") || field(node,"constructor") || field(node,"name") || field(node,"type")
      // Swift writes the called name as the first child: `ouvrir()` or `panier.ajouter()`.
      if (!target && lang==="swift" && type==="call_expression") {
        const callee = node.firstNamedChild
        if (callee?.type==="simple_identifier" || callee?.type==="navigation_expression") target = callee
      }
      if (target) {
        const object = field(node,"object")
        const name = ((object ? object.text+"." : "")+target.text).replace(/::<[^]*>/g,"")
        info.references.push({scope,name,receiver,call:true})
      }
    }
    if (type==="identifier" && scope && node.parent?.type!=="attribute") {
      info.references.push({scope,name:node.text})
    }
    for (const child of node.namedChildren) {
      if (child.id===definition?.id || (child.id===target?.id && (child.type==="identifier" || lang==="swift"))) continue
      visit(child,scope,receiver)
    }
  }
  visit(root,"","")
  return info
}

function moduleResolver(records) {
  const paths = new Map()
  for (const [file,{lang}] of records) {
    const stem = file.replace(/\.[^.]+$/,"")
    const base = stem.replace(/\/(__init__|index)$/,"")
    for (const key of new Set([file,stem,base])) {
      const family = ["javascript","typescript","tsx"].includes(lang) ? "js" : lang
      const id = family+":"+key
      if (!paths.has(id)) paths.set(id,new Set())
      paths.get(id).add(file)
    }
  }
  return (file,lang,path)=>{
    const py = lang==="python"
    const family = py ? "python" : "js"
    const folder = file.split("/").slice(0,-1)
    let components
    if (py) {
      const up = path.match(/^\.+/)?.[0].length || 0
      if (up>folder.length+1) return
      components = up ? folder.slice(0,folder.length-up+1) : []
      components.push(...path.slice(up).split(".").filter(Boolean))
    } else {
      if (!path.startsWith(".")) return
      components = folder
      for (const part of path.split("/")) {
        if (part==="..") { if (!components.length) return; components.pop() }
        else if (part!==".") components.push(part)
      }
    }
    const lookup = key=>{
      const hits = paths.get(family+":"+key)
      if (hits?.size===1) return hits.values().next().value
    }
    const key = components.join("/")
    const exact = lookup(key)
    if (exact) return exact
    if (!py) return lookup(key.replace(/\.m?js$/,""))
    if (!path.startsWith(".")) return lookup("src/"+key)
  }
}

function relationships(records) {
  const edges = new Map()
  const resolve = moduleResolver(records)
  // Resolve explicit re-exports before following callers, even when the
  // consuming file sorts ahead of the package. Stop at cycles or ambiguity.
  function exported(file,name,seen=new Set()) {
    const info = records.get(file)
    if (!info || seen.has(file)) return
    seen.add(file)
    if (info.names.has(name)) {
      const symbol = info.names.get(name)
      if (symbol) return {target:file,symbol}
      return
    }
    const candidates = info.imports.filter(item=>item.alias===name && item.name &&
      (item.exports || info.lang==="python"))
    if (candidates.length!==1) return
    const item = candidates[0]
    return exported(resolve(file,info.lang,item.path),item.name,seen)
  }
  // Scribe: these languages have no file-level imports here. A call that names a
  // function declared once in the project is linked to it, marked as inferred.
  const unfollowed = new Set(["rust","go","java","c-sharp","swift"])
  const tops = new Map()
  for (const [file,info] of records) {
    if (!unfollowed.has(info.lang)) continue
    for (const [block] of info.blocks) {
      const name = block.replace(/ \(line \d+\)$/,"")
      // Swift calls name their type (`Panier.ajouter`), so typed members are indexed.
      if (name.includes(".") && info.lang!=="swift") continue
      const key = info.lang+":"+name
      if (!tops.has(key)) tops.set(key,[])
      tops.get(key).push([file,block])
      // Inside a type, Swift writes the receiver in lower case (`panier.ajouter`).
      if (info.lang==="swift" && name.includes(".")) {
        const folded = info.lang+":"+name.toLowerCase()
        if (!tops.has(folded)) tops.set(folded,[])
        tops.get(folded).push([file,block])
      }
    }
  }
  const moduleName = file => {
    const parts = file.replace(/\.[^./]+$/,"").split("/")
    if (["mod","lib"].includes(parts.at(-1))) parts.pop()
    return (parts.at(-1) || "").toLowerCase()
  }
  function elsewhere(lang,parts) {
    let hits = tops.get(lang+":"+parts.at(-1)) || []
    if (parts.length>1) {
      const qualifier = parts.at(-2).toLowerCase()
      hits = hits.filter(([file])=>moduleName(file)===qualifier)
    }
    // A Swift member is written `Type.member` or `valeur.member`: look for that name in
    // the whole project, without the case of the receiver.
    if (!hits.length) hits = tops.get(lang+":"+parts.slice(-2).join(".").toLowerCase()) || []
    return hits.length===1 ? hits[0] : null
  }
  for (const [file,info] of records) {
    const bindings = new Map()
    function add(from,dest,to,relation,inferred=false) {
      if (dest===file && from===to) return
      const edge = [file,from,dest,to,relation,inferred?"INFERRED":"EXTRACTED"]
      edges.set(JSON.stringify(edge),edge)
    }
    for (const {path,name,alias,exports} of info.imports) {
      let target = resolve(file,info.lang,path)
      if (target && target!==file) {
        add("",target,"","imports_from")
        if (exports || file.endsWith("/__init__.py")) add("",target,"","re_exports")
      }
      if (!alias) continue
      const direct = name && exported(target,name)
      if (direct) target = direct.target
      else if (name && info.lang==="python") {
        target = resolve(file,info.lang,path+(path.endsWith(".")?"":".")+name)
      } else if (name) continue
      if (!target) continue
      const symbol = direct ? direct.symbol : ""
      if (symbol) add("",target,symbol,"imports")
      const previous = bindings.get(alias)
      if (bindings.has(alias) && (previous?.target!==target || previous?.symbol!==symbol)) {
        bindings.set(alias,null)
      } else bindings.set(alias,{target,symbol,relative:path.startsWith(".")})
    }
    for (const {scope,name,receiver,call} of info.references) {
      const parts = name.split(/\.|::/)
      const first = parts[0], last = parts.at(-1)
      if (!call && !bindings.has(first)) continue
      if (call && parts.length===2 && (["this","self","cls"].includes(first) || first===receiver)) {
        const member = [...scope.split(".").slice(0,-1),last].join(".")
        if (info.names.get(member)) add(scope,file,member,"calls")
        continue
      }
      if (call) {
        const prefix = scope ? scope.split(".") : []
        let found
        do {
          found = info.names.get([...prefix,name].join("."))
          if (found) break
        } while (prefix.pop())
        if (found) { add(scope,file,found,"calls"); continue }
      }
      const binding = bindings.get(first)
      if (!binding && call && unfollowed.has(info.lang) && (!name.includes(".") || info.lang==="swift")) {
        if (first==="Self" && info.names.get(last)) { add(scope,file,last,"calls"); continue }
        const found = elsewhere(info.lang,parts)
        if (found) add(scope,found[0],found[1],"calls",true)
        continue
      }
      if (!binding) continue
      const {target,symbol,relative} = binding
      const key = [symbol,...parts.slice(1)].filter(Boolean).join(".")
      const match = key && exported(target,key)
      if (match) add(scope,match.target,match.symbol,call?"calls":"uses",!call || !relative)
    }
  }
  return [...edges.values()]
}

export async function analyze(files,progress=()=>{}) {
  await Parser.init()
  const parser = new Parser()
  const blocks = {}, errors = {}, records = new Map(), grammars = new Map()
  const names = Object.keys(files).sort()
  try {
    for (const [i,file] of names.entries()) {
      const lang = language(file)
      if (!grammars.has(lang)) {
        const url = new URL("./tree-sitter-"+lang+".wasm",import.meta.url)
        const path = url.protocol==="file:" ? decodeURI(url.pathname).replace(/^\/([A-Z]:)/i,"$1") : url.href
        grammars.set(lang,await Language.load(path))
      }
      parser.setLanguage(grammars.get(lang))
      progress(i+1,names.length)
      const tree = parser.parse(files[file])
      if (!tree) throw Error("Parser stopped while indexing "+file)
      try {
        if (tree.rootNode.hasError) {
          blocks[file] = []
          errors[file] = "Syntax error in "+lang+" source"
        } else {
          const info = inspect(tree.rootNode,lang)
          records.set(file,info)
          blocks[file] = info.blocks
        }
      } finally { tree.delete() }
    }
    return {blocks,errors,edges:relationships(records)}
  } finally { parser.delete() }
}
