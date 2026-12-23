function init(obj, key, fallback) {
  let result = obj[key] ??= fallback();
  result ||= obj.x &&= fallback();
  getObject()[nextKey()] ||= result;
  return () => result &&= obj[0] ??= fallback();
}
