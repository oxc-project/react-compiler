export function Methods({ a, b }) {
  const first = {
    read() {
      return a;
    },
  };
  const second = {
    read() {
      return b;
    },
  };
  return { first, second, both: () => [first.read(), second.read()] };
}
