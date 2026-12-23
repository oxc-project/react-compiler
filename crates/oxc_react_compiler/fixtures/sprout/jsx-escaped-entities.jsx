// @compilationMode:"infer"
function Card(Symbol) {
  return <div title="&amp;#x41;" data-label="&amp;copy;" data-a="A &amp; B">{Symbol.text}<b /></div>;
}

export const FIXTURE_ENTRYPOINT = {
  fn: Card,
  params: [{text: 'A'}],
  sequentialRenders: [{text: 'A'}, {text: 'A'}, {text: 'B'}],
};
