function List(props) {
  const step = props.step;
  const visit = props.visit;
  const run = items => {
    for (let i = 0; i < items.length; i += step) {
      const item = items[i];
      if (item.visible) visit(() => props.select(item, step));
    }
  };
  return <button onClick={() => run(props.items)} />;
}
