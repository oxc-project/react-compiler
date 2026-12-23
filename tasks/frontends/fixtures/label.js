function Card(props) {
  let result = props.title;
  check: {
    if (!props.enabled) break check;
    result = props.name;
  }
  return result;
}
