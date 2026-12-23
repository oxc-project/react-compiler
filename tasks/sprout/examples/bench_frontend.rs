//! Time the OXC pipeline on the snapshot corpus, its TS subset and generated components.
//! Run once by default, or once per input line with --server for paired comparisons.
use std::{
    fmt::Write as _,
    fs,
    hint::black_box,
    io::{self, BufRead, Write},
    path::Path,
    time::{Duration, Instant},
};

use oxc_allocator::Allocator;
use oxc_codegen::Codegen;
use oxc_parser::Source;
use oxc_react_compiler::{CompileResult, PluginOptions, compile, lint};
use oxc_semantic::SemanticBuilder;
use oxc_span::SourceType;

#[path = "../../../crates/oxc_react_compiler/tests/common/mod.rs"]
mod fixture;

#[derive(Clone)]
struct Input {
    source: String,
    kind: SourceType,
    options: PluginOptions,
}

fn fixtures(dir: &Path, inputs: &mut Vec<Input>, typescript: &mut Vec<Input>) -> io::Result<()> {
    let mut paths =
        fs::read_dir(dir)?.map(|entry| entry.map(|e| e.path())).collect::<io::Result<Vec<_>>>()?;
    paths.sort();
    for path in paths {
        if path.is_dir() {
            fixtures(&path, inputs, typescript)?;
        } else if matches!(
            path.extension().and_then(|s| s.to_str()),
            Some("js" | "cjs" | "mjs" | "ts" | "cts" | "mts" | "jsx" | "tsx")
        ) {
            let source = fs::read_to_string(&path)?;
            let (kind, options) = fixture::parse_pragma(&source);
            let input = Input { source, kind, options };
            if matches!(
                path.extension().and_then(|s| s.to_str()),
                Some("ts" | "tsx" | "mts" | "cts")
            ) {
                typescript.push(input.clone());
            }
            inputs.push(input);
        }
    }
    Ok(())
}

fn components() -> Input {
    let mut source = String::new();
    for i in 0..200 {
        writeln!(
            source,
            r"export function Row{i}(props) {{
  const item = props.rows[props.index];
  const price = item.price * props.count + props.tax;
  const label = props.format?.(item.name, price) ?? item.name;
  return <div title={{label}}>{{props.render(item, price)}}</div>;
}}"
        )
        .unwrap();
    }
    Input { source, kind: SourceType::jsx(), options: PluginOptions::default() }
}

fn callbacks() -> Input {
    let mut source = String::new();
    for i in 0..200 {
        writeln!(
            source,
            r"export function List{i}(props) {{
  const Row = props.row;
  const select = props.onSelect;
  return <section>{{props.items.map(item =>
    <Row key={{item.id}} onClick={{() => select(item, props.id)}}>{{item.name}}</Row>
  )}}</section>;
}}"
        )
        .unwrap();
    }
    Input { source, kind: SourceType::jsx(), options: PluginOptions::default() }
}

fn control_flow() -> Input {
    let mut source = String::new();
    for i in 0..200 {
        writeln!(
            source,
            r"export function Summary{i}(props) {{
  if (!props.visible) return null;
  let total = 0;
  for (let j = 0; j < props.items.length; j++) {{
    const item = props.items[j];
    if (item.hidden) continue;
    total = total + item.price;
    if (total > props.limit) break;
  }}
  return total ? <strong>{{total}}</strong> : <span />;
}}"
        )
        .unwrap();
    }
    Input { source, kind: SourceType::jsx(), options: PluginOptions::default() }
}

fn aggregates() -> Input {
    let mut source = String::new();
    for i in 0..200 {
        writeln!(
            source,
            r"export function Selected{i}({{items, title, options}}) {{
  const [first, , ...others] = items;
  const {{id, label = title}} = first;
  const entry = {{...options, id, label, children: [first, ...others]}};
  return <Row entry={{entry}} />;
}}"
        )
        .unwrap();
    }
    Input { source, kind: SourceType::jsx(), options: PluginOptions::default() }
}

fn typed_components() -> Input {
    let mut source = String::new();
    for i in 0..200 {
        writeln!(
            source,
            r"export function TypedRow{i}({{row,format}}: {{row: {{id:number, name?:string}}, format:(s:string)=>string}}) {{
  const name = row.name! as string;
  const attrs = {{title: format(name)}} satisfies {{title:string}};
  return <div key={{row.id}} {{...attrs}}>{{`Item ${{row.id}}: ${{name}}`}}</div>;
}}"
        )
        .unwrap();
    }
    Input { source, kind: SourceType::tsx(), options: PluginOptions::default() }
}

