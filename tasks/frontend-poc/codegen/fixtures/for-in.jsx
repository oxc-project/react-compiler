export function Keys({dict}) { const result = []; for (const k in dict) result.push(k); return <View list={result}/>; }
