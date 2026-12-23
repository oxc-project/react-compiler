function Card(props) {
  return props.items.map(function (item) { return item + props.offset; });
}
