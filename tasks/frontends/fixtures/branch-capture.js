function Widget(props) {
  let value = 0;
  if (props.shown) {
    value = props.value;
    if (value > 1) return <button onClick={() => value = value - 1}>{value}</button>;
  }
  return <span>{value}</span>;
}
