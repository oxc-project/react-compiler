function values(obj) {
  const key = 0x1_fan;
  const pattern = /a[b\/]c/ig;
  const text = "\uD800x\uDC00";
  return {0x10n: key, pattern, text, [obj.name]() {return key;}};
}
