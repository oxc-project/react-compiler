export function Summary(props) {
  if (!props.visible) return null;
  let total = 0;
  for (let j = 0; j < props.items.length; j++) {
    const item = props.items[j];
    if (item.hidden) continue;
    total = total + item.price;
    if (total > props.limit) break;
  }
  return total ? <strong>{total}</strong> : <span />;
}
