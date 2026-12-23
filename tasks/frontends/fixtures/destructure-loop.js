function Count({pairs}) {
  let total = 0;
  for (const [key, {count = 1}] of pairs) {
    if (key) total += count;
  }
  return total;
}
