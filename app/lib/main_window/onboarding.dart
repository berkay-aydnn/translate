import 'package:material_ui/material_ui.dart';

import '../api/daemon_client.dart';
import '../ui/widgets.dart';

typedef PackPlan = ({
  /// İndirilmesi gereken paketler (yinelemesiz, indirme sırasıyla).
  List<LanguagePack> download,

  /// Katalogda yolu bulunamayan yönler.
  List<({String from, String to})> unavailable,
});

/// A→B ve B→A için gereken paketler. Daemon'un yol kuralıyla aynıdır:
/// doğrudan paket, yoksa İngilizce üzerinden; dil kodları birebir eşleşir.
PackPlan planPacks(
  String a,
  String b,
  List<LanguagePack> catalog,
  List<LanguagePack> installed,
) {
  final download = <String, LanguagePack>{};
  final unavailable = <({String from, String to})>[];
  LanguagePack? find(List<LanguagePack> packs, String from, String to) =>
      packs.where((p) => p.from == from && p.to == to).firstOrNull;
  if (a == b) return (download: const [], unavailable: const []);
  for (final (from, to) in [(a, b), (b, a)]) {
    if (find(installed, from, to) != null) continue;
    final pivot = [if (from != 'en' && to != 'en') ...[(from, 'en'), ('en', to)]];
    if (pivot.isNotEmpty && pivot.every((s) => find(installed, s.$1, s.$2) != null)) continue;
    var steps = [(from, to)];
    if (find(catalog, from, to) == null) steps = pivot;
    final missing = [
      for (final (f, t) in steps)
        if (find(installed, f, t) == null) (find(catalog, f, t), f, t),
    ];
    if (steps.isEmpty || missing.any((m) => m.$1 == null)) {
      unavailable.add((from: from, to: to));
      continue;
    }
    for (final (pack, f, t) in missing) {
      download['$f-$t'] = pack!;
    }
  }
  return (download: download.values.toList(), unavailable: unavailable);
}

String formatSize(num bytes) => '${(bytes / 1000000).toStringAsFixed(0)} MB';

String totalSizeText(List<LanguagePack> packs) {
  final known = [for (final p in packs) ?p.size];
  if (known.isEmpty) return 'Toplam boyut bilinmiyor';
  final total = formatSize(known.fold<num>(0, (a, b) => a + b));
  return known.length == packs.length ? 'Toplam $total' : 'Toplam en az $total';
}

/// Karşılama indirmesinin durumu; sekme değişse de ana pencerede yaşar.
class PackSetup {
  bool started = false, running = false;
  List<LanguagePack> queue = [];
  final done = <String>{};
  final failed = <String, String>{};
  String? current, error;

  void reset() {
    queue = [];
    done.clear();
    failed.clear();
    error = null;
  }
}

/// İlk açılışta (kurulu paket yokken) gösterilen karşılama kartı.
class WelcomeCard extends StatelessWidget {
  const WelcomeCard({
    super.key,
    required this.first,
    required this.second,
    required this.onFirst,
    required this.onSecond,
    required this.setup,
    required this.plan,
    required this.progress,
    required this.catalogLoading,
    required this.catalogError,
    required this.onRetryCatalog,
    required this.onDownload,
    required this.onDismiss,
  });

  final String first, second;
  final ValueChanged<String> onFirst, onSecond;
  final PackSetup setup;

  /// `null`: katalog henüz alınmadı.
  final PackPlan? plan;
  final Map<String, PackProgress> progress;
  final bool catalogLoading;
  final String? catalogError;
  final VoidCallback onRetryCatalog, onDownload, onDismiss;

  String _name(String from, String to) => '${languageName(from)} → ${languageName(to)}';

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final scheme = theme.colorScheme;
    final muted = TextStyle(fontSize: 13, color: scheme.onSurfaceVariant);
    final errorStyle = TextStyle(fontSize: 13, color: scheme.error);
    final plan = this.plan;
    final showQueue = setup.running || setup.failed.isNotEmpty;
    final packs = showQueue ? setup.queue : plan?.download ?? const <LanguagePack>[];

