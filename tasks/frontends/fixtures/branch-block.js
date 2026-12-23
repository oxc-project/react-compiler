function View(props) {
  let title = props.title;
  if (props.preview) {
    const title = props.preview.title;
    return <button onClick={() => props.select(title)}>{title}</button>;
  }
  if (props.empty) title = "";
  return <div>{title}</div>;
}
