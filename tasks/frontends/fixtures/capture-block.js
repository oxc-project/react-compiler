function List(props) {
  const parts = props.ui;
  const select = props.select;
  return props.items.map(item => {
    const id = item.id;
    const pick = () => select(id);
    return <parts.Row onClick={pick}>{item.name}</parts.Row>;
  });
}
