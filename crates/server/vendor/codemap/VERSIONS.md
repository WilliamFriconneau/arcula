# Code map: vendored files

Served by Scribe itself at `/codemap/{version}/`. Nothing is loaded from another site.

| Files | Origin | Licence |
| --- | --- | --- |
| `analysis.js`, `hierarchy.js`, `sources.js` | [saastoagent/architecture-explorer](https://github.com/saastoagent/architecture-explorer), commit `cb4ef93c49b06ed14d4301a87d561b7ce0d31750` | MIT, `architecture-explorer-LICENSE.txt` |
| `web-tree-sitter.js`, `web-tree-sitter.wasm` | npm `web-tree-sitter` 0.27.3 | MIT, `web-tree-sitter-LICENSE.txt` |
| `tree-sitter-*.wasm` | npm `@vscode/tree-sitter-wasm` 0.3.1 | MIT, `tree-sitter-wasm-LICENSE.txt` |
| `tree-sitter-swift.wasm` | npm `@cursorless/tree-sitter-wasms` 0.14.0, built from [alex-pinkus/tree-sitter-swift](https://github.com/alex-pinkus/tree-sitter-swift) 0.7.3, commit `31d17fe` | MIT, `tree-sitter-swift-LICENSE.txt` |
| `toml/` | npm `smol-toml` 1.9.1 | BSD-3-Clause, `smol-toml-LICENSE.txt` |

`codemap.js`, `codemap.css` and `worker.js` are Scribe's own files.

`npm audit` on these three packages on 2026-12-24: 0 vulnerabilities.

## Changes to the upstream files

- `sources.js`: the reading of repositories (GitHub API and local folder) is removed. Only
  `language` and `configuration` remain: the server provides the files.
- `analysis.js`: progress is two numbers; Rust turbofish is removed from call names; for
  Rust, Go, Java, C# and Swift, a call to a function declared once in the project (and, when
  qualified, in the file named by the qualifier) is linked and marked `INFERRED`.
- `analysis.js`, Swift: a call names the called function as its first child (`ouvrir()`,
  `panier.ajouter()`); an extension opens the scope of the type it extends and adds no block
  of its own; members written `Type.member` are looked up in the whole project.

## SHA-256

```
b464178bf4ea8c6346cf74b06679ccd33826b6098afeffe8d6b77e8cca493994  analysis.js
31e7cc4161b68226e12e6235b64a356980dba85e70a38af141c11bbfbbad8a98  hierarchy.js
f3c519d605d8bee7931404d5b95aa6ab9c15b993741ebfab4271e723d930887f  sources.js
033651f5f3b57e7690cdb9202b0b5dd8869f2d1defb3a8a81c4664ac04f08daf  web-tree-sitter.js
d12d85996c25957b4c1b71e26db2d7cc8a294997b60642e9c2a3b031b2c66dd3  tree-sitter-c-sharp.wasm
9504573f352b20be7f2f1911754d710622aedc15afff16d5ed8fb5645681aee7  tree-sitter-go.wasm
4fdeac4ca6ca089f06c6f7e562abcac1733cd465728cc7031ebb73c2019122c4  tree-sitter-java.wasm
5fb488d0cabb4775a594bab85682de5ad6ce83c0d6ac997a9f82dd084d571240  tree-sitter-javascript.wasm
16108b50df4ee9a30168794252ab55e7c93bfc5765d7fa0aa3e335752c515f47  tree-sitter-python.wasm
0dac14947cb04d94466e3df659f80a4e264c216a60b3eda175eae4cf12ed7a8d  tree-sitter-rust.wasm
79e5da75ea62855a0cd67177685f0164eac87d5f630b3cbe1e0a099751ad30f8  tree-sitter-tsx.wasm
778025db5a8be0e70f8ccc3671e486dfeddd048c25d9e8a70c26de2e1bf6f97d  tree-sitter-typescript.wasm
8ff4963b2e588581d2d06a376d72a37c1813260c942a7ab5c02b63352f3c96a8  tree-sitter-swift.wasm
b64cf74c14a04c90fd4fc8a343632fd25a29ef9d91ae0ada0fe3eaf80cdcd658  web-tree-sitter.wasm
ef924a2a42c7f16761e7098c3ed8e04195ecbcb02d5c369db0aee76f251a409c  toml/date.js
76f8e47f5fc57273748242d59570656d7c921a80bceb2291ca5a4d7a723e9f29  toml/error.js
3e6f1e5764a091acf2df6a3f257d0467c37a2b9dbfecab1573f17a6489349c90  toml/extract.js
dc8e0afc74477e514f5cb8492b587560c1d7d68cec03a994cc8bc4af99c8da2a  toml/index.js
195e33ea068bf6f3acb5b3342792ac4aa954bba7e751519ba869c00da395ecdb  toml/parse.js
be47fe90bf9a410af0b9204b6b34617f4b38e57f08198b10cb024a0272eb5936  toml/primitive.js
c717d95456426dc8a0b07c9d03a4e434d5dea8254fca24e5fd93a22de3bcd44c  toml/stringify.js
736742cfa645bbd08bc5396c5f7ddbea5c3b7ac5d61fe86031846f5769131deb  toml/struct.js
6327e40efd957128da15867c3a32293950a925570b457b1b78c735452cebc08e  toml/util.js
```
