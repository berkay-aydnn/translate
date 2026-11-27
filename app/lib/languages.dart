import 'package:material_ui/material_ui.dart';

const languages = {
  'tr': 'Türkçe',
  'en': 'İngilizce',
  'de': 'Almanca',
  'fr': 'Fransızca',
  'es': 'İspanyolca',
  'it': 'İtalyanca',
  'ru': 'Rusça',
  'ar': 'Arapça',
  'ja': 'Japonca',
  'zh': 'Çince',
  'pt': 'Portekizce',
  'nl': 'Felemenkçe',
  'pl': 'Lehçe',
  'uk': 'Ukraynaca',
  'ko': 'Korece',
  'fa': 'Farsça',
  'el': 'Yunanca',
  'sv': 'İsveççe',
  'da': 'Danca',
  'fi': 'Fince',
  'cs': 'Çekçe',
  'ro': 'Rumence',
  'hu': 'Macarca',
  'id': 'Endonezce',
};

List<DropdownMenuItem<String>> languageItems(
  String? current, {
  bool auto = false,
}) {
  final choices = {
    if (auto) 'auto': 'Otomatik algıla',
    ...languages,
    if (current != null && current != 'auto' && !languages.containsKey(current))
      current: current,
  };
  return [
    for (final entry in choices.entries)
      DropdownMenuItem(value: entry.key, child: Text(entry.value)),
  ];
}
