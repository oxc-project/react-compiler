function defaults(a = function make() {return 4;}, b = function () {}) {
  const {item = <span />} = a;
  return [a, b, item];
}
