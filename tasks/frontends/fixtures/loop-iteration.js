function Summary(props) {
  let total = 0;
  for (const key in props.counts) {
    total += props.counts[key];
  }
  for (const item of props.items) {
    if (!item.visible) continue;
    total += item.value;
  }
  return total;
}
