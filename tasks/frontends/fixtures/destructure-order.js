function Read(props) {
  const read = () => labels;
  const {data: [, ...labels]} = props;
  return {"first": read(), [props.key()]: props.load(), ...props.extra};
}