fn translations() -> Input {
    let mut source = String::from("import fbt from 'fbt';\n");
    for i in 0..200 {
        writeln!(
            source,
            r#"export function Greeting{i}({{name,count}}) {{
  return <fbt desc="greeting">
    Hello <fbt:param name="user">{{name}}</fbt:param>!
    <b><fbt:plural count={{count}}>item</fbt:plural></b>
  </fbt>;
}}"#
        )
        .unwrap();
    }
    Input { source, kind: SourceType::tsx(), options: PluginOptions::default() }
}

fn measure(inputs: &[Input], lint_only: bool) -> [u128; 5] {
    let mut arena = Allocator::default();
    let mut total = Duration::ZERO;
    let mut compiler = Duration::ZERO;
    let mut rewrites = 0;
    let mut diagnostics = 0;
    for input in inputs {
        let options = input.options.clone();
        arena.reset();
        let start = Instant::now();
        let mut program = Source::from_str(&input.source, input.kind, &arena).parse().program;
        let semantic = SemanticBuilder::new().with_build_nodes(true).build(&program).semantic;
        let pass = Instant::now();
        if lint_only {
            let result = lint(&program, &semantic, &arena, options);
            compiler += pass.elapsed();
            diagnostics += black_box(result).diagnostics.len();
        } else {
            let result = compile(&program, &semantic, &arena, options);
            drop(semantic);
            match result {
                CompileResult::Success { output, diagnostics: errors } => {
                    diagnostics += black_box(errors).len();
                    if let Some(output) = output {
                        rewrites += 1;
                        output.transform(&mut program);
                    }
                }
                CompileResult::Fatal { diagnostics: errors } => {
                    diagnostics += black_box(errors).len();
                }
            }
            compiler += pass.elapsed();
            black_box(Codegen::new().build(&program).code);
        }
        total += start.elapsed();
    }
    [total.as_nanos(), compiler.as_nanos(), inputs.len() as u128, rewrites, diagnostics as u128]
}

fn run() -> io::Result<()> {
    let mut corpus = Vec::new();
    let mut typescript = Vec::new();
    let dir =
        Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../crates/oxc_react_compiler/fixtures"));
    if std::env::args().any(|arg| arg == "--fbt") {
        fixtures(&dir.join("fbt"), &mut corpus, &mut typescript)?;
        assert!(!corpus.is_empty());
        let generated = [translations()];
        return serve(|| {
            let times = [
                measure(&corpus, false),
                measure(&corpus, true),
                measure(&generated, false),
                measure(&generated, true),
            ];
            assert_eq!(times[2][3..], [1, 0]);
            times
        });
    }
    fixtures(dir, &mut corpus, &mut typescript)?;
    assert!(!corpus.is_empty());
    let rows = [components()];
    let lists = [callbacks()];
    let flow = [control_flow()];
    let data = [aggregates()];
    let typed = [typed_components()];
    serve(|| {
        let times = [
            measure(&corpus, false),
            measure(&corpus, true),
            measure(&rows, false),
            measure(&rows, true),
            measure(&lists, false),
            measure(&lists, true),
            measure(&flow, false),
            measure(&flow, true),
            measure(&data, false),
            measure(&data, true),
            measure(&typescript, false),
            measure(&typescript, true),
            measure(&typed, false),
            measure(&typed, true),
        ];
        assert_eq!(times[2][3..], [1, 0]);
        assert_eq!(times[4][3..], [1, 0]);
        assert_eq!(times[6][3..], [1, 0]);
        assert_eq!(times[8][3..], [1, 0]);
        assert_eq!(times[12][3..], [1, 0]);
        times
    })
}

fn serve<const N: usize>(mut measure_batch: impl FnMut() -> [[u128; 5]; N]) -> io::Result<()> {
    let mut stdout = io::stdout().lock();
    let mut sample = || -> io::Result<()> {
        let times = measure_batch();
        writeln!(stdout, "{times:?}")?;
        stdout.flush()
    };
    if std::env::args().any(|arg| arg == "--server") {
        for line in io::stdin().lock().lines() {
            line?;
            sample()?;
        }
        Ok(())
    } else {
        sample()
    }
}

fn main() -> io::Result<()> {
    std::thread::Builder::new().stack_size(16 * 1024 * 1024).spawn(run)?.join().unwrap()
}
