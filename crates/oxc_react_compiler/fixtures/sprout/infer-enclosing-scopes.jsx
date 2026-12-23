// @compilationMode:"infer"
// Each callback must retain its lexical binding through outlining and hygiene.
let BlockCard;
if (true) {
  const value = 7;
  BlockCard = () => { "use memo"; return <Child read={() => value} />; };
}

const factory = function build(values) {
  for (const value of values) {
    switch (value) {
      case 7:
        const label = 'seven';
        const Card = () => <div>{value}{label}{build.name.length > 0 ? '!' : '?'}</div>;
        return Card;
    }
  }
};

function Child({read}) {
  return <span>{read()}</span>;
}

const LoopCard = factory([7]);
export const FIXTURE_ENTRYPOINT = {
  fn: () => <><BlockCard /><LoopCard /></>,
  params: [],
};
