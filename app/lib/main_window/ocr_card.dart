import 'package:material_ui/material_ui.dart';

import '../api/daemon_client.dart';
import '../ocr_languages.dart';
import '../ui/theme.dart';
import '../ui/widgets.dart';

/// Eklentiler → OCR kartının ayarları: tanınacak diller ve kısayol.
class OcrSettings extends StatefulWidget {
  const OcrSettings({
    super.key,
    required this.languages,
    required this.error,
    required this.unsupported,
    required this.selected,
    required this.textController,
    required this.busy,
    required this.shortcuts,
    required this.onSave,
    required this.onRefresh,
    required this.onCopy,
    required this.onChangeShortcut,
  });

  /// `null`: henüz alınmadı.
  final OcrLanguages? languages;
  final String? error;

  /// Eski daemon: dil listesi yok, metin kutusuyla düzenlenir.
  final bool unsupported;

  /// Eklenti ayarındaki `eng+tur` değeri.
  final String selected;
  final TextEditingController textController;
  final bool busy;
  final ShortcutState? shortcuts;
  final ValueChanged<String> onSave, onCopy;
  final VoidCallback onRefresh, onChangeShortcut;

  @override
  State<OcrSettings> createState() => _OcrSettingsState();
}

class _OcrSettingsState extends State<OcrSettings> {
  /// "Başka dil" menüsünden kurulum komutu istenen dil.
  String? _wanted;

  TextStyle get _muted => TextStyle(fontSize: 12.5, color: Theme.of(context).colorScheme.onSurfaceVariant);

  @override
  Widget build(BuildContext context) => Column(
    crossAxisAlignment: CrossAxisAlignment.stretch,
    children: [
      const Divider(),
      const SizedBox(height: 12),
      if (widget.unsupported) _textField() else ..._chooser(),
      const SizedBox(height: 12),
      _shortcut(),
    ],
  );

  Widget _textField() => Row(
    children: [
      Expanded(
        child: TextField(
          controller: widget.textController,
          decoration: const InputDecoration(labelText: 'Tanınacak diller (Tesseract)', hintText: 'eng+tur'),
        ),
      ),
      const SizedBox(width: 8),
      OutlinedButton(
        onPressed: widget.busy ? null : () => widget.onSave(widget.textController.text.trim()),
        child: const Text('Kaydet'),
      ),
    ],
  );

