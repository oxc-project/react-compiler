export default function View(props) {
  return <Item data={props.value} />;
}
export function Item({data}) {
  return data ? <View value={null} /> : null;
}
