function read(items: number[], target: {value: number}) {
  let x: unknown;
  for (x! of items) {
    [target.value as number] = [x as number];
  }
  try { return target.value; }
  catch (error: unknown) { return String(error); }
}
