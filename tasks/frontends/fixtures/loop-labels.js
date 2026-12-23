function Find(props) {
  let i = 0;
  outer: while (i < props.groups.length) {
    const group = props.groups[i++];
    let j = 0;
    do {
      if (group[j].hidden) continue outer;
      if (group[j].selected) break outer;
    } while (++j < group.length);
  }
  return i;
}
