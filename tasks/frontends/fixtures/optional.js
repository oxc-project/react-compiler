function Card(props, key) {
  const item = props.items?.[key];
  return item?.format?.(props.precision, ...props.args);
}
