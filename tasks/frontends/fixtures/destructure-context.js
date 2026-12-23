function Card(props) {
  let {count, title} = props;
  return <button onClick={() => count++}>{title}{count}</button>;
}
