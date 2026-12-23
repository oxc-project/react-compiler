function replace(source, key) {
  let value = null;
  ({[key]: value} = source);
  return value;
}
