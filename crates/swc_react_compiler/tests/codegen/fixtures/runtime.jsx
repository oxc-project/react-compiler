export function Demo({value,active}) { "use memo"; if (!active) return null; const result = calculate(value); return {result, read: () => result}; }
