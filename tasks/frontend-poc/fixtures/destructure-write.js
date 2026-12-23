function Card({title}) {
  let count = 0;
  const update = args => {
    [title, count] = args;
    return {title, count};
  };
  return <Button onClick={update}>{title}{count}</Button>;
}
