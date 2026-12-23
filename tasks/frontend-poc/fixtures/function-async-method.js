function resource(url) {
  return {
    async load(key) {
      const result = await fetch(url);
      return result[key];
    },
  };
}
