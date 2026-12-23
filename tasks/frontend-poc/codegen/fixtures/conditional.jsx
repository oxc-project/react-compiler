export function Label({user, fallback}) { return <p>{user ? user.name : fallback}</p>; }
