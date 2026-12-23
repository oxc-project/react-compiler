function create() {
  return {
    next(key) {
      super[key] += 1;
      return super.next(super.value);
    },
  };
}
