function Card(props) {
  let value;
  try {
    value = props.read();
  } catch (error) {
    return <span>{error.message}</span>;
  }
  return <div>{value}</div>;
}
