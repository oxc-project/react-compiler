function Card(props) {
  let first, second, rest;
  [first, second] = props.items;
  [first, , ...rest] = props.others;
  ({title: first, second = 2, ...rest} = props.options);
  return [first, second, rest];
}
