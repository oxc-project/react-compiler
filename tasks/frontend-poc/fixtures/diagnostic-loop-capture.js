function scan(items) {
  var current;
  const get = () => current;
  for (current of items) {
    consume(get);
  }
  return get;
}
