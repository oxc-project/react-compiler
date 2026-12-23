declare const fallback: string;
export function read<T>(x: T, key: string, ...values: number[]) {
  interface Local { value?: string }
  enum Status { Ready, Done }
  const y = (<Local>x).value! ?? fallback;
  const n = <number>values[0];
  const list = [n, y] as const;
  const make = factory<T>;
  return [make(x), </* const */ const>{list, key}, values as Array<number>, Status.Ready];
}
