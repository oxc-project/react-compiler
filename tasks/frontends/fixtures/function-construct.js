export const make = (Factory, args) => {
  const instance = new Factory(...args);
  instance.cache ??= new Map();
  return function save(key, value) {
    instance.cache.set(key, value);
    return instance;
  };
};
