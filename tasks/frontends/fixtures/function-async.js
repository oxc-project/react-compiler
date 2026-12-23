export async function load(url) {
  const res = await fetch(url);
  return async function read() {
    const items = await res.json();
    return items.map(async item => await normalize(item, url));
  };
}
