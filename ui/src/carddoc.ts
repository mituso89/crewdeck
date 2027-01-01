export function buildCardDocument(bodyHtml: string, fontDataUrl: string): string {
  return `<!DOCTYPE html>
<html>
<head>
<meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; img-src data:; font-src data:">
<style>
@font-face {
  font-family: "IBM Plex Sans";
  font-style: normal;
  font-weight: 400;
  font-display: swap;
  src: url(${fontDataUrl}) format("woff2");
}
:root { color-scheme: dark; }
html, body { margin: 0; padding: 0; background: transparent; }
html { scrollbar-width: thin; scrollbar-color: rgba(150,180,255,.26) transparent; }
::-webkit-scrollbar { width: 6px; }
::-webkit-scrollbar-track { background: transparent; }
::-webkit-scrollbar-thumb { background: rgba(150,180,255,.26); border-radius: 3px; }
body { box-sizing: border-box; padding: 0 16px 40px 0; white-space: pre-line; font-family: "IBM Plex Sans", sans-serif; font-size: 14px; line-height: 1.45; color: #98a4bd; }
p { margin: 0; overflow-wrap: anywhere; }
p + p, p + pre { margin-top: 8px; }
dl { margin: 0; }
dt { color: #e9eef8; font-weight: 500; }
dd { margin: 2px 0 8px; }
ul { margin: 4px 0 8px 18px; padding: 0; }
li { margin: 2px 0; overflow-wrap: anywhere; }
.warning { color: #ffa257; }
.faint { color: #7b87a1; margin-top: 4px; }
a { color: #7fdcff; text-decoration-color: rgba(127,220,255,.4); text-underline-offset: 2px; }
code { font-size: 12.5px; color: #e9eef8; font-family: "IBM Plex Mono", ui-monospace, monospace; }
pre { margin: 0 0 8px; padding: 8px 10px; border-radius: 8px; background: rgba(150,180,255,.07); white-space: pre-wrap; overflow-wrap: anywhere; }
</style>
</head>
<body>${bodyHtml}</body>
</html>`;
}
