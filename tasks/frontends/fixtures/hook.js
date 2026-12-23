import {useState as useCounter} from "react";

export function Counter(props) {
  const state = useCounter(props.initial);
  return props.render(state[0], state[1]);
}
