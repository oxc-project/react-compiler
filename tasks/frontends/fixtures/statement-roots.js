if (enabled) {
  function Item({value}) { return <div>{value}</div>; }
  register(Item);
}
for (var make = function (value) { return value; }; false; ) {}
register(() => make("x"));
