export function Short({value, check}) { return <Child x={value && check(value + 1)}/>; }
