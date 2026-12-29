// Names that tell one send from another.
const two = (n) => String(n).padStart(2, '0');

// Local time as MMDD-HHMMSS.
export const sendTag = (date) => `${two(date.getMonth() + 1)}${two(date.getDate())}-`
  + `${two(date.getHours())}${two(date.getMinutes())}${two(date.getSeconds())}`;

export function fileNames(signer, tag) {
  const who = signer.normalize('NFKC').toLowerCase()
    .replace(/[^\p{L}\p{N}]+/gu, '-').replace(/^-|-$/g, '') || 'signer';
  return Object.fromEntries(['signed', 'certificate', 'combined']
    .map((kind) => [kind, `${who}_${tag}_${kind}.pdf`]));
}
