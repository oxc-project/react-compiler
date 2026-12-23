# babel-plugin-react-compiler

Experimental Babel adapter for the Oxc React Compiler. Requires Node.js 22.13+ and
Babel 7.24+ or 8. Build the native binding first when working in this repository.

```sh
pnpm --filter oxc-transform-react build-test
pnpm --filter babel-plugin-react-compiler test
```

## Usage

```js
import { transformSync } from "@babel/core";
import reactCompiler from "babel-plugin-react-compiler";

const result = transformSync(source, {
  filename: "Button.jsx",
  plugins: [[reactCompiler, { target: "19" }]],
  presets: ["@babel/preset-react"],
});
```

The plugin runs Oxc on source text before Babel visits the file. It preserves JSX
for the rest of the Babel pipeline and composes source maps with Babel's input
map. If no function compiles, Babel parses the original source.

Pass the binding's `ReactCompilerOptions` directly as plugin options. A
`sources(filename)` predicate can also filter files before calling Oxc.
Use a real filename to select TypeScript or TSX parsing. Enable the relevant
Babel parser plugins or presets for the original syntax as well.

## Compatibility

- Oxc strips TypeScript syntax in compiled modules. Visitors that require type
  annotations need to run in a separate pass before this plugin.
- Use Babel's source-based APIs. The adapter supplies a `parserOverride` and
  cannot share a pass with another parser override or accept a prebuilt AST.
- Flow syntax, compiler logger callbacks and the legacy plugin's named exports
  are unsupported. This experimental adapter has no ESLint integration.
- Oxc handles compilation and printing. Comment placement and formatting may
  change in compiled files. Fatal diagnostics abort the transform.
