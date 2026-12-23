function each(input, out) {
  let key, value, rest;
  for (key in input) {
    for ([value, ...rest] of input[key]) out.push(value, rest);
  }
  for ({value: out.current} of input) out.log(out.current);
  for (out.item of input) out.log(out.item);
  return key;
}