    Widget picker(String label, String value, ValueChanged<String> onChanged) => Row(
      mainAxisSize: MainAxisSize.min,
      children: [
        Text(label, style: muted),
        const SizedBox(width: 8),
        Flexible(child: LanguageButton(value: value, enabled: !setup.running, onChanged: onChanged)),
      ],
    );

    return Card(
      child: Padding(
        padding: const EdgeInsets.all(16),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text('Çevirmeye başlamak için dil paketi indirin', style: theme.textTheme.titleMedium),
            const SizedBox(height: 4),
            Text('Paketler bir kez indirilir; sonrasında internet olmadan da çeviri yapılır.', style: muted),
            const SizedBox(height: 12),
            Wrap(
              spacing: 16,
              runSpacing: 8,
              children: [picker('Hedef dil', first, onFirst), picker('İkinci dil', second, onSecond)],
            ),
            const SizedBox(height: 12),
            if (first == second)
              Text('Birbirinden farklı iki dil seçin.', style: errorStyle)
            else if (plan == null && !showQueue) ...[
              if (catalogError != null) ...[
                Text('Paket listesi alınamadı. İnternet bağlantınızı kontrol edin.\n$catalogError', style: errorStyle),
                const SizedBox(height: 8),
                OutlinedButton(onPressed: catalogLoading ? null : onRetryCatalog, child: const Text('Yeniden dene')),
              ] else ...[
                Text('Paket listesi alınıyor…', style: muted),
                const SizedBox(height: 6),
                const LinearProgressIndicator(),
              ],
            ] else ...[
              for (final direction in plan?.unavailable ?? const <({String from, String to})>[])
                Text('${_name(direction.from, direction.to)} için çevrimdışı paket yok.', style: errorStyle),
              for (final pack in packs) _packRow(context, pack),
              if (packs.isNotEmpty) ...[
                const SizedBox(height: 6),
                Text(totalSizeText(packs), style: muted),
              ],
            ],
            if (setup.error != null) ...[
              const SizedBox(height: 8),
              Text(setup.error!, style: errorStyle),
            ],
            if (setup.failed.isNotEmpty && !setup.running) ...[
              const SizedBox(height: 8),
              Text('Bazı paketler indirilemedi. İnternet bağlantınızı kontrol edip yeniden deneyin.', style: errorStyle),
            ],
            const SizedBox(height: 14),
            Wrap(
              spacing: 8,
              runSpacing: 8,
              children: [
                FilledButton.icon(
                  onPressed: setup.running || first == second || (plan?.download.isEmpty ?? true) ? null : onDownload,
                  icon: const Icon(Icons.download, size: 18),
                  label: Text(setup.running ? 'İndiriliyor…' : setup.failed.isNotEmpty ? 'Yeniden dene' : 'İndir'),
                ),
                TextButton(onPressed: onDismiss, child: const Text('Şimdi değil')),
              ],
            ),
          ],
        ),
      ),
    );
  }

  Widget _packRow(BuildContext context, LanguagePack pack) {
    final scheme = Theme.of(context).colorScheme;
    final active = setup.running && setup.current == pack.id;
    final failure = setup.failed[pack.id];
    final value = progress[pack.id];
    final total = value?.total;
    final status = setup.done.contains(pack.id)
        ? 'İndirildi'
        : failure != null
        ? 'Başarısız: $failure'
        : active
        ? (value != null && total != null && total > 0 ? '%${(value.received * 100 / total).clamp(0, 100).floor()}' : 'İndiriliyor…')
        : [if (pack.size case final size?) formatSize(size), if (pack.experimental) 'deneysel', if (setup.running) 'sırada'].join(' · ');
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 3),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Text(_name(pack.from, pack.to), style: const TextStyle(fontSize: 14, fontWeight: FontWeight.w500)),
          if (status.isNotEmpty)
            Text(status, style: TextStyle(fontSize: 12, color: failure != null ? scheme.error : scheme.onSurfaceVariant)),
          if (active) ...[
            const SizedBox(height: 4),
            LinearProgressIndicator(value: total != null && total > 0 ? (value!.received / total).clamp(0.0, 1.0) : null),
          ],
        ],
      ),
    );
  }
}
