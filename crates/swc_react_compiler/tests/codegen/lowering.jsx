function Spread(props) {
  return <div {/* } { */ ...props /* } */} />;
}
function Parentheses(props) {
  let x;
  [(x)] = props.values;
  return <div>{x}</div>;
}
function Redeclaration(props) {
  var f;
  function f() { return props.x; }
  return <i>{f()}</i>;
}
