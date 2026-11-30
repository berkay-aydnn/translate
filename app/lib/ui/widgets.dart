import 'package:material_ui/material_ui.dart';

import '../api/daemon_client.dart';
import '../languages.dart';
import 'theme.dart';

String languageName(String code) => code == 'auto' ? 'Otomatik algıla' : (languages[code] ?? code.toUpperCase());

/// Kullanıcının uygulama içinde giderebileceği hatalar için kısa açıklama,
/// düğme metni ve hedef sekme (ana pencere dizini ile `--tab=` adı).
({String message, String action, int tab, String tabName})? errorHint(Object? error) {
  if (error is! DaemonException) return null;
  ({String message, String action, int tab, String tabName}) packs(String message) =>
      (message: message, action: 'Dil paketlerini aç', tab: 2, tabName: 'paketler');
  return switch (error.code) {
    'no_pack' => packs('Bu çeviri için gereken çevrimdışı dil paketi kurulu değil.'),
    'unavailable' => packs('Çevrimiçi çeviri yapılamadı ve gereken dil paketi kurulu değil.'),
    'no_api_key' => (message: 'Çevrimiçi çeviri için API anahtarı gerekli.', action: 'Ayarları aç', tab: 4, tabName: 'ayarlar'),
    'plugin_disabled' => (message: 'Ekrandan çeviri kapalı.', action: 'Eklentileri aç', tab: 3, tabName: 'eklentiler'),
    _ => null,
  };
}

const _posLabels = {
  'noun': 'isim',
  'verb': 'fiil',
  'adjective': 'sıfat',
  'adverb': 'zarf',
  'pronoun': 'zamir',
  'preposition': 'edat',
  'conjunction': 'bağlaç',
  'interjection': 'ünlem',
  'abbreviation': 'kısaltma',
  'numeral': 'sayı',
  'determiner': 'belirteç',
  'phrase': 'deyim',
};

/// Çevrimiçi / çevrimdışı göstergesi: renkli nokta + kısa etiket.
class EngineBadge extends StatelessWidget {
  const EngineBadge({super.key, required this.online, this.reason});
  final bool online;
  final String? reason;

  @override
  Widget build(BuildContext context) {
    final color = online ? AppTheme.online : AppTheme.offline;
    final label = online ? 'Çevrimiçi' : (reason != null ? 'Yerel model' : 'Çevrimdışı');
    final badge = Container(
      padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 3),
      decoration: BoxDecoration(
        color: color.withValues(alpha: 0.12),
        borderRadius: BorderRadius.circular(20),
      ),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          Container(width: 6, height: 6, decoration: BoxDecoration(color: color, shape: BoxShape.circle)),
          const SizedBox(width: 6),
          Text(label, style: TextStyle(fontSize: 12, fontWeight: FontWeight.w600, color: color)),
        ],
      ),
    );
    return Tooltip(
      message: reason != null
          ? 'İnternete ulaşılamadı, yerel model kullanıldı.'
          : online
          ? 'Çevrimiçi çeviri'
          : 'Yerel model (internet kullanılmadı)',
      child: badge,
    );
  }
}

/// Dil seçici: dil adını gösteren sade bir düğme; tıklanınca kaydırılabilir menü açar.
class LanguageButton extends StatelessWidget {
  const LanguageButton({
    super.key,
    required this.value,
    required this.onChanged,
    this.auto = false,
    this.enabled = true,
    this.dense = false,
  });

  final String? value;
  final ValueChanged<String> onChanged;
  final bool auto, enabled, dense;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final codes = [if (auto) 'auto', ...languages.keys, if (value != null && value != 'auto' && !languages.containsKey(value)) value!];
    return PopupMenuButton<String>(
      enabled: enabled,
      tooltip: 'Dil seç',
      initialValue: value,
      onSelected: onChanged,
      constraints: const BoxConstraints(maxHeight: 360, minWidth: 180),
      position: PopupMenuPosition.under,
      itemBuilder: (_) => [
        for (final code in codes)
          PopupMenuItem(
            value: code,
            height: 38,
            child: Row(
              children: [
                Expanded(child: Text(languageName(code))),
                if (code == value) Icon(Icons.check, size: 16, color: scheme.primary),
              ],
            ),
          ),
      ],
      child: Container(
        padding: EdgeInsets.symmetric(horizontal: dense ? 8 : 12, vertical: dense ? 4 : 8),
        decoration: BoxDecoration(
          borderRadius: BorderRadius.circular(AppTheme.radiusSmall),
          color: dense ? Colors.transparent : scheme.surfaceContainer,
        ),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            Text(
              value == null ? 'Dil seç' : languageName(value!),
              style: TextStyle(
                fontWeight: FontWeight.w600,
                fontSize: dense ? 13 : 14,
                color: enabled ? scheme.onSurface : scheme.onSurfaceVariant,
              ),
            ),
            const SizedBox(width: 2),
            Icon(Icons.expand_more, size: 18, color: scheme.onSurfaceVariant),
          ],
        ),
      ),
    );
  }
}

