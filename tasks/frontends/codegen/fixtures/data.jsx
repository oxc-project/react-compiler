export function Data({x, y, rest}) { const list = [x + 1, ...rest]; const config = {y, list}; return <Row config={config} />; }
