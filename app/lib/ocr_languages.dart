/// Tesseract dil kodlarının Türkçe adları. Bilinmeyen kod olduğu gibi gösterilir.
const ocrLanguageNames = <String, String>{
  'afr': 'Afrikaanca',
  'ara': 'Arapça',
  'aze': 'Azerbaycan Türkçesi',
  'aze_cyrl': 'Azerbaycan Türkçesi (Kiril)',
  'bel': 'Belarusça',
  'ben': 'Bengalce',
  'bos': 'Boşnakça',
  'bul': 'Bulgarca',
  'cat': 'Katalanca',
  'ces': 'Çekçe',
  'chi_sim': 'Çince (basitleştirilmiş)',
  'chi_tra': 'Çince (geleneksel)',
  'cym': 'Galce',
  'dan': 'Danca',
  'deu': 'Almanca',
  'ell': 'Yunanca',
  'eng': 'İngilizce',
  'epo': 'Esperanto',
  'est': 'Estonca',
  'eus': 'Baskça',
  'fas': 'Farsça',
  'fin': 'Fince',
  'fra': 'Fransızca',
  'gle': 'İrlandaca',
  'glg': 'Galiçyaca',
  'grc': 'Eski Yunanca',
  'heb': 'İbranice',
  'hin': 'Hintçe',
  'hrv': 'Hırvatça',
  'hun': 'Macarca',
  'hye': 'Ermenice',
  'ind': 'Endonezce',
  'isl': 'İzlandaca',
  'ita': 'İtalyanca',
  'jpn': 'Japonca',
  'kat': 'Gürcüce',
  'kaz': 'Kazakça',
  'kir': 'Kırgızca',
  'kmr': 'Kürtçe (Kurmanci)',
  'kor': 'Korece',
  'lat': 'Latince',
  'lav': 'Letonca',
  'lit': 'Litvanca',
  'mkd': 'Makedonca',
  'msa': 'Malayca',
  'nld': 'Felemenkçe',
  'nor': 'Norveççe',
  'pol': 'Lehçe',
  'por': 'Portekizce',
  'ron': 'Rumence',
  'rus': 'Rusça',
  'slk': 'Slovakça',
  'slv': 'Slovence',
  'spa': 'İspanyolca',
  'sqi': 'Arnavutça',
  'srp': 'Sırpça',
  'srp_latn': 'Sırpça (Latin)',
  'swa': 'Svahili',
  'swe': 'İsveççe',
  'tam': 'Tamilce',
  'tat': 'Tatarca',
  'tgk': 'Tacikçe',
  'tha': 'Tayca',
  'tur': 'Türkçe',
  'uig': 'Uygurca',
  'ukr': 'Ukraynaca',
  'urd': 'Urduca',
  'uzb': 'Özbekçe',
  'uzb_cyrl': 'Özbekçe (Kiril)',
  'vie': 'Vietnamca',
};

String ocrLanguageName(String code) => ocrLanguageNames[code] ?? code;

// Kodlar kabuk komutuna yazıldığı için yalnız beklenen biçim kabul edilir.
final _packageCode = RegExp(r'^[A-Za-z][A-Za-z_]*$');

/// Verilen diller için dağıtıma göre kurulum komutları.
({String fedora, String debian}) ocrInstallCommands(
  Iterable<String> codes, {
  bool tesseract = false,
}) {
  final valid = codes.where(_packageCode.hasMatch).toList();
  return (
    fedora: [
      'sudo dnf install',
      if (tesseract) 'tesseract',
      for (final code in valid) 'tesseract-langpack-$code',
    ].join(' '),
    debian: [
      'sudo apt install',
      if (tesseract) 'tesseract-ocr',
      for (final code in valid) 'tesseract-ocr-${code.toLowerCase().replaceAll('_', '-')}',
    ].join(' '),
  );
}
