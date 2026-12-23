import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

import * as limits from "./attachments";
import {
  detectType,
  type DraftAttachment,
  fromBase64,
  isLongPaste,
  pastedTextName,
  roomRefusal,
  sentLine,
  sizeLabel,
  sizeRefusal,
  toBase64,
} from "./attachments";

const bytes = (...values: number[]) => Uint8Array.from(values);
const ascii = (text: string) => new TextEncoder().encode(text);

function item(size: number, mediaType: DraftAttachment["mediaType"] = "text/plain", name = "a.txt"): DraftAttachment {
  return { key: name, name, mediaType, bytes: new Uint8Array(size), pastedText: false };
}

describe("attachment limits", () => {
  it("are the same numbers as in the Rust types", () => {
    const rust = readFileSync("../crates/crewdeck-types/src/attachment.rs", "utf8");
    for (const name of [
      "MAX_ATTACHMENTS",
      "PICTURE_MAX_BYTES",
      "TEXT_MAX_BYTES",
      "MESSAGE_MAX_BYTES",
      "MESSAGE_TEXT_MAX_BYTES",
    ] as const) {
      const value = new RegExp(`const ${name}: usize = ([\\d_]+);`).exec(rust)?.[1];
      expect(Number(value?.replaceAll("_", "")), name).toBe(limits[name]);
    }
  });

  it("refuse one file over its own limit and name the limit", () => {
    expect(sizeRefusal("a.png", "image/png", limits.PICTURE_MAX_BYTES)).toBeNull();
    expect(sizeRefusal("a.png", "image/png", limits.PICTURE_MAX_BYTES + 1)).toBe(
      '"a.png" is 3.6 MB, and a picture can be at most 3.5 MB.',
    );
    expect(sizeRefusal("a.txt", "text/plain", limits.TEXT_MAX_BYTES + 1)).toBe(
      '"a.txt" is 201 KB, and a text file can be at most 200 KB.',
    );
    expect(sizeRefusal("a.txt", "text/plain", 0)).toBe('"a.txt" is empty.');
  });

  it("refuse what does not fit in the message", () => {
    const eight = Array.from({ length: 8 }, () => item(1));
    expect(roomRefusal(eight.slice(1), item(1))).toBeNull();
    expect(roomRefusal(eight, item(1))).toContain("at most 8 attachments");
    expect(roomRefusal([item(200_000), item(200_000)], item(1))).toContain("at most 400 KB of text files");
    const pictures = [item(3_500_000, "image/png"), item(3_500_000, "image/png")];
    expect(roomRefusal(pictures, item(3_000_001, "image/png"))).toContain("at most 10.0 MB of attachments");
  });
});

describe("detectType", () => {
  it("goes by content, not by name", () => {
    expect(detectType(bytes(0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a))).toBe("image/png");
    expect(detectType(bytes(0xff, 0xd8, 0xff, 0xe0))).toBe("image/jpeg");
    expect(detectType(ascii("GIF89a\u0001\u0000"))).toBe("image/gif");
    expect(detectType(ascii("RIFF\u0010\u0000\u0000\u0000WEBPVP8 "))).toBe("image/webp");
    expect(detectType(ascii("GIF89a is a format"))).toBe("text/plain");
    expect(detectType(ascii("RIFFlog WEBP notes"))).toBe("text/plain");
    expect(detectType(ascii("<svg onload='x()'/>"))).toBe("text/plain");
    expect(detectType(ascii("\u001b[31mred\u001b[0m\ttab\r\n"))).toBe("text/plain");
  });

  it("refuses other binary content", () => {
    expect(detectType(bytes(0x25, 0x50, 0x44, 0x46, 0x00))).toBeNull();
    expect(detectType(bytes(0xff, 0xfe, 0x41, 0x00))).toBeNull();
  });
});

describe("long pastes", () => {
  it("start above 2,000 characters or 40 lines", () => {
    expect(isLongPaste("a".repeat(2_000))).toBe(false);
    expect(isLongPaste("a".repeat(2_001))).toBe(true);
    expect(isLongPaste("a\n".repeat(39))).toBe(false);
    expect(isLongPaste("a\n".repeat(40))).toBe(true);
  });

  it("get names that do not repeat", () => {
    const first = item(1, "text/plain", "Pasted text 1.txt");
    const second = item(1, "text/plain", "Pasted text 2.txt");
    expect(pastedTextName([])).toBe("Pasted text 1.txt");
    expect(pastedTextName([first, second])).toBe("Pasted text 3.txt");
    expect(pastedTextName([second])).toBe("Pasted text 1.txt");
  });
});

it("encodes any size and byte", () => {
  const all = Uint8Array.from({ length: 100_003 }, (_, index) => index % 256);
  expect(fromBase64(toBase64(all))).toEqual(all);
});

it("labels sizes and sent messages", () => {
  expect([999, 1_000, 1_001, 3_500_000].map(sizeLabel)).toEqual(["999 B", "1 KB", "2 KB", "3.5 MB"]);
  expect(sentLine("Fix it", [])).toBe("Fix it");
  expect(sentLine("", ["a.png"])).toBe("a.png");
  expect(sentLine("Fix it", ["a.png", "b.txt", "c.txt"])).toBe("Fix it · a.png and 2 more");
});
