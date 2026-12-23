const remap = require("@jridgewell/remapping");
const convertSourceMap = require("convert-source-map");
const { transformSync } = require("oxc-transform-react");

function language(filename, plugins) {
  const syntax = plugins.map((plugin) => (Array.isArray(plugin) ? plugin[0] : plugin));
  if (/\.tsx$/i.test(filename)) return "tsx";
  if (/\.[cm]?ts$/i.test(filename)) return "ts";
  if (syntax.includes("typescript")) return syntax.includes("jsx") ? "tsx" : "ts";
  return syntax.includes("jsx") || /\.jsx$/i.test(filename) ? "jsx" : "js";
}

module.exports = function reactCompiler(api, options) {
  api.assertVersion("^7.24.0 || ^8.0.0");
  const { sources, ...compiler } = options;
  if (compiler.logger != null) {
    throw new Error("The Oxc React Compiler does not support Babel logger callbacks.");
  }

  // Babel can reuse a plugin instance across files. Associate the generated
  // source and map with the exact AST returned to Babel for this transform.
  const files = new WeakMap();

  return {
    name: "react-compiler",
    parserOverride(source, parserOpts, parse) {
      const filename = parserOpts.sourceFileName ?? "unknown.js";
      const filter = typeof sources === "function";
      if (filter && !sources(filename)) {
        const ast = parse(source, parserOpts);
        files.set(ast, null);
        return ast;
      }

      const result = transformSync(filename, source, {
        lang: language(filename, parserOpts.plugins),
        sourceType: parserOpts.sourceType,
        jsx: "preserve",
        sourcemap: true,
        reactCompiler: {
          ...compiler,
          sources: filter ? [filename] : sources,
          reportCompilationOutcomes: true,
        },
      });
      if (result.fatal) {
        throw new Error(result.errors.map((error) => error.codeframe || error.message).join("\n"));
      }

      // Preserve comments and types in files the compiler left alone.
      const changed = result.compilationOutcomes?.some((outcome) => outcome.kind === "compiled");
      const ast = parse(changed ? result.code : source, parserOpts);
      files.set(ast, changed ? result : null);
      return ast;
    },

    pre(file) {
      const result = files.get(file.ast);
      if (result === undefined) {
        throw new Error(
          "The Oxc React Compiler requires Babel source input. Use transformSync or transformAsync instead of transformFromAst.",
        );
      }
      if (!result) return;

      // Keep downstream visitors' node offsets, code frames and maps in sync.
      file.code = result.code;
      if (file.opts.sourceMaps && result.map) {
        const map = file.inputMap
          ? remap([result.map, file.inputMap.toObject()], () => null)
          : { ...result.map, sources: [file.opts.generatorOpts.sourceFileName] };
        file.inputMap = convertSourceMap.fromObject(map);
      }
    },
  };
};
