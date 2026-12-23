function Card(props) {
  const name = props.title;
  const values = [name, , props.active, ...props.items, <span>{name}</span>];
  return {name, values, ...props.rest, nested: {0: values, "x-y": []}};
}
