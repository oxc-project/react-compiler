export function Card(props) {
  if (!props.visible) return null;
  let name;
  if (props.admin && props.profile) {
    name = props.profile.name ?? "Admin";
  } else if (props.guest) {
    name = "Guest";
  } else {
    name = props.name || "User";
  }
  return props.large ? <strong>{name}</strong> : <span>{name}</span>;
}
