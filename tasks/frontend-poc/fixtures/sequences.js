function callback(props) {
  let result;
  return (props.start(), result = props.ready && (props.step(), props.read()), () => result);
}
