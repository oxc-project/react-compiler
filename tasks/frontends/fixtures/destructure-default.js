function Card({options: {items = [1, 2]} = {}} = {}, label = "Title", ...args) {
  return [label, items, ...args];
}
