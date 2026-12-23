import {render, theme} from "view";
const scale = 3;

function Card(render, props) {
  const scale = props.width + 1;
  const theme = props.theme;
  return render(theme, scale, props[scale]);
}
