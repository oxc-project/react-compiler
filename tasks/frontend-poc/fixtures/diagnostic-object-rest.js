function copy(input, output) {
  ({...output.rest} = input);
  return output;
}
