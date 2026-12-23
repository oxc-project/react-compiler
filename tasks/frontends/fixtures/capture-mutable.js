function Counter(props) {
  let count = props.initial;
  const update = delta => count = count + delta;
  return <button onClick={() => update(1)}>{count}</button>;
}
