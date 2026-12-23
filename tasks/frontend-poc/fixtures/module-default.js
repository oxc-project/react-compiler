import React, {createElement as element} from "react";
export {default as Other} from "./other";
export * from "./helpers";
export default function ({items}) {
  return items.map(function render(item) {
    return element(Row, {item});
  });
}
export const Row = ({item}) => <span>{item}</span>;
