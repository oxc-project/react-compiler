function Card(props) {
  if (props.enabled) {
    const select = () => props.select(value);
    const value = props.value;
    return <button onClick={select}>{value}</button>;
  }
  return null;
}
