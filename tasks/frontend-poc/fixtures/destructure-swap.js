function Swap({a, b}) {
  [a, b] = [b, a];
  ({a, b} = {a: b, b: a});
  return {a, b};
}
