function List({a, b, c, d, e, f, g, h, i, items}) {
  return items.map(item => <Button onClick={() => item(a, b, c, d, e, f, g, h, i)} />);
}
