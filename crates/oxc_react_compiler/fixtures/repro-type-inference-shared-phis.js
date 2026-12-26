// Each inner loop produces phis over the phis of the previous one, so the number of paths through
// them grows exponentially. Type inference must not walk each path separately.
function run(callback) {
  let a = 0;
  let b = "b";
  while (callback()) {
    while (callback()) {
      const previous = a;
      a = b;
      b = previous;
    }
    while (callback()) {
      const previous = a;
      a = b;
      b = previous;
    }
    while (callback()) {
      const previous = a;
      a = b;
      b = previous;
    }
    while (callback()) {
      const previous = a;
      a = b;
      b = previous;
    }
    while (callback()) {
      const previous = a;
      a = b;
      b = previous;
    }
    while (callback()) {
      const previous = a;
      a = b;
      b = previous;
    }
    while (callback()) {
      const previous = a;
      a = b;
      b = previous;
    }
    while (callback()) {
      const previous = a;
      a = b;
      b = previous;
    }
    while (callback()) {
      const previous = a;
      a = b;
      b = previous;
    }
    while (callback()) {
      const previous = a;
      a = b;
      b = previous;
    }
    while (callback()) {
      const previous = a;
      a = b;
      b = previous;
    }
    while (callback()) {
      const previous = a;
      a = b;
      b = previous;
    }
    while (callback()) {
      const previous = a;
      a = b;
      b = previous;
    }
    while (callback()) {
      const previous = a;
      a = b;
      b = previous;
    }
    while (callback()) {
      const previous = a;
      a = b;
      b = previous;
    }
    while (callback()) {
      const previous = a;
      a = b;
      b = previous;
    }
  }
  return [a, b];
}

function Component({count}) {
  const calls = [];
  return run(() => calls.push(null) <= count).join();
}

export const FIXTURE_ENTRYPOINT = {
  fn: Component,
  params: [{count: 4}],
  sequentialRenders: [{count: 4}, {count: 4}, {count: 5}, {count: 4}],
};
