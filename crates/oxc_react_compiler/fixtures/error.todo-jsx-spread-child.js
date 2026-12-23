function Component(props) {
  return <div>{...props.items}</div>;
}

export const FIXTURE_ENTRYPOINT = {
  fn: Component,
  params: [{items: ['a', 'b']}],
};
