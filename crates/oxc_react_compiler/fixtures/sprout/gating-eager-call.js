// @gating
// Calling the hoisted declaration during module initialization must not
// read an uninitialized gate. A later render uses the selected branch.
const early = Greeting({name: 'early'});

function Greeting({name}) {
  return <span>{name}</span>;
}

export const FIXTURE_ENTRYPOINT = {
  fn: props => <div>{early}<Greeting {...props} /></div>,
  params: [{name: 'later'}],
};
