// @compilationMode:"infer"
'\uD800';
'use no memo';
function Card({label}) {
  return <div>{label}</div>;
}
export const FIXTURE_ENTRYPOINT = {fn: Card, params: [{label: 'unchanged'}]};
