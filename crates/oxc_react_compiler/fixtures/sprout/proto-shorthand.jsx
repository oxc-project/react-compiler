// @compilationMode:"infer"
function Card({item}) {
  const {__proto__} = item;
  const data = {__proto__};
  const both = {__proto__: null, __proto__};
  const setter = {__proto__: __proto__};
  return <span>{String(Object.hasOwn(data, '__proto__'))}
    {String(Object.hasOwn(both, '__proto__'))}
    {String(Object.getPrototypeOf(both) === null)}
    {String(Object.getPrototypeOf(setter) === __proto__)}</span>;
}

const first = {item: {['__proto__']: {x: 1}}};
const second = {item: {['__proto__']: {x: 2}}};
export const FIXTURE_ENTRYPOINT = {
  fn: Card,
  params: [first],
  sequentialRenders: [first, first, second],
};
