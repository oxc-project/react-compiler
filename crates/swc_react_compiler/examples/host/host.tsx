// @compilationMode:"annotation" @enableEmitInstrumentForget
import type { Unused } from "type-only";
import { format } from "helpers";

type Props = { value: string; more?: Unused };
const DEV = false;
export const localFlag = DEV;
export enum Tone {
  Blue,
}
export namespace Palette {
  export const tone = Tone.Blue;
}

export function Card(DEV: Props) {
  "use memo";
  return <div data-tone={Palette.tone}>{format(DEV.value)}</div>;
}
