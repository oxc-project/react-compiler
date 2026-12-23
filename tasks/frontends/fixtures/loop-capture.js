function List(props) {
  for (const item of props.items) {
    if (item.hidden) continue;
    props.consume(() => item.id);
  }
}