  List<Widget> _chooser() {
    final scheme = Theme.of(context).colorScheme;
    final data = widget.languages;
    final header = Row(
      children: [
        const Expanded(child: Text('Tanınacak diller', style: TextStyle(fontSize: 14, fontWeight: FontWeight.w600))),
        IconButton(tooltip: 'Dil listesini yenile', onPressed: widget.onRefresh, icon: const Icon(Icons.refresh)),
      ],
    );
    final error = widget.error == null
        ? null
        : Text('Dil listesi alınamadı: ${widget.error}', style: TextStyle(fontSize: 12.5, color: scheme.error));
    if (data == null) {
      return [header, error ?? Text('Dil listesi alınıyor…', style: _muted)];
    }

    final selected = widget.selected.split('+').map((c) => c.trim()).where((c) => c.isNotEmpty).toSet().toList();
    final installed = data.tesseract ? data.installed.toSet() : <String>{};
    // `osd` ve `equ` dil değil, Tesseract'ın yardımcı verileridir.
    final others = installed.where((c) => !selected.contains(c) && c != 'osd' && c != 'equ').toList()
      ..sort((a, b) => compareTr(ocrLanguageName(a), ocrLanguageName(b)));
    final missing = [for (final c in selected) if (!installed.contains(c)) c];
    final wanted = _wanted != null && !installed.contains(_wanted) ? _wanted : null;
    final needed = {...missing, ?wanted};
    final addable = ocrLanguageNames.keys.where((c) => !installed.contains(c)).toList()
      ..sort((a, b) => compareTr(ocrLanguageName(a), ocrLanguageName(b)));

    void toggle(String code) {
      final next = selected.contains(code)
          ? [for (final c in selected) if (c != code) c]
          : [...selected, code];
      widget.onSave(next.join('+'));
    }

    return [
      header,
      ?error,
      const SizedBox(height: 4),
      Wrap(
        spacing: 8,
        runSpacing: 8,
        children: [
          for (final code in [...selected, ...others])
            FilterChip(
              key: ValueKey('ocr-$code'),
              label: Text(ocrLanguageName(code)),
              selected: selected.contains(code),
              avatar: missing.contains(code)
                  ? const Icon(Icons.warning_amber_rounded, size: 18, color: AppTheme.offline)
                  : null,
              showCheckmark: !missing.contains(code),
              tooltip: missing.contains(code)
                  ? 'Seçili ama kurulu değil'
                  : selected.length == 1 && selected.contains(code)
                  ? 'En az bir dil seçili kalmalı'
                  : null,
              // Son seçili dil kaldırılamaz.
              onSelected: widget.busy || (selected.length == 1 && selected.contains(code))
                  ? null
                  : (_) => toggle(code),
            ),
        ],
      ),
      const SizedBox(height: 6),
      Text('En az bir dil seçili olmalı. Seçim hemen kaydedilir.', style: _muted),
      if (!data.tesseract) ...[
        const SizedBox(height: 10),
        Text('Tesseract kurulu değil: ekrandan çeviri için kurun, sonra yenileyin.', style: TextStyle(fontSize: 12.5, color: scheme.error)),
      ] else if (missing.isNotEmpty) ...[
        const SizedBox(height: 10),
        Text(
          'Kurulu olmayan seçili dil: ${missing.map(ocrLanguageName).join(', ')}. '
          'Kurun ya da seçimden kaldırın.',
          style: TextStyle(fontSize: 12.5, color: scheme.error),
        ),
      ],
      const SizedBox(height: 4),
      Align(
        alignment: Alignment.centerLeft,
        child: PopupMenuButton<String>(
          tooltip: 'Kurulu olmayan bir dilin kurulum komutunu göster',
          onSelected: (code) => setState(() => _wanted = code),
          constraints: const BoxConstraints(maxHeight: 360, minWidth: 200),
          itemBuilder: (_) => [
            for (final code in addable) PopupMenuItem(value: code, height: 38, child: Text(ocrLanguageName(code))),
          ],
          child: Padding(
            padding: const EdgeInsets.symmetric(vertical: 8),
            child: Text(
              'Aradığınız dil listede yok mu?',
              style: TextStyle(fontSize: 13, fontWeight: FontWeight.w600, color: scheme.primary),
            ),
          ),
        ),
      ),
      if (!data.tesseract || needed.isNotEmpty) ..._commands(needed.isEmpty ? selected : needed, !data.tesseract),
    ];
  }

  List<Widget> _commands(Iterable<String> codes, bool tesseract) {
    final commands = ocrInstallCommands(codes, tesseract: tesseract);
    Widget command(String distro, String text) => Padding(
      padding: const EdgeInsets.only(top: 8),
      child: Row(
        children: [
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(distro, style: _muted),
                SelectableText(text, style: const TextStyle(fontFamily: 'monospace', fontSize: 12.5)),
              ],
            ),
          ),
          IconButton(
            tooltip: '$distro komutunu kopyala',
            onPressed: () => widget.onCopy(text),
            icon: const Icon(Icons.content_copy_outlined, size: 18),
          ),
        ],
      ),
    );
    return [command('Fedora', commands.fedora), command('Debian / Ubuntu', commands.debian)];
  }

  Widget _shortcut() {
    final item = widget.shortcuts?.items.where((i) => i.id == 'ocr').firstOrNull;
    final keys = item == null
        ? 'Ayarlar → Kısayollar'
        : item.keys.isEmpty
        ? 'Atanmamış'
        : item.keys;
    return Row(
      children: [
        Expanded(child: Text('Kısayol: $keys', style: const TextStyle(fontSize: 13, fontWeight: FontWeight.w600))),
        TextButton(onPressed: widget.onChangeShortcut, child: const Text('Değiştir')),
      ],
    );
  }
}
