// Independent verification of encrypted PDFs using pdf.js (pdfjs-dist) in Node.
// Usage: node scripts/verify_enc.mjs <file.pdf> <password>
import * as pdfjs from "pdfjs-dist/legacy/build/pdf.mjs";
import { readFileSync } from "node:fs";

const [, , file, password] = process.argv;
const data = new Uint8Array(readFileSync(file));
try {
  const doc = await pdfjs.getDocument({ data, password, useWorkerFetch: false, isEvalSupported: false }).promise;
  const page = await doc.getPage(1);
  const tc = await page.getTextContent();
  const text = tc.items.map((i) => i.str).join("");
  console.log(JSON.stringify({ ok: true, numPages: doc.numPages, text }));
} catch (e) {
  console.log(JSON.stringify({ ok: false, error: String(e && e.name || e) }));
}
