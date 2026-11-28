import { lightFetch } from '../http-client.js';
import { AppError } from '../errors.js';

/**
 * Google Translate'in anahtarsız (resmi olmayan, "gtx" istemcisi) uç noktası.
 * Ücretsiz ve kotasızdır; ancak resmi bir API değildir, çok yoğun kullanımda geçici olarak
 * engellenebilir. Hata olursa üst katman çevrimdışı motora geçer.
 */
const ENDPOINT = 'https://translate.googleapis.com/translate_a/single';

export async function googleTranslate({ text, from = 'auto', to, dictionary = false, timeoutMs = 3500, fetchImpl = lightFetch }) {
  const params = new URLSearchParams([
    ['client', 'gtx'],
    ['sl', from],
    ['tl', to],
    ['dt', 't'], // çeviri
    ['dj', '1'], // nesne biçiminde JSON
  ]);
  // Sözlük eklentisi açıksa: kelime türleri ve her karşılığın geri çevirileri (eş anlamlılar).
  if (dictionary) params.append('dt', 'bd');

  const res = await fetchImpl(`${ENDPOINT}?${params}`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/x-www-form-urlencoded;charset=UTF-8' },
    body: new URLSearchParams({ q: text }).toString(),
    signal: AbortSignal.timeout(timeoutMs),
  });

  if (!res.ok) {
    throw new AppError(`Google çeviri isteği başarısız (HTTP ${res.status})`, {
      status: 502,
      code: res.status === 429 ? 'rate_limited' : 'online_failed',
    });
  }

  const data = await res.json();
  const translation = (data.sentences || [])
    .map((s) => s.trans)
    .filter((s) => typeof s === 'string')
    .join('');

  if (!translation) {
    throw new AppError('Google boş bir çeviri döndürdü', { status: 502, code: 'online_failed' });
  }

  const dict = dictionary
    ? (data.dict || []).map((d) => ({
        pos: d.pos || '',
        terms: (d.entry || []).slice(0, 8).map((e) => ({
          word: e.word,
          synonyms: (e.reverse_translation || []).slice(0, 5),
          score: typeof e.score === 'number' ? e.score : null,
        })),
      }))
    : [];

  return {
    translation,
    from: data.src || from,
    to,
    dictionary: dict.filter((d) => d.terms.length),
    provider: 'google',
  };
}
