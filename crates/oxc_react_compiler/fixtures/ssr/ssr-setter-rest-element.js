// @outputMode:"ssr"
import {useState} from 'react';

function Toggle({open, onChange}) {
  return (
    <div>
      {String(open)} {typeof onChange}
    </div>
  );
}

function Component() {
  // The rest element holds the setter and is still read, so the state is not inlined
  const [open, ...rest] = useState(false);
  return <Toggle open={open} onChange={rest[0]} />;
}

export const FIXTURE_ENTRYPOINT = {
  fn: Component,
  params: [{}],
};
