/**
 * Tesseract çıktısını okunur hâle getirir:
 * - Satır sonunda tireyle bölünmüş sözcükleri birleştirir.
 * - Aynı paragraftaki satırları tek satıra çeker (OCR satır kırılımları anlamsızdır).
 * - Boş satırla ayrılmış paragrafları korur.
 */
export function cleanText(text) {
  return text
    .replace(/\f/g, '\n\n')
    .replace(/(\p{L})[-­‐][^\S\r\n]*\r?\n[^\S\r\n]*(?=\p{L})/gu, '$1')
    .split(/\r?\n[^\S\r\n]*\r?\n\s*/)
    .map((paragraph) => paragraph.replace(/\s+/g, ' ').trim())
    .filter(Boolean)
    .join('\n\n');
}
