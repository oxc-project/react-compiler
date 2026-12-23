function Card(props) {
  let count = 0;
  return props.items.map(item => ({item, count, update: () => count++, props}));
}
