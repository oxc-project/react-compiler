function View({user: {name: display = "?"}, ["items"]: [item = {}, ...rest], ...props}) {
  const {label: title = display, ...data} = item;
  return <div {...props} data={data}>{title}{rest.length}</div>;
}
