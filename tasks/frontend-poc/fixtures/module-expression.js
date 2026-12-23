const fn = function count(x) {
  return x ? count(x - 1) : 0;
};
export default (function (x) {
  return fn(x);
});
