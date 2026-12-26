// Every assignment to `status` is unused. None may remain without the declaration.
function run(callback) {
  let status = 0;
  try {
    callback();
    status = 1;
  } catch {
    status = 2;
  }
  return 'done';
}

function Component({shouldThrow}) {
  return run(() => {
    if (shouldThrow) {
      throw new Error('caught');
    }
  });
}

export const FIXTURE_ENTRYPOINT = {
  fn: Component,
  params: [{shouldThrow: true}],
  sequentialRenders: [{shouldThrow: true}, {shouldThrow: false}, {shouldThrow: true}],
};
