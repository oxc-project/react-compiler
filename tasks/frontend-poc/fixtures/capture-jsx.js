import {format} from "view";

export function List(props) {
  const Row = props.row;
  const suffix = props.suffix;
  return <section>{props.items.map(item => <Row key={item.id} label={format(item, suffix)} data={props.data} />)}</section>;
}
