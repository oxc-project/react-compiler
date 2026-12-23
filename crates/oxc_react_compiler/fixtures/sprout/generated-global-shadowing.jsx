// @enableEmitInstrumentForget @enableResetCacheOnSourceFileChanges @compilationMode:"infer"
function Card(Symbol) {
  const DEV = Symbol.value;
  return <div>{DEV}</div>;
}

export const FIXTURE_ENTRYPOINT = {
  fn: Card,
  params: [{value: 'first'}],
  sequentialRenders: [{value: 'first'}, {value: 'first'}, {value: 'second'}],
};
