function Pick(props) {
  const {[props.field]: value} = props;
  return value;
}
