function List({items, select, fallback}) {
  return items.map(({id, label = fallback}, index) =>
    <Row key={id} onClick={() => select(id, index)}>{label}</Row>
  );
}
