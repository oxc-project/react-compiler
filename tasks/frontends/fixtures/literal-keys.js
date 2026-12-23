function Card(props) {
  return {[props.key()]: props.value(), ["name"]: 2, ["__proto__"]: props.obj, [3]: 4};
}
