function Select(props) {
  switch (props.value) {
    case props.read():
      return true;
  }
  return false;
}
