// @compilationMode:"infer"
// Reserve gaps in the sequence shared by multiple outlined callbacks.
const _temp = 'first';
const _temp3 = 'third';
function Child({read}) {
  return <span>{read()}</span>;
}
function First() {
  return <Child read={() => _temp} />;
}
function Second() {
  return <Child read={() => _temp3} />;
}
export const FIXTURE_ENTRYPOINT = {
  fn: () => <><First /><Second /></>,
  params: [],
};
