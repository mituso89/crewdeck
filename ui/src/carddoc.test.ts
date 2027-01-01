import { describe, expect, it } from "vitest";

import { buildCardDocument } from "./carddoc";

function styleRules(doc: string): Map<string, Map<string, string>> {
  const css = /<style>([\s\S]*?)<\/style>/.exec(doc)?.[1] ?? "";
  const rules = new Map<string, Map<string, string>>();
  for (const [, selectors, body] of css.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
    const declarations = new Map<string, string>();
    for (const declaration of body.split(";")) {
      const colon = declaration.indexOf(":");
      if (colon > 0) {
        declarations.set(declaration.slice(0, colon).trim(), declaration.slice(colon + 1).trim());
      }
    }
    for (const selector of selectors.split(",")) {
      rules.set(selector.trim(), declarations);
    }
  }
  return rules;
}

describe("buildCardDocument", () => {
  const doc = buildCardDocument("<p>hello</p>", "data:font/woff2;base64,AAAA");

  it("carries the strict CSP meta without script allowance", () => {
    expect(doc).toContain('http-equiv="Content-Security-Policy"');
    expect(doc).toContain("default-src 'none'");
    expect(doc).toContain("style-src 'unsafe-inline'");
    expect(doc).not.toContain("script-src");
    expect(doc).not.toContain("allow-scripts");
  });

  it("embeds the font as a data url", () => {
    expect(doc).toContain("src: url(data:font/woff2;base64,AAAA)");
  });

  it("includes the body html", () => {
    expect(doc).toContain("<body><p>hello</p></body>");
  });

  it("styles faint paragraphs", () => {
    expect(doc).toContain(".faint { color: #7b87a1");
  });

  it("shows links in the accent color instead of the browser default blue", () => {
    const link = styleRules(doc).get("a");
    expect(link?.get("color")).toBe("#7fdcff");
  });

  it("sets code in a monospace font", () => {
    const code = styleRules(doc).get("code");
    expect(code?.get("font-family")).toMatch(/monospace$/);
  });

  it("wraps preformatted commands without losing their spacing", () => {
    const pre = styleRules(doc).get("pre");
    expect(pre?.get("white-space")).toBe("pre-wrap");
    expect(pre?.get("overflow-wrap")).toBe("anywhere");
  });

  it("sets a warning apart from the other text", () => {
    const rules = styleRules(doc);
    expect(rules.get(".warning")?.get("color")).toBe("#ffa257");
    expect(rules.get("body")?.get("color")).not.toBe("#ffa257");
  });

  it("keeps plain-text line breaks visible inside the card document", () => {
    const body = styleRules(doc).get("body");
    expect(body?.get("white-space")).toBe("pre-line");
  });

  it("keeps body text clear of the right edge and the scrollbar", () => {
    const body = styleRules(doc).get("body");
    expect(body?.get("padding")).toBe("0 16px 40px 0");
  });
});
