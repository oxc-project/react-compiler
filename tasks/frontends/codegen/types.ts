type Thing = { value: string };

export function identity<T>(this: void, value?: T): T | undefined {
  return value;
}

export const asThing = (value: unknown): Thing => value as Thing;
export const literal = () => "x" as const;
export const valid = (value: Thing) => value satisfies Thing;
export const generic = <T>(value: T): T => value;

export function withRest(first: number, ...values: number[]) {
  return first + values.length;
}
