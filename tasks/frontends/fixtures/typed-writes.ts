function change(input: unknown, key: string) {
  let x: unknown = input;
  (x as number) = 1;
  (x! as number)++;
  ((input as any)[key] as number) += 2;
  return () => ++(x as number);
}
