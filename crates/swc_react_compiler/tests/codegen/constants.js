export function Fixed(d) {
  "use memo";
  const i = -1;
  return i?.toFixed(d);
}
export function Write(v) {
  "use memo";
  const i = -1;
  i["x"] = v;
  return i;
}
export function Zero() {
  "use memo";
  const i = -0;
  return 1 / i;
}
export function Strict({x}) {
  "use memo";
  ;
  "use strict";
  return x;
}
