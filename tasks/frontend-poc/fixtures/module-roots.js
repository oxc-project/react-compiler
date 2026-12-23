"use client";
import * as helpers from "./helpers";
import "./side-effects";
let prefix = "Row";
var suffix = "!";
class Icon {}
export const normalize = x => helpers.format(x, prefix), label = function (x) {
  return normalize(x) + suffix;
};
export default function Row({item}) {
  return <Icon name={label(item)} />;
}
export {label as format};
