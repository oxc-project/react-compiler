export default async ({src}) => {
  const res = await fetch(src ?? import.meta.url);
  return await res.json();
};
