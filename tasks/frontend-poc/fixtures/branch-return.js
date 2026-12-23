function Card(props) {
  const handle = value => {
    if (value === null) return;
    if (value < 0) throw props.error;
    props.save(value);
  };
  return <button onClick={() => handle(props.value)} />;
}
