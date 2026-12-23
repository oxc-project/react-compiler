import render, {format as show} from "view";
import * as math from "math";
const scale = 2;

export function Card(props) {
  const score = math.round(props.value * scale);
  return render(show(score), Math.max(score, 0));
}
