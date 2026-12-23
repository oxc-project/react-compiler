function remove(obj, key) {
  delete (obj.value);
  delete obj[1];
  return delete getObject()[key()];
}
