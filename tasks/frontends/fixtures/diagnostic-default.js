function Pick(props) {
  const {value = props.current++} = props;
  return value;
}
