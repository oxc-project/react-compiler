var f;
function f() { return 1; }
function useValue() {
  "use memo";
  return f();
}
