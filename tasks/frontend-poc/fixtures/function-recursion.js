function model(props) {
  const factorial = function recurse(x) {
    return x ? x * recurse(x - 1) : props.unit;
  };
  return props.items.map(factorial);
}
