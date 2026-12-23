// @enableJsxOutlining
// The outlined component is inserted at module scope, where `Symbol` is shadowed.
const Symbol = '$';

function Component({arr}) {
  return (
    <div>
      {arr.map(i => (
        <Item key={i} price={i}>
          <Child />
        </Item>
      ))}
    </div>
  );
}

function Item(props) {
  return (
    <b>
      {Symbol}
      {props.price}
      {props.children}
    </b>
  );
}

function Child() {
  return <i>child</i>;
}

export const FIXTURE_ENTRYPOINT = {
  fn: Component,
  params: [{arr: [1, 2]}],
};
