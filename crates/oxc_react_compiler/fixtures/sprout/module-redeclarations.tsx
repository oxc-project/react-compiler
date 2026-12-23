// @compilationMode:"infer"
import type {ReactNode as label} from 'react';
import {type ReactNode as suffix} from 'react';

const label = 'count';
const suffix = '!';
var count = 0;
for (var i = 0; i < 2; i++) count++;
for (var i = 0; i < 3; i++) count++;
var count;

function Card({value}) {
  return <div>{label}{count + value}{suffix}</div>;
}
export const FIXTURE_ENTRYPOINT = {
  fn: Card,
  params: [{value: 1}],
  sequentialRenders: [{value: 1}, {value: 1}, {value: 2}],
};
