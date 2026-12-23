function Options(props) {
  let count = 0;
  for (const choice of props.choices) {
    switch (choice.type) {
      case "skip":
        continue;
      case "double":
        count++;
      case "single":
        count += 1;
        break;
      default:
        return null;
    }
  }
  return count;
}
