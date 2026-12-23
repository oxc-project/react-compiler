// @outputMode:"ssr"
import {useMemo} from 'react';

function List({items}) {
  // SSR does not infer reactive scopes, so the object method has no scope to align
  const rows = useMemo(
    () => ({
      first() {
        return items[0];
      },
    }),
    [items],
  );
  return <span>{rows.first()}</span>;
}

export const FIXTURE_ENTRYPOINT = {
  fn: List,
  params: [{items: ['a', 'b']}],
};
