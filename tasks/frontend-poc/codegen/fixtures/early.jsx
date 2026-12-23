export function Profile({user}) { if (!user) return null; return <User name={user.name} />; }
