function Select(props) {
  let result = null;
  switch (props.kind) {
    case 1:
    case 2: {
      const name = props.name;
      result = <div onClick={() => props.select(name)}>{name}</div>;
      break;
    }
    case 3:
      return <span />;
  }
  return result;
}
