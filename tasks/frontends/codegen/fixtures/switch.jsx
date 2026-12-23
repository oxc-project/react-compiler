export function Choice({x}) { switch(x) { case 1: return <One/>; default: return <Other x={x}/>; } }
