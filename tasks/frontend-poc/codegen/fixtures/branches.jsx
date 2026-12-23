export function Branch({x}) { let result; if (x > 0) { result = double(x); } else { result = negative(x); } return <Child result={result}/>; }
