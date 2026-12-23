import {helper} from "first";
import {other} from "second";

export function Foo(props) {
  return <div>{helper(props.a)}{other(props.b)}</div>;
}
export function Bar(props) {
  return <span>{props.c}</span>;
}
export const Baz = props => <strong>{props.d}</strong>;
