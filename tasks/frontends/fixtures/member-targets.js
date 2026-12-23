function assign(obj, key, args) {
  [obj.x, obj[key]] = args;
  ({value: obj[0], other: obj.y} = args);
  return obj;
}
