## Input

```javascript
// @validatePreserveExistingMemoizationGuarantees
function useFoo() {
  const onClick = response => {
    setState(DISABLED_FORM);
  };

  const [state, setState] = useState();
  const handleLogout = useCallback(() => {
    setState(DISABLED_FORM);
  }, [setState]);
  const getComponent = () => {
    return <ColumnItem onPress={() => handleLogout()} />;
  };

  // this `getComponent` call should not be inferred as mutating setState
  return [getComponent(), onClick]; // pass onClick to avoid dce
}

```

## Code

```javascript
import { c as _c } from "react/compiler-runtime";
// @validatePreserveExistingMemoizationGuarantees
function useFoo() {
	const $ = _c(4);
	const onClick = (response) => {
		setState(DISABLED_FORM);
	};
	const [, t0] = useState();
	const setState = t0;
	let t1;
	if ($[0] !== setState) {
		t1 = _temp(setState);
		$[0] = setState;
		$[1] = t1;
	} else {
		t1 = $[1];
	}
	setState;
	const handleLogout = t1;
	let t2;
	if ($[2] !== handleLogout) {
		const getComponent = _temp2(handleLogout);
		t2 = getComponent();
		$[2] = handleLogout;
		$[3] = t2;
	} else {
		t2 = $[3];
	}
	return [t2, onClick];
}
function _temp2(handleLogout) {
	return () => <ColumnItem onPress={() => handleLogout()} />;
}
function _temp(setState) {
	return () => {
		setState(DISABLED_FORM);
	};
}

```
