import * as UI from "view";
import {Label as Badge} from "design";

export function Card(props) {
  const Icon = props.icon;
  return (
    <UI.Card.Header { ...props.extra } disabled title="a &amp; b" count={props.count}>
      <Icon />
      <>Hello &amp; welcome, <Badge>{props.name}</Badge>{/* comment */}</>
      <input autoFocus />
    </UI.Card.Header>
  );
}
