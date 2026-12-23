/*! file license 🎨 */
export function Card({ title }: { title: string }) {
  // derive the label
  const label = format(title); // retain this note
  /* render the label */
  return <h1>{label}</h1>;
}

// Leave this utility alone.
export function utility<T>(value: T): T {
  return value;
}

export function marked(input: number) {
  "use memo";
  return { input };
}

export function Paused({ title }) {
  "pause";
  return <p>{title}</p>;
}

export function OptOut({ title }) {
  "use no memo";
  return <p>{title}</p>;
}

export function Suppressed({ title }) {
  // eslint-disable-next-line my/check
  return <p>{title}</p>;
}
