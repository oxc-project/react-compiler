function helper(x) { return x + 1; }
export function Picked({x}) { return <Child value={helper(x)}/>; }
