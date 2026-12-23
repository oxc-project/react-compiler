function render(props) {
  const result = format(props.name);
  function format(text) {
    return props.prefix + text;
  }
  function wrap(x) {
    return <div>{format(x)}</div>;
  }
  return wrap(result);
}
