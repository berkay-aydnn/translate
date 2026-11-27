/**
 * Çevrimdışı mod için hafif dil tahmini. Çevrimiçi motor kaynak dili kendisi algılar;
 * bu fonksiyon yalnızca yerel modelle çeviri yapılırken ve kaynak dil "auto" ise kullanılır.
 *
 * Amaç her dili tanımak değil, kurulu paketlerin kaynak dilleri arasından en olası olanı seçmektir.
 */

const SIGNALS = {
  tr: {
    chars: /[çğışöüÇĞİŞÖÜ]/g,
    words: ['ve', 'bir', 'bu', 'için', 'ile', 'da', 'de', 'ne', 'çok', 'daha', 'gibi', 'ama', 'olarak',
      'ben', 'sen', 'biz', 'siz', 'onlar', 'değil', 'var', 'yok', 'mi', 'mı', 'mu', 'mü', 'şey', 'kadar',
      'sonra', 'önce', 'nasıl', 'neden', 'evet', 'hayır', 'merhaba', 'teşekkür', 'ederim', 'olan', 'her',
      'şu', 'çünkü', 'eğer', 'ise', 'veya', 'hem', 'diye', 'bunu', 'şimdi', 'artık', 'bile'],
  },
  en: {
    chars: null,
    words: ['the', 'and', 'is', 'are', 'of', 'to', 'in', 'that', 'it', 'you', 'for', 'with', 'on', 'this',
      'was', 'be', 'have', 'not', 'what', 'how', 'why', 'hello', 'thanks', 'please', 'i', 'we', 'they',
      'he', 'she', 'a', 'an', 'or', 'but', 'from', 'by', 'at', 'as', 'will', 'can', 'do', 'does', 'my', 'your'],
  },
  de: {
    chars: /[äöüßÄÖÜ]/g,
    words: ['der', 'die', 'das', 'und', 'ist', 'nicht', 'ich', 'sie', 'es', 'mit', 'auf', 'für', 'ein', 'eine', 'zu', 'den'],
  },
  fr: {
    chars: /[éèêàùâîôûœ]/g,
    words: ['le', 'la', 'les', 'et', 'est', 'un', 'une', 'des', 'du', 'pour', 'pas', 'que', 'qui', 'dans', 'je', 'vous', 'nous'],
  },
  es: {
    chars: /[ñáéíóú¿¡]/g,
    words: ['el', 'la', 'los', 'las', 'y', 'es', 'un', 'una', 'que', 'de', 'en', 'por', 'para', 'con', 'no', 'yo', 'usted'],
  },
};

const SCRIPT_HINTS = [
  ['ru', /[Ѐ-ӿ]/g],
  ['ar', /[؀-ۿ]/g],
  ['el', /[Ͱ-Ͽ]/g],
  ['ja', /[぀-ヿ]/g],
  ['zh', /[一-鿿]/g],
  ['ko', /[가-힯]/g],
];

export function detectLanguage(text, candidates = ['en', 'tr']) {
  const sample = text.slice(0, 2000);
  if (candidates.length === 1) return candidates[0];

  for (const [lang, re] of SCRIPT_HINTS) {
    const hits = (sample.match(re) || []).length;
    if (hits > sample.length * 0.2 && candidates.includes(lang)) return lang;
  }

  const tokens = sample.toLowerCase().match(/\p{L}+/gu) || [];
  let best = candidates.includes('en') ? 'en' : candidates[0];
  let bestScore = 0;

  for (const lang of candidates) {
    const sig = SIGNALS[lang];
    if (!sig) continue;
    const words = new Set(sig.words);
    let score = tokens.reduce((n, t) => n + (words.has(t) ? 1 : 0), 0);
    if (sig.chars) score += (sample.match(sig.chars) || []).length * 1.5;
    if (score > bestScore) {
      best = lang;
      bestScore = score;
    }
  }
  return best;
}
