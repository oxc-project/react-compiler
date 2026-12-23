import assert from "node:assert/strict";
import { describe, it } from "node:test";
import babel7 from "@babel/core";
import * as babel8 from "babel8";
import presetReact from "@babel/preset-react";
import { TraceMap, originalPositionFor } from "@jridgewell/trace-mapping";
import plugin from "../index.cjs";

const source = "export function Button({label}) {\n  return <button>{label}</button>;\n}";
const config = {
  filename: "Button.js",
  babelrc: false,
  configFile: false,
  parserOpts: { plugins: ["jsx"] },
  plugins: [plugin],
};

for (const babel of [babel7, babel8]) {
  describe("Babel " + babel.version, () => {
    function compile(input = source, opts = {}, overrides = {}) {
      return babel.transformSync(input, { ...config, plugins: [[plugin, opts]], ...overrides });
    }

    it("compiles JSX in .js before other visitors run", () => {
      let jsx = 0;
      const observer = () => ({
        visitor: {
          JSXElement(path, state) {
            jsx++;
            assert.match(state.file.code.slice(path.node.start, path.node.end), /^<button>/);
          },
        },
      });
      const { code } = compile(source, {}, { plugins: [observer, plugin] });
      assert.equal(jsx, 1);
      assert.match(code, /react\/compiler-runtime/);
      assert.match(code, /<button>/);
    });

    it("compiles TypeScript and forwards the runtime target", () => {
      const tsx = source.replace("({label})", "({label}: {label: string})");
      const { code } = compile(tsx, { target: "18" }, { filename: "Button.tsx" });
      assert.match(code, /react-compiler-runtime/);
      assert.doesNotMatch(code, /: string/);
    });

    it("respects directives and preserves uncompiled files", () => {
      const optedOut = source.replace("return", '"use no memo"; return');
      assert.doesNotMatch(compile(optedOut).code, /compiler-runtime/);
      assert.doesNotMatch(
        compile(source, { compilationMode: "annotation" }).code,
        /compiler-runtime/,
      );
      assert.match(
        compile(source.replace("return", '"use memo"; return'), { compilationMode: "annotation" })
          .code,
        /compiler-runtime/,
      );
      assert.match(
        compile(
          "// keep me\nconst value: number = 1;",
          {},
          {
            filename: "types.ts",
            parserOpts: { plugins: ["typescript"] },
          },
        ).code,
        /keep me[\s\S]*value: number/,
      );
    });

    it("filters sources by filename across multiple transforms", () => {
      const options = { sources: (name) => name.endsWith("Button.js") };
      const plugins = [[plugin, options]];
      for (const filename of ["Button.js", "Ignored.js", "Button.js"]) {
        const { code } = compile(source, {}, { plugins, filename });
        assert.equal(code.includes("compiler-runtime"), filename === "Button.js");
      }
      assert.doesNotMatch(compile(source, { sources: ["Excluded"] }).code, /compiler-runtime/);
    });

    it("maps generated JSX back to the original source", () => {
      const { code, map } = compile(source, {}, { sourceMaps: true });
      const lines = code.split("\n");
      const index = lines.findIndex((line) => line.includes("<button>"));
      const pos = originalPositionFor(new TraceMap(map), {
        line: index + 1,
        column: lines[index].indexOf("<button>"),
      });
      assert.equal(pos.line, 2);
      assert.equal(pos.source, "Button.js");
      assert.deepEqual(map.sourcesContent, [source]);
    });

    it("composes a previous transform's map", () => {
      const first = babel.transformSync(source, {
        ...config,
        plugins: [],
        sourceFileName: "original.jsx",
        sourceMaps: true,
      });
      const { map } = compile(first.code, {}, { inputSourceMap: first.map, sourceMaps: true });
      assert.deepEqual(map.sources, ["original.jsx"]);
      assert.deepEqual(map.sourcesContent, [source]);
    });

    it("surfaces fatal diagnostics and rejects unsupported inputs", () => {
      assert.throws(() => compile("const x = ;"), /Unexpected token|Expected/);
      assert.throws(
        () => compile("// @flow\nfunction Example(x: string): React$Node { return <b>{x}</b> }"),
        /Flow is not supported/,
      );
      assert.throws(() => compile(source, { logger: {} }), /logger/);
      const ast = babel.parseSync(source, { ...config, plugins: [] });
      assert.throws(
        () => babel.transformFromAstSync(ast, source, config),
        /requires Babel source input/,
      );
    });
  });
}

it("lets preset-react lower the compiled JSX once", () => {
  const { code } = babel7.transformSync(source, {
    ...config,
    presets: [[presetReact, { runtime: "automatic" }]],
  });
  assert.match(code, /react\/compiler-runtime/);
  assert.match(code, /react\/jsx-runtime/);
  assert.doesNotMatch(code, /<button>/);
});
