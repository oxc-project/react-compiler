function Method(props) {
  const view = { render() { return <span>{props.text}</span>; } };
  return view.render();
}
function WithRef(props, ref = null) {
  return <div ref={ref}>{props.value}</div>;
}
const Wrapped = memo((function (props) {
  return <div>{props.value}</div>;
}) as any);
const accessors = {
  get component() {
    function FromGetter(props) { return <p>{props.a}</p>; }
    return FromGetter;
  },
  set component(value) {
    function FromSetter(props) { return <p>{value(props.a)}</p>; }
    register(FromSetter);
  },
};
function DefaultValue(props) {
  const {x = useData()} = props;
  return x;
}
function Key(props) {
  const obj = {[useData()]: props.value};
  return read(obj);
}
function Target(props) {
  props[useData()] = 1;
  return null;
}
const { Foo = memo(props => <i>{props.value}</i>) } = lib;
