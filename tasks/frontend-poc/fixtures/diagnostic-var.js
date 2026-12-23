function hoist(values) {
  if (values) {
    var result = values.length;
  }
  var result;
  return () => result;
}
