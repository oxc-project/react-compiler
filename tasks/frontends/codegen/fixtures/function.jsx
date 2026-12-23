export const Panel = function Panel({value}) { function get() { return value; } return <Child get={get}/>; };
