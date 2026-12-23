import fbt from "fbt";
export function Message({n}: {n: number}) {
  return <fbt desc="items">
    {n && <fbt:plural count={n}>item</fbt:plural>}
    <Card label={<fbt:plural count={n}>child</fbt:plural>}>
      {wrap(() => { return <fbt:plural count={n}>entry</fbt:plural>; })}
    </Card>
  </fbt>;
}
