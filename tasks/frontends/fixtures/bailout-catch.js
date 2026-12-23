function read(fn) {
  try {
    return fn();
  } catch ({data: [x, , {name, value: alias, count = 1}, ...tail], ...rest}) {
    return null;
  } finally {
    cleanup();
  }
}
