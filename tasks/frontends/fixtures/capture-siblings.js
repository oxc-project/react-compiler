function Card(props) {
  let title = props.title;
  const edit = event => title = event.value;
  const show = () => <strong>{title}</strong>;
  return <section onChange={edit}>{show()}</section>;
}
