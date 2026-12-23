function Card(props) {
  return props.items.map(item => item + props.offset);
}
