import {format} from "view";

function Card(props) {
  const first = props.rows?.[0].items[props.index];
  return format(first?.title.toString(), props.render?.(first)?.value);
}
