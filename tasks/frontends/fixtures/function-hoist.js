function create(seed) {
  function first(x) {
    return x ? second(x - 1) : seed;
  }
  function second(x) {
    return x ? first(x - 1) : seed;
  }
  return first;
}
