// Turns plain text into a PDF (US Letter, Helvetica 12 pt). Lines are not wrapped,
// and only Latin-1 characters can be drawn.

// The signature box goes on this line of the document.
export const ANCHOR = '_______________';

const PER_PAGE = 36; // 18 pt line spacing, 1 inch margins

export function textToPdf(text) {
  const lines = text.replace(/\r/g, '').replace(/\t/g, '    ').replace(/\n+$/, '').split('\n');
  lines.forEach((line, i) => {
    if (/[^\x20-\x7e\xa0-\xff]/.test(line)) {
      throw new Error(`line ${i + 1}: unsupported character`);
    }
    if (line.length > 80) throw new Error(`line ${i + 1}: longer than 80 characters`);
  });
  const pages = [];
  for (let i = 0; i < lines.length; i += PER_PAGE) pages.push(lines.slice(i, i + PER_PAGE));

  // Objects 1-3 are catalog, page tree and font; then a page and its content per page.
  const kids = pages.map((_, i) => `${4 + 2 * i} 0 R`).join(' ');
  const objects = [
    '<< /Type /Catalog /Pages 2 0 R >>',
    `<< /Type /Pages /Count ${pages.length} /Kids [${kids}] >>`,
    '<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>',
  ];
  pages.forEach((page, i) => {
    const shown = page.map((line) => `(${line.replace(/[\\()]/g, '\\$&')}) Tj T*`).join('\n');
    const content = `BT /F1 12 Tf 18 TL 72 708 Td\n${shown}\nET`;
    objects.push(
      '<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] '
        + `/Resources << /Font << /F1 3 0 R >> >> /Contents ${5 + 2 * i} 0 R >>`,
      `<< /Length ${content.length} >>\nstream\n${content}\nendstream`,
    );
  });

  let pdf = '%PDF-1.4\n';
  let xref = `xref\n0 ${objects.length + 1}\n0000000000 65535 f \n`;
  objects.forEach((object, i) => {
    xref += `${String(pdf.length).padStart(10, '0')} 00000 n \n`;
    pdf += `${i + 1} 0 obj\n${object}\nendobj\n`;
  });
  const start = pdf.length;
  pdf += `${xref}trailer\n<< /Size ${objects.length + 1} /Root 1 0 R >>\n`
    + `startxref\n${start}\n%%EOF\n`;
  return Buffer.from(pdf, 'latin1');
}
