function Selected({items, title, options}) {
  const [first, , ...others] = items;
  const {id, label = title} = first;
  const entry = {...options, id, label, children: [first, ...others]};
  return <Row entry={entry} />;
}
