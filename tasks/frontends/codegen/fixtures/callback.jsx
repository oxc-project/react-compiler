export function List({items, pick}) { return <ul>{items.map(item => <li onClick={() => pick(item)}>{item.name}</li>)}</ul>; }
