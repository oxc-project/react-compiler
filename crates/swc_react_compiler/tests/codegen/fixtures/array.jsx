export function ArrayItem({pair}) { const [first, ...rest] = pair; return <Card first={first} rest={rest}/>; }
