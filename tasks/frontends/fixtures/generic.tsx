import type {RowProps} from './types';
import {Row, type Options} from './row';
export const List = <T,>({rows}: {rows: T[]}) => {
  const render = (value: T, i: number) => {
    type Values = typeof rows;
    const props = {value, i} satisfies RowProps<T>;
    return <Row<T> {...props} />;
  };
  return rows.map(render);
};
