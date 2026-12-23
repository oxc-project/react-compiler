// @outputMode:"ssr"
function Component({value}) {
  const obj = {
    getValue() {
      return value;
    },
  };
  return <div>{obj.getValue()}</div>;
}

export const FIXTURE_ENTRYPOINT = {
  fn: Component,
  params: [{value: 42}],
};
