function Read(props) {
  try {
    return props.value;
  } finally {
    props.cleanup();
  }
}
