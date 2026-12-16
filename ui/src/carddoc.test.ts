import { describe, expect, it } from "vitest";

import { buildCardDocument } from "./carddoc";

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
    expect(doc).toContain(".faint { color: #6f7b94");
  });
});