/// Sözlük modu sonuçları: kelime türü başlığı + karşılıklar (eş anlamlılar silik).
class DictionaryView extends StatelessWidget {
  const DictionaryView({super.key, required this.groups, required this.onCopy});
  final List<DictionaryGroup> groups;
  final ValueChanged<String> onCopy;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final scheme = theme.colorScheme;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        for (final group in groups) ...[
          const SizedBox(height: 14),
          Text(
            (_posLabels[group.pos] ?? group.pos).replaceAll('i', 'İ').replaceAll('ı', 'I').toUpperCase(),
            style: theme.textTheme.labelSmall?.copyWith(color: scheme.primary),
          ),
          const SizedBox(height: 6),
          Wrap(
            spacing: 6,
            runSpacing: 6,
            children: [
              for (final term in group.terms)
                Tooltip(
                  message: term.synonyms.isEmpty ? 'Kopyala' : term.synonyms.join(', '),
                  child: InkWell(
                    borderRadius: BorderRadius.circular(8),
                    onTap: () => onCopy(term.word),
                    child: Container(
                    padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 5),
                    decoration: BoxDecoration(
                      color: scheme.surfaceContainer,
                      borderRadius: BorderRadius.circular(8),
                    ),
                    child: Text.rich(
                      TextSpan(
                        children: [
                          TextSpan(text: term.word, style: const TextStyle(fontWeight: FontWeight.w600)),
                          if (term.synonyms.isNotEmpty)
                            TextSpan(
                              text: '  ${term.synonyms.take(2).join(', ')}',
                              style: TextStyle(color: scheme.onSurfaceVariant, fontSize: 12),
                            ),
                        ],
                      ),
                    ),
                    ),
                  ),
                ),
            ],
          ),
        ],
      ],
    );
  }
}

/// Sayfa başlığı: başlık, kısa açıklama ve sağda eylemler.
class PageHeader extends StatelessWidget {
  const PageHeader({super.key, required this.title, this.subtitle, this.actions = const []});
  final String title;
  final String? subtitle;
  final List<Widget> actions;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return Padding(
      padding: const EdgeInsets.only(bottom: 18),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.end,
        children: [
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(title, style: theme.textTheme.headlineSmall?.copyWith(fontWeight: FontWeight.w700, letterSpacing: -0.4)),
                if (subtitle != null) ...[
                  const SizedBox(height: 4),
                  Text(subtitle!, style: theme.textTheme.bodyMedium?.copyWith(color: theme.colorScheme.onSurfaceVariant)),
                ],
              ],
            ),
          ),
          ...actions,
        ],
      ),
    );
  }
}

/// Boş liste / hata yerine gösterilen ortalanmış durum.
class EmptyState extends StatelessWidget {
  const EmptyState({super.key, required this.icon, required this.title, this.message, this.action});
  final IconData icon;
  final String title;
  final String? message;
  final Widget? action;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final scheme = theme.colorScheme;
    return Center(
      child: Padding(
        padding: const EdgeInsets.all(32),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            Container(
              padding: const EdgeInsets.all(14),
              decoration: BoxDecoration(color: scheme.surfaceContainer, shape: BoxShape.circle),
              child: Icon(icon, size: 28, color: scheme.onSurfaceVariant),
            ),
            const SizedBox(height: 14),
            Text(title, style: theme.textTheme.titleMedium),
            if (message != null) ...[
              const SizedBox(height: 6),
              Text(message!, textAlign: TextAlign.center, style: TextStyle(color: scheme.onSurfaceVariant)),
            ],
            if (action != null) ...[const SizedBox(height: 14), action!],
          ],
        ),
      ),
    );
  }
}

/// Bölüm başlığı (ayarlar ve paketler sayfasındaki gruplar için).
class SectionLabel extends StatelessWidget {
  const SectionLabel(this.text, {super.key});
  final String text;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return Padding(
      padding: const EdgeInsets.fromLTRB(4, 18, 4, 8),
      child: Text(text.toUpperCase(), style: theme.textTheme.labelSmall?.copyWith(color: theme.colorScheme.onSurfaceVariant)),
    );
  }
}

/// "5 dk önce" biçiminde göreli zaman.
String relativeTime(DateTime? time) {
  if (time == null) return '';
  final d = DateTime.now().difference(time);
  if (d.inSeconds < 60) return 'şimdi';
  if (d.inMinutes < 60) return '${d.inMinutes} dk önce';
  if (d.inHours < 24) return '${d.inHours} sa önce';
  if (d.inDays < 7) return '${d.inDays} gün önce';
  return '${time.day.toString().padLeft(2, '0')}.${time.month.toString().padLeft(2, '0')}.${time.year}';
}

const _trAlphabet = 'aâbcçdefgğhıiîjklmnoöprsştuûüvwxyz';

/// Türk alfabesine göre karşılaştırma (Ç, Ğ, İ, Ö, Ş, Ü doğru yerde).
int compareTr(String a, String b) {
  int key(String ch) {
    final lower = ch == 'I' ? 'ı' : ch == 'İ' ? 'i' : ch.toLowerCase();
    final i = _trAlphabet.indexOf(lower);
    return i >= 0 ? i : 100 + lower.codeUnitAt(0);
  }

  final n = a.length < b.length ? a.length : b.length;
  for (var i = 0; i < n; i++) {
    final d = key(a[i]) - key(b[i]);
    if (d != 0) return d;
  }
  return a.length - b.length;
}
