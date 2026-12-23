function Card(props) {
  let value;
  try {
    value = props.read();
  } catch {
    value = props.fallback;
  }
  return value;
}
