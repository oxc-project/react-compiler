// @compilationMode:"annotation" @gating @dynamicGating:{"source":"shared-runtime"} @enableEmitInstrumentForget @enableEmitHookGuards @enableResetCacheOnSourceFileChanges
import { useState } from "react";

export function Card({ value }) {
  "use memo";
  const [n] = useState(value);
  return { n };
}

export const earlier = Badge;
export function Badge({ value }) {
  "use memo if(showBadge)";
  return { value };
}
