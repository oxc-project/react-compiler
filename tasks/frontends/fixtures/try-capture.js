function Card(props) {
  try {
    return props.read();
  } catch (error) {
    return <button onClick={() => props.report(error)}>Report</button>;
  }
}
