import { lightFetch } from '../http-client.js';
import { AppError } from '../errors.js';

/**
 * DeepL API (isteğe bağlı). Ücretsiz anahtarlar ":fx" ile biter ve api-free uç noktasını kullanır.
 * Ücretsiz planda aylık 500.000 karakter sınırı vardır; sınır dolunca üst katman Google'a/çevrimdışına düşer.
 */
const TARGET_MAP = { en: 'EN-US', pt: 'PT-BR', zh: 'ZH-HANS' };

export async function deeplTranslate({ text, from = 'auto', to, apiKey, timeoutMs = 3500, fetchImpl = lightFetch }) {
  if (!apiKey) throw new AppError('DeepL API anahtarı ayarlanmamış', { status: 400, code: 'no_api_key' });

  const host = apiKey.endsWith(':fx') ? 'api-free.deepl.com' : 'api.deepl.com';
  const body = {
    text: [text],
    target_lang: TARGET_MAP[to] || to.toUpperCase(),
  };
  if (from && from !== 'auto') body.source_lang = from.toUpperCase();

  const res = await fetchImpl(`https://${host}/v2/translate`, {
    method: 'POST',
    headers: {
      Authorization: `DeepL-Auth-Key ${apiKey}`,
      'Content-Type': 'application/json',
    },
    body: JSON.stringify(body),
    signal: AbortSignal.timeout(timeoutMs),
  });

  if (!res.ok) {
    const code = res.status === 456 ? 'quota_exceeded' : res.status === 403 ? 'invalid_api_key' : 'online_failed';
    throw new AppError(`DeepL isteği başarısız (HTTP ${res.status})`, { status: 502, code });
  }

  const data = await res.json();
  const first = data.translations?.[0];
  if (!first?.text) throw new AppError('DeepL boş bir çeviri döndürdü', { status: 502, code: 'online_failed' });

  return {
    translation: first.text,
    from: (first.detected_source_language || from).toLowerCase(),
    to,
    dictionary: [],
    provider: 'deepl',
  };
}
