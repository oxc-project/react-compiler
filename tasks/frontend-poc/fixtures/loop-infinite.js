function Search(props) {
  for (;;) {
    const item = props.next();
    if (!item) break;
    if (item.active) return item;
  }
  return null;
}
