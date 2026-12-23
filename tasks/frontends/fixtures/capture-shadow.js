import {render} from "view";

function Card(props) {
  const x = props.value;
  const build = x => y => <button onClick={() => render(x, y, props.id)}>{x}</button>;
  return build(x);
}
