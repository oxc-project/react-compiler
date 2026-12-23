export function choose({x} /* } typed */ : {x: number}, [y, /* ] */] /* ] */ : number[], label?: string) {
  const add = (n: number, extra?: string) => n + x;
  return add(y, label);
}
