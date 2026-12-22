// @vitest-environment jsdom

import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { buildCardDocument } from "./carddoc";

type Rgb = [number, number, number];

const css = readFileSync(join(dirname(fileURLToPath(import.meta.url)), "style.css"), "utf8");

beforeEach(() => {
  const style = document.createElement("style");
  style.textContent = css;
  document.head.append(style);
});

afterEach(() => {
  document.head.innerHTML = "";
  document.body.innerHTML = "";
});

function token(name: string): string {
  return getComputedStyle(document.documentElement).getPropertyValue(`--${name}`).trim();
}

function render(tag: string, className: string, child?: string): HTMLElement {
  const element = document.createElement(tag);
  element.className = className;
  if (child) {
    element.append(document.createElement(child));
  }
  document.body.append(element);
  return element;
}

function edge(element: HTMLElement): string {
  return getComputedStyle(element).borderTopColor;
}

function parse(value: string): { rgb: Rgb; alpha: number } {
  if (value.startsWith("#")) {
    return { rgb: [1, 3, 5].map((at) => Number.parseInt(value.slice(at, at + 2), 16)) as Rgb, alpha: 1 };
  }
  const [r, g, b, alpha = 1] = value.replace(/^rgba?\(|\)$/g, "").split(",").map(Number);
  return { rgb: [r, g, b], alpha };
}

function over(value: string, under: string): Rgb {
  const { rgb, alpha } = parse(value);
  const base = parse(under).rgb;
  return rgb.map((channel, at) => channel * alpha + base[at] * (1 - alpha)) as Rgb;
}

function luminance(rgb: Rgb): number {
  const [r, g, b] = rgb.map((channel) => {
    const part = channel / 255;
    return part <= 0.04045 ? part / 12.92 : ((part + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

function contrast(front: string, back: string): number {
  const pair = [luminance(over(front, back)), luminance(parse(back).rgb)].sort((a, b) => b - a);
  return (pair[0] + 0.05) / (pair[1] + 0.05);
}

const surfaces = ["bg", "raised", "card", "high"];

describe("contrast", () => {
  it.each(surfaces)("keeps text readable on --%s", (surface) => {
    for (const text of ["text", "muted", "faint"]) {
      expect(contrast(token(text), token(surface)), text).toBeGreaterThanOrEqual(4.5);
    }
  });

  it.each(surfaces)("keeps control edges and focus rings visible on --%s", (surface) => {
    for (const edge of ["edge", "accent"]) {
      expect(contrast(token(edge), token(surface)), edge).toBeGreaterThanOrEqual(3);
    }
  });

  it.each([
    ["div", "input"],
    ["div", "reply"],
    ["button", "btn outlined"],
    ["input", "settings-input"],
    ["select", "settings-select"],
    ["div", "steer-field"],
    ["input", "search-input"],
    ["button", "key-record"],
    ["button", "day-toggle"],
    ["span", "settings-switch-track"],
    ["button", "thread-card"],
  ])("draws a visible edge around %s.%s", (tag, className) => {
    expect(contrast(edge(render(tag, className)), token("card"))).toBeGreaterThanOrEqual(3);
  });

  it.each([
    ["div", "input", "textarea"],
    ["div", "reply", "input"],
    ["div", "steer-field", "input"],
    ["input", "settings-input", undefined],
    ["select", "settings-select", undefined],
    ["input", "search-input", undefined],
  ])("marks focus on %s.%s with a stronger edge", (tag, className, child) => {
    const element = render(tag, className, child);
    const resting = contrast(edge(element), token("card"));
    ((element.firstElementChild ?? element) as HTMLElement).focus();
    expect(contrast(edge(element), token("card"))).toBeGreaterThan(resting + 3);
  });
});

describe("color scheme", () => {
  it("is dark in the app and in the card document", () => {
    expect(getComputedStyle(document.documentElement).getPropertyValue("color-scheme")).toBe("dark");
    const card = new DOMParser().parseFromString(buildCardDocument("", ""), "text/html");
    const styles = [...card.querySelectorAll("style")].map((style) => style.textContent).join("\n");
    document.head.innerHTML = "";
    const style = document.createElement("style");
    style.textContent = styles;
    document.head.append(style);
    expect(getComputedStyle(document.documentElement).getPropertyValue("color-scheme")).toBe("dark");
  });
});
