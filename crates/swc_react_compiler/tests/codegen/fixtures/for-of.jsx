export function Untouched({xs}) { const result=[]; for (const x of xs) result.push(x); return <View list={result}/>; }
