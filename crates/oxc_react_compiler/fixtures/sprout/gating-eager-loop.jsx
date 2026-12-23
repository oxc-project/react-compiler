// @compilationMode:"infer" @gating
// Each block activation has its own hoisted declaration. A gate from
// the previous iteration must never make an early call invoke hooks.
const rows = [];
for (const label of ['A', 'B']) {
  const early = Row({label});
  function Row({label}) {
    return <b>{label}</b>;
  }
  rows.push(<div key={label}>{early}<Row label={label} /></div>);
}
export const FIXTURE_ENTRYPOINT = {fn: () => <>{rows}</>, params: []};
