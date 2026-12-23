export function Avatar({user}) { return <Icon src={user?.image?.url ?? null} />; }
