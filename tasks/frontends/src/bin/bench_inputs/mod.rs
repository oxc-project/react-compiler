//! Common SWC and cross-frontend benchmark inputs.
use std::{fmt::Write as _, fs, path::Path};
use swc_common::{FileName, SourceMap};
use swc_ecma_parser::{EsSyntax, Syntax, parse_file_as_module};

pub struct Input {
    pub name: String,
    pub source: String,
    pub select_from: u32,
}

fn components(template: &str, name: &str, skipped: Option<&str>) -> Input {
    let (prefix, suffix) = template.split_once(name).unwrap();
    let mut source = String::from("import {View, Child, pickItem} from './ui';\n");
    let skip = if skipped.is_some() { 180 } else { 0 };
    let mut select_from = 0;
    for i in 0..200 {
        if i == skip {
            select_from = source.len() as u32;
        }
        let name = if i < skip { skipped.unwrap() } else { name };
        writeln!(source, "{prefix}{name}{i}{suffix}").unwrap();
    }
    Input { name: name.to_owned(), source, select_from }
}

fn fixtures() -> Vec<Input> {
    let mut paths = fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("codegen/fixtures"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "jsx"))
        .collect::<Vec<_>>();
    paths.sort();
    paths
        .into_iter()
        .map(|path| Input {
            name: path.file_name().unwrap().to_string_lossy().into_owned(),
            source: fs::read_to_string(&path).unwrap(),
            select_from: u32::from(path.file_stem().unwrap() == "selected"),
        })
        .collect()
}

// Establish the input set once, without using the compiler to filter it.
// Reparse every module inside the timed region on every iteration.
fn corpus() -> Vec<Input> {
    let dir =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/oxc_react_compiler/fixtures");
    let syntax = Syntax::Es(EsSyntax { jsx: true, ..Default::default() });
    compiler_frontends::corpus::javascript_files(&dir)
        .into_iter()
        .filter_map(|path| {
            let source = fs::read_to_string(&path).unwrap();
            let map = SourceMap::default();
            let file = map.new_source_file(FileName::Anon.into(), source.clone());
            let mut errors = Vec::new();
            parse_file_as_module(&file, syntax, Default::default(), None, &mut errors).ok()?;
            errors.is_empty().then_some(Input {
                name: path.strip_prefix(&dir).unwrap().display().to_string(),
                source,
                select_from: 0,
            })
        })
        .collect()
}

pub fn batches(sparse_helper_name: &str) -> [Vec<Input>; 7] {
    let jsx = include_str!("../../../codegen/fixtures/props.jsx");
    [
        fixtures(),
        vec![components(jsx, "Card", None)],
        vec![components(include_str!("../../../codegen/fixtures/callback.jsx"), "List", None)],
        vec![components(
            include_str!("../../../codegen/fixtures/control-flow.jsx"),
            "Summary",
            None,
        )],
        vec![components(include_str!("../../../codegen/fixtures/data.jsx"), "Data", None)],
        vec![components(jsx, "Card", Some(sparse_helper_name))],
        corpus(),
    ]
}
