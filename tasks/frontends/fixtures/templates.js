function render(name, props) {
  const label = `hello ${name}\n${props.value}!`;
  const text = format().tag`start\t${label} ${props.x++}`;
  return tag`\unicode${text}`;
}
