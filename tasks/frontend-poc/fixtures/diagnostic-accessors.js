function Counter() {
  let current = 0;
  return {
    get value() {return current;},
    set value(n) {current = n;},
  };
}
