//! Reserve names before codegen and insert imports only after committing edits.
use super::compile::Names;
use cow_utils::CowUtils;
use oxc_diagnostics::OxcDiagnostic;
use react_compiler_core::{
    options::{CompilerOutputMode, PluginOptions},
    react_compiler_hir::environment::is_hook_name,
    scope::SymbolNames,
};
use swc_common::{DUMMY_SP as SP, FileName, SyntaxContext};
use swc_ecma_ast as js;

impl Names {
    pub(super) fn unique(&mut self, hint: &str) -> String {
        let mut local = hint.to_owned();
        if self.has_symbol_name(hint) {
            if is_hook_name(hint) {
                let mut i = 0;
                while self.has_symbol_name(&local) {
                    local = format!("{hint}_{i}");
                    i += 1;
                }
            } else {
                let base = hint.trim_start_matches('_');
                local = format!("_{base}");
                let mut i = 2;
                while self.has_symbol_name(&local) {
                    local = format!("_{base}{i}");
                    i += 1;
                }
            }
        }
        self.0.insert(local.as_str().into());
        local
    }
}

#[derive(Default)]
pub(super) struct Imports(Vec<(String, String, String)>);

impl Imports {
    pub fn reserve(&mut self, names: &mut Names, module: &str, imported: &str) -> String {
        if let Some((_, _, name)) = self.0.iter().find(|(m, i, _)| m == module && i == imported) {
            return name.clone();
        }
        let local = names.unique(imported);
        self.0.push((module.to_owned(), imported.to_owned(), local.clone()));
        local
    }

    pub fn apply(
        mut self,
        program: &mut js::Program,
        prefix: usize,
        top: SyntaxContext,
        unresolved: SyntaxContext,
        cache: Option<(&str, &str)>,
    ) {
        if self.0.is_empty()
            && let js::Program::Module(module) = program
        {
            if let Some((src, name)) = cache {
                insert(module, prefix, src, "c", name, top);
            }
            return;
        }
        if let Some((src, name)) = cache {
            self.0.push((src.into(), "c".into(), name.into()));
        }
        // New modules are prepended. Specifiers within each module are appended.
        self.0.sort_unstable_by(|(a, x, _), (b, y, _)| {
            b.cow_to_lowercase().cmp(&a.cow_to_lowercase()).then_with(|| x.cmp(y))
        });
        match program {
            js::Program::Module(module) => {
                for (src, imported, name) in self.0 {
                    insert(module, prefix, &src, &imported, &name, top);
                }
            }
            js::Program::Script(script) => {
                // Preserve the directive prologue and group specifiers by source.
                let mut declarations = Vec::new();
                for group in self.0.chunk_by(|a, b| a.0 == b.0) {
                    declarations.push(require(group, top, unresolved));
                }
                script.body.splice(prefix..prefix, declarations.into_iter().rev());
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Runtime {
    pub guard: Option<String>,
    pub instrument: Option<Instrument>,
    pub hash: Option<String>,
}

pub(super) struct Instrument {
    pub function: String,
    pub global: Option<String>,
    pub flag: Option<String>,
    pub filename: String,
}

impl Runtime {
    pub fn validate(options: &PluginOptions) -> Result<(), OxcDiagnostic> {
        if CompilerOutputMode::from_opts(options) == CompilerOutputMode::Client
            && let Some(config) = &options.environment.enable_emit_instrument_forget
            && config.gating.is_none()
            && config.global_gating.is_none()
        {
            return Err(OxcDiagnostic::error(
                "InstrumentationConfig requires at least one of gating or globalGating",
            ));
        }
        Ok(())
    }

    pub fn prepare(
        options: &PluginOptions,
        names: &mut Names,
        imports: &mut Imports,
        source: &str,
        file: &FileName,
    ) -> Self {
        let mut runtime = Self::default();
        let env = &options.environment;
        let mode = CompilerOutputMode::from_opts(options);
        if mode == CompilerOutputMode::Client {
            if let Some(config) = &env.enable_emit_instrument_forget {
                let flag = config
                    .gating
                    .as_ref()
                    .map(|g| imports.reserve(names, &g.source, &g.import_specifier_name));
                runtime.instrument = Some(Instrument {
                    function: imports.reserve(
                        names,
                        &config.fn_.source,
                        &config.fn_.import_specifier_name,
                    ),
                    flag,
                    global: config.global_gating.clone(),
                    filename: match file {
                        FileName::Real(path) => path.to_string_lossy().into_owned(),
                        FileName::Custom(name) => name.clone(),
                        FileName::Anon => String::new(),
                        name => name.to_string(),
                    },
                });
            }
            if let Some(g) = &env.enable_emit_hook_guards {
                runtime.guard = Some(imports.reserve(names, &g.source, &g.import_specifier_name));
            }
        }
        if mode != CompilerOutputMode::Lint
            && env.enable_reset_cache_on_source_file_changes == Some(true)
        {
            runtime.hash = Some(react_compiler_core::codegen::source_file_hash(source));
        }
        runtime
    }
}

fn insert(
    module: &mut js::Module,
    prefix: usize,
    runtime: &str,
    imported: &str,
    local: &str,
    top: SyntaxContext,
) {
    let spec = js::ImportSpecifier::Named(js::ImportNamedSpecifier {
        span: SP,
        local: js::Ident::new(local.into(), SP, top),
        imported: (imported != local)
            .then(|| js::ModuleExportName::Ident(js::Ident::new_no_ctxt(imported.into(), SP))),
        is_type_only: false,
    });
    for item in &mut module.body {
        if let js::ModuleItem::ModuleDecl(js::ModuleDecl::Import(import)) = item
            && !import.type_only
            && import.src.value == runtime
            && import.with.is_none()
            && !import.specifiers.iter().any(|s| matches!(s, js::ImportSpecifier::Namespace(_)))
        {
            import.specifiers.push(spec);
            return;
        }
    }
    // SWC resolves a namespace export immediately following an import
    // as a top-level binding, even with no local value declaration.
    if let Some(js::ModuleItem::ModuleDecl(js::ModuleDecl::TsNamespaceExport(export))) =
        module.body.get_mut(prefix)
    {
        export.id.ctxt = top;
    }
    module.body.insert(
        prefix,
        js::ModuleItem::ModuleDecl(js::ModuleDecl::Import(js::ImportDecl {
            span: SP,
            specifiers: vec![spec],
            src: Box::new(runtime.into()),
            type_only: false,
            with: None,
            phase: Default::default(),
        })),
    );
}

fn require(
    group: &[(String, String, String)],
    top: SyntaxContext,
    unresolved: SyntaxContext,
) -> js::Stmt {
    use super::codegen::{call, reference, string, variable};
    let props = group
        .iter()
        .map(|(_, imported, local)| {
            js::ObjectPatProp::KeyValue(js::KeyValuePatProp {
                key: js::PropName::Ident(imported.as_str().into()),
                value: Box::new(js::Ident::new(local.as_str().into(), SP, top).into()),
            })
        })
        .collect();
    let pattern =
        js::Pat::Object(js::ObjectPat { props, span: SP, optional: false, type_ann: None });
    let init = call(reference("require", unresolved), vec![string(&group[0].0).into()]);
    variable(js::VarDeclKind::Const, pattern, Some(init))
}
