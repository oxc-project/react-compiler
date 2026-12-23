function mutate(obj, key, value) {
  obj.x = value;
  obj[0] = obj.x;
  getObject()[nextKey()] = compute();
  const prev = getObject()[nextKey()]++;
  const next = --obj.x;
  obj[1] *= next;
  obj[key] += prev;
  getObject().field **= value;
  return obj[key] = obj.x;
}
