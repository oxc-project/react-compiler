function List({items, select}) {
  const handlers = {
    choose({id}, ...args) {
      return select(id, ...args);
    },
  };
  return items.map(item => <Row onClick={() => handlers.choose(item)} />);
}
