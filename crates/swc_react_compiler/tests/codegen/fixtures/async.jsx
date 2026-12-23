export async function Server({id}) { const value = await load(id); return <Page value={value}/>; }
