import type { Card, DecisionOption } from "@contract";

export type OptionStyle = "primary" | "outlined" | "plain";

export interface OptionView {
  id: string;
  label: string;
  key: number;
  style: OptionStyle;
}

export function decisionOptions(options: DecisionOption[], purpose: Card["purpose"] = "decision"): OptionView[] {
  if (options.length === 0) {
    return [];
  }
  const firstIndex = options.findIndex((option) => option.recommended);
  const keyOne = firstIndex === -1 && purpose !== "merge" ? 0 : firstIndex;
  const keyed = new Map<number, number>();
  if (keyOne !== -1) {
    keyed.set(keyOne, 1);
  }
  let nextKey = 2;
  for (let index = 0; index < options.length; index += 1) {
    if (index !== keyOne) {
      keyed.set(index, nextKey);
      nextKey += 1;
    }
  }
  const highestKey = nextKey - 1;
  const views = options.map((option, index) => {
    const key = keyed.get(index) ?? 0;
    let style: OptionStyle = "outlined";
    if (key === 1) {
      style = "primary";
    } else if (options.length >= 3 && key === highestKey) {
      style = "plain";
    }
    return { id: option.id, label: option.label, key, style };
  });
  return views.sort((a, b) => b.key - a.key);
}
